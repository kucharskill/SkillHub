use crate::{
    registry::{Registry, Skill},
    store::Store,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const SOURCE: &str = "skillhub";
// Agent Skills limit for the description field.
const DESCRIPTION: usize = 1024;

// The origin in the front matter is the only record of ownership.
fn managed(path: &Path) -> bool {
    let read = || {
        let md = fs::read_to_string(path).ok()?.replace("\r\n", "\n");
        let (header, _) = md
            .trim_start_matches('\u{feff}')
            .strip_prefix("---\n")?
            .split_once("\n---")?;
        let fields: Value = serde_yaml_ng::from_str(header).ok()?;
        Some(fields["metadata"]["source"] == SOURCE)
    };
    read().unwrap_or(false)
}

fn first_sentence(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = text
        .match_indices(['.', '!', '?'])
        .map(|(i, _)| i + 1)
        .find(|&end| {
            text[end..]
                .strip_prefix(' ')
                .and_then(|rest| rest.chars().next())
                .is_some_and(char::is_uppercase)
        })
        .unwrap_or(text.len());
    let text = &text[..end];
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let short: String = text.chars().take(limit.saturating_sub(3)).collect();
    let short = short.rsplit_once(' ').map_or(short.as_str(), |(s, _)| s);
    format!("{short}...")
}

// Hidden skills have no copy of their own, so their parent's description names them.
fn describe(text: &str, reg: &Registry, skill: &Skill) -> String {
    let mut hidden: Vec<_> = skill
        .children
        .iter()
        .filter_map(|id| reg.skills.iter().find(|s| &s.id == id && s.hidden))
        .collect();
    hidden.sort_by_key(|s| s.priority);
    let names = hidden
        .iter()
        .map(|s| s.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let suffix = if names.is_empty() {
        String::new()
    } else {
        format!(" Also includes: {names}.")
    };
    let mut text = first_sentence(text, DESCRIPTION.saturating_sub(suffix.chars().count() + 1));
    if text.is_empty() {
        text = format!("Skill Hub guide: {}", skill.id);
    }
    if !suffix.is_empty() && !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text + &suffix
}

// None means that the skill is not available yet. Keep any previous copy.
fn copy(store: &Store, reg: &Registry, skill: &Skill) -> Option<String> {
    let body = crate::sync::copy_document(store, reg, skill)?;
    let item = skill.listing(store);
    let description = describe(item["description"].as_str().unwrap_or_default(), reg, skill);
    let mut fields = serde_yaml_ng::Mapping::new();
    fields.insert("name".into(), skill.id.as_str().into());
    fields.insert("description".into(), description.into());
    fields.insert(
        "metadata".into(),
        serde_yaml_ng::Mapping::from_iter([("source".into(), SOURCE.into())]).into(),
    );
    let header = serde_yaml_ng::to_string(&fields).ok()?;
    Some(format!(
        "---\n{header}---\n\nThis is a copy from Skill Hub, refreshed automatically. Open `skill://` links through Skill Hub.\n\n{body}"
    ))
}

// Directory links report as links here, so the search never leaves the folder.
fn markdown(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let kind = item.file_type()?;
        let path = item.path();
        if kind.is_dir() {
            markdown(&path, found)?;
        } else if kind.is_file()
            && path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("md"))
        {
            found.push(path);
        }
    }
    Ok(())
}

fn write(path: &Path, text: &str) -> io::Result<bool> {
    let dir = path.parent().unwrap();
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => return Err(io::Error::other("Expected a regular folder")),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    match fs::symlink_metadata(path) {
        Ok(_) if !managed(path) => {
            return Err(io::Error::other("Another skill already uses this name"));
        }
        Ok(_) if fs::read(path)? == text.as_bytes() => return Ok(false),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    fs::create_dir_all(dir)?;
    crate::store::save(path, text.as_bytes(), false)?;
    Ok(true)
}

pub struct Copies {
    visible: BTreeSet<String>,
    ready: Vec<(String, String)>,
}

impl Copies {
    pub fn new(store: &Store, reg: &Registry) -> Self {
        let skills = || reg.skills.iter().filter(|s| !s.hidden);
        Self {
            visible: skills().map(|s| s.id.clone()).collect(),
            ready: skills()
                .filter_map(|s| Some((s.id.clone(), copy(store, reg, s)?)))
                .collect(),
        }
    }

    // A problem with one skill must not stop the others.
    pub fn refresh(&self, root: &Path, warnings: &mut Vec<Value>) -> io::Result<usize> {
        if !root.is_absolute() || !fs::metadata(root)?.is_dir() {
            return Err(io::Error::other(
                "Expected an absolute path to an existing folder",
            ));
        }
        let mut changed = 0;
        let mut warn = |path: &Path, e: io::Error| {
            warnings.push(json!({"path":path.to_string_lossy(),"error":e.to_string()}))
        };
        for (id, text) in &self.ready {
            let path = root.join(id).join("SKILL.md");
            match write(&path, text) {
                Ok(new) => changed += usize::from(new),
                Err(e) => warn(&path, e),
            }
        }
        let expected: BTreeSet<_> = self
            .visible
            .iter()
            .map(|id| root.join(id).join("SKILL.md"))
            .collect();
        let mut found = Vec::new();
        markdown(root, &mut found)?;
        for path in found {
            if expected.contains(&path) || !managed(&path) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    changed += 1;
                    // Only an empty folder can be removed. Other files stay.
                    if let Some(dir) = path.parent().filter(|dir| *dir != root) {
                        let _ = fs::remove_dir(dir);
                    }
                }
                Err(e) => warn(&path, e),
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_keep_one_sentence_within_the_limit() {
        assert_eq!(
            first_sentence("Edit\n files. Use it now.", DESCRIPTION),
            "Edit files."
        );
        assert_eq!(
            first_sentence("Use three.js 0.180 here", DESCRIPTION),
            "Use three.js 0.180 here"
        );
        let long = first_sentence(&"słowo ".repeat(400), DESCRIPTION);
        assert!(long.chars().count() <= DESCRIPTION && long.ends_with("słowo..."));
    }

    #[test]
    fn descriptions_name_only_direct_hidden_children() {
        let reg = Registry::parse(&json!({"skills":[
            {"id":"parent","source":"./skills/a","category":"x","children":["low","shown","high"]},
            {"id":"low","source":"./skills/a","category":"x","hidden":true,"children":["nested"]},
            {"id":"shown","source":"./skills/a","category":"x"},
            {"id":"high","source":"./skills/a","category":"x","hidden":true,"priority":"high"},
            {"id":"nested","source":"./skills/a","category":"x","hidden":true}
        ]}))
        .unwrap();
        let parent = &reg.skills[0];
        assert_eq!(
            describe("Build things. More.", &reg, parent),
            "Build things. Also includes: high, low."
        );
        assert_eq!(
            describe("", &reg, parent),
            "Skill Hub guide: parent. Also includes: high, low."
        );
        assert_eq!(describe("Plain", &reg, &reg.skills[2]), "Plain");
        let long = describe(&"word ".repeat(400), &reg, parent);
        assert!(long.chars().count() <= DESCRIPTION);
        assert!(
            long.ends_with("word... Also includes: high, low."),
            "{long}"
        );
    }
}
