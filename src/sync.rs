mod checkout;
mod markdown;
mod publication;
pub mod sections;
use crate::{
    profile::{lock_file, read_json, write_json},
    registry::{Skill, valid_path},
    store::Store,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Default, Serialize, Deserialize, PartialEq)]
struct Snapshot {
    entries: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, String>,
    #[serde(default)]
    generation: Option<String>,
    #[serde(default)]
    digest: String,
    #[serde(default)]
    templates: BTreeSet<String>,
}
fn key(source: &str) -> String {
    format!("{:x}", Sha256::digest(source))
}
fn published(store: &Store, source: &str) -> PathBuf {
    store
        .data
        .join("published/sources")
        .join(format!("{}.json", key(source)))
}
fn resolve(base: &str, target: &str) -> Option<String> {
    let mut parts = base.split('/').collect::<Vec<_>>();
    parts.pop();
    for p in target.split('/') {
        match p {
            "." => (),
            ".." => {
                parts.pop()?;
            }
            "" => return None,
            _ => parts.push(p),
        }
    }
    let file = parts.join("/");
    valid_path(&file).then_some(file)
}
fn links(
    file: &str,
    md: &str,
    mut omit: impl FnMut(&str) -> io::Result<bool>,
) -> io::Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    for reference in markdown::references(md) {
        let dest = reference.link;
        if let Some(path) = markdown::target(file, &dest)? {
            if omit(&path)? {
                continue;
            }
            found.insert(dest, path);
        }
    }
    Ok(found)
}
fn snapshot(root: &Path, skills: &[&Skill], required: &[String]) -> io::Result<Snapshot> {
    let root = root.canonicalize()?;
    let mut out = Snapshot::default();
    let mut todo = vec![];
    for s in skills {
        let mut file = s.entry.as_deref().unwrap_or("SKILL.md");
        if !root.join(file).try_exists()?
            && let Some(f) = &s.fallback
        {
            file = f
        }
        out.entries.insert(s.id.clone(), file.to_string());
        todo.push(file.to_string());
    }
    for uri in required {
        let Some((id, request)) = uri
            .strip_prefix("skill://skillhub/")
            .and_then(|p| p.split_once('/'))
        else {
            continue;
        };
        let Some(entry) = out.entries.get(id) else {
            continue;
        };
        let raw = request.split(['?', '#']).next().unwrap();
        let file = locate(entry, raw)
            .ok_or_else(|| io::Error::other(format!("Invalid local dependency: {uri}")))?;
        todo.push(file);
    }
    let mut size = 0;
    while let Some(file) = todo.pop() {
        if out.files.contains_key(&file) {
            continue;
        }

        let mut candidate = root.join(&file);
        let template = !candidate.try_exists()?
            && skills[0].source.split('@').next() == Some("composer:laravel/boost")
            && file.contains("/rules/")
            && !out.entries.values().any(|entry| entry == &file);
        if template {
            candidate.set_extension("blade.php");
            out.templates.insert(file.clone());
        }
        let path = candidate
            .canonicalize()
            .map_err(|e| io::Error::new(e.kind(), format!("{file}: {e}")))?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err(io::Error::other(format!("Invalid file {file}")));
        }
        size += path.metadata()?.len();
        if size > 32 * 1024 * 1024 || out.files.len() >= 4096 {
            return Err(io::Error::other("Markdown limit exceeded"));
        }

        let mut md = fs::read_to_string(path)?;
        if template {
            md.insert_str(0,"> Laravel Boost Blade template (unrendered). Check version conditions before use.\n\n");
        }
        let omit = |target: &str| -> io::Result<bool> {
            if skills[0].source.starts_with("./") || root.join(target).try_exists()? {
                return Ok(false);
            }
            let blade = skills[0].source.split('@').next() == Some("composer:laravel/boost")
                && target.contains("/rules/");
            if blade && root.join(target).with_extension("blade.php").try_exists()? {
                return Ok(false);
            }
            crate::diagnostics::record(
                json!({"event":"reference.missing","file":file,"target":target}),
            );
            Ok(true)
        };
        todo.extend(links(&file, &md, omit)?.into_values());
        out.files.insert(file, md);
    }
    Ok(out)
}
pub fn document(store: &Store, s: &Skill, path: &str) -> Option<String> {
    load_document(store, s, path, Mode::Rendered)
}

fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    {
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return format!("//{}", unc.replace('\\', "/"));
        }
        text.trim_start_matches(r"\\?\").replace('\\', "/")
    }
    #[cfg(not(windows))]
    text.into_owned()
}

pub fn read_document(
    store: &Store,
    reg: &crate::registry::Registry,
    s: &Skill,
    path: &str,
) -> Option<String> {
    load_document(store, s, path, Mode::Client(reg))
}

// Full text for a file in an agent's skill folder, without links to its contents.
pub fn copy_document(store: &Store, reg: &crate::registry::Registry, s: &Skill) -> Option<String> {
    load_document(store, s, "SKILL.md", Mode::Copy(reg))
}

#[derive(Clone, Copy)]
enum Mode<'a> {
    // Measure the guide including its child listings, without following outgoing links.
    Preview(&'a crate::registry::Registry),
    Rendered,
    Client(&'a crate::registry::Registry),
    Copy(&'a crate::registry::Registry),
}

fn locate(entry: &str, raw: &str) -> Option<String> {
    let path = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    match path.as_ref() {
        "SKILL.md" => Some(entry.to_owned()),
        p if p.starts_with("@source/") => None,
        p => resolve(entry, p),
    }
}

fn load_document(store: &Store, s: &Skill, path: &str, mode: Mode<'_>) -> Option<String> {
    let (Mode::Client(reg) | Mode::Copy(reg) | Mode::Preview(reg)) = mode else {
        return load_direct(store, s, path, mode);
    };
    if !s.is_category() || path.split(['#', '?']).next()? != "SKILL.md" {
        return load_direct(store, s, path, mode);
    }
    let chain = reg.content_chain(s);
    // Resolve fragments against the guide first, then any category-specific headings.
    for (index, target) in chain.iter().enumerate().rev() {
        let Some(body) = load_direct(store, target, path, mode) else {
            continue;
        };
        if index == 0 || matches!(mode, Mode::Preview(_)) {
            return Some(body);
        }
        let mut intro = String::new();
        for category in &chain[..index] {
            let guide = load_direct(store, category, "SKILL.md", Mode::Rendered)?;
            let guide = sections::link_descendants(guide, &reg.descendants(category));
            intro.push_str(&sections::insert_prefix(
                sections::suggest(store, reg, &guide),
                &prefix(store, reg, category)?,
            ));
            intro.push_str("\n\n");
        }
        intro.push_str(&format!(
            "---\n\nSkill: {} [{}]  \nURI: {}\n\n",
            target.id,
            target.priority.label(),
            target.uri()
        ));
        intro.push_str(&body);
        return Some(intro);
    }
    None
}

// Keep the prefix outside the indexed Markdown to keep source offsets and heading IDs stable.
fn prefix(store: &Store, reg: &crate::registry::Registry, s: &Skill) -> Option<String> {
    let text = s.prepend_text(store).ok()?;
    let text = text
        .trim_start_matches('\u{feff}')
        .trim_matches(['\r', '\n']);
    if text.trim().is_empty() {
        return Some(String::new());
    }
    let linked = sections::link_descendants(text.to_owned(), &reg.descendants(s));
    Some(sections::suggest(store, reg, &linked))
}

fn load_direct(store: &Store, s: &Skill, path: &str, mode: Mode<'_>) -> Option<String> {
    let (request, fragment) = path.split_once('#').unwrap_or((path, ""));
    let raw = request.split('?').next()?;
    let present = |md: &str, rendered: String, location: String| {
        let (Mode::Client(reg) | Mode::Copy(reg) | Mode::Preview(reg)) = mode else {
            return Some(rendered);
        };
        let uri = if raw == "SKILL.md" {
            s.uri()
        } else {
            format!("skill://skillhub/{}/{request}", s.id)
        };
        let rendered = sections::link_descendants(rendered, &reg.descendants(s));
        let preview = matches!(mode, Mode::Preview(_));
        let mut rendered = if preview {
            rendered
        } else {
            sections::suggest(store, reg, &rendered)
        };
        let entry = raw == "SKILL.md";
        let mandatory = entry && s.priority == crate::registry::Priority::Mandatory;
        let related = if entry {
            reg.related(store, s, !preview)
        } else {
            String::new()
        };
        let mut combined;
        let md = if !related.is_empty() {
            rendered.push_str(&related);
            combined = md.to_owned();
            combined.push_str(&related);
            combined.as_str()
        } else {
            md
        };
        let alias = sections::legacy_fragment(md, fragment, &related);
        let fragment = alias.as_deref().unwrap_or(fragment);
        let prefix = if entry && !preview {
            prefix(store, reg, s)?
        } else {
            String::new()
        };
        let body = sections::select(
            &prefix,
            &uri,
            fragment,
            rendered,
            mandatory.then_some(s.id.as_str()),
            if entry && !s.source.is_empty() {
                s.configured_description()
            } else {
                None
            },
            &related,
        )?;
        if preview {
            return Some(body);
        }

        use crate::registry::READ_URI;
        // A TOC or section may omit the related list even if the full guide has one.
        let mut output = location;
        if matches!(mode, Mode::Client(_)) {
            output.push_str(&sections::metadata(md, &s.id, raw, fragment, &uri)?);
            output.push_str("\n\n");
        }
        if !body.contains(READ_URI) {
            output.push_str(READ_URI);
            output.push_str("\n\n");
        }
        if matches!(mode, Mode::Client(_)) {
            output.push_str("---\n\n");
        }
        output.push_str(&body);
        Some(output)
    };
    if s.source.is_empty() {
        if raw != "SKILL.md" {
            return None;
        }
        let mut md = format!("# {}\n\n{}", s.title(), s.summary(store));
        if let Some(guide) = s.markdown.as_deref().filter(|s| !s.trim().is_empty()) {
            md.push_str("\n\n");
            md.push_str(guide)
        }
        return present(&md, md.clone(), String::new());
    }
    let dest = published(store, &s.source);
    let snap = if !s.source.starts_with("./") && dest.try_exists().ok()? {
        Some(read_json::<Snapshot>(&dest).ok()?)
    } else {
        None
    };
    let (root, entry) = if let Some(snap) = &snap {
        let entry = snap.entries.get(&s.id)?;
        if entry != s.entry.as_deref().unwrap_or("SKILL.md") && Some(entry) != s.fallback.as_ref() {
            return None;
        }
        if snap.generation.is_none() {
            // Previous releases stored only Markdown. Keep it readable until a full sync succeeds.
            let file = locate(entry, raw)?;
            let md = snap.files.get(&file)?;
            return present(
                md,
                markdown::render(&s.id, entry, &file, md, true, |dest| {
                    snap.files.contains_key(dest)
                }),
                String::new(),
            );
        }
        (
            publication::folder(&dest, snap)?.canonicalize().ok()?,
            entry.as_str(),
        )
    } else {
        let (root, legacy) = s.root(store)?;
        let mut entry = if legacy {
            "SKILL.md"
        } else {
            s.entry.as_deref().unwrap_or("SKILL.md")
        };
        if !legacy
            && !root.join(entry).is_file()
            && let Some(f) = &s.fallback
        {
            entry = f
        }
        (root, entry)
    };
    let template = |file: &str| snap.as_ref().is_some_and(|s| s.templates.contains(file));
    let checked = |file: &str| {
        let mut path = root.join(file);
        if template(file) {
            path.set_extension("blade.php");
        }
        path.canonicalize()
            .ok()
            .filter(|p| p.starts_with(&root) && p.is_file())
    };
    let file = locate(entry, raw)?;
    let physical = checked(&file)?;
    let md = fs::read_to_string(&physical).ok()?;
    let rendered = markdown::render(
        &s.id,
        entry,
        &file,
        &md,
        !s.source.starts_with("./"),
        |dest| checked(dest).is_some(),
    );
    if matches!(mode, Mode::Rendered) {
        return Some(rendered);
    }
    let notice = if template(&file) {
        "> Laravel Boost Blade template (unrendered). Check version conditions before use.\n\n"
    } else {
        ""
    };
    let base = checked(entry)?;
    let local = display_path(base.parent()?);
    let document = display_path(&physical);
    present(
        &md,
        rendered,
        format!(
            "Local root: {local}  \nLocal file (if truncated): {document}\n\nResolve skill scripts and assets against the local root.\n\n{notice}"
        ),
    )
}

fn local_dependencies(store: &Store, skills: &[Skill]) -> io::Result<Vec<String>> {
    let mut required = BTreeSet::new();
    let mut collect = |md: &str| {
        for reference in markdown::references(md) {
            if reference.link.starts_with("skill://skillhub/") {
                required.insert(reference.link);
            }
        }
    };
    for skill in skills {
        if let Some(md) = &skill.markdown {
            collect(md);
        }
        collect(&skill.prepend_text(store)?);
    }
    for skill in skills.iter().filter(|s| s.source.starts_with("./")) {
        let (root, _) = skill
            .root(store)
            .ok_or_else(|| io::Error::other(format!("Missing local source: {}", skill.id)))?;
        let local = snapshot(&root, &[skill], &[])?;
        for md in local.files.values() {
            collect(md);
        }
    }
    Ok(required.into_iter().collect())
}

fn sync_source<'a>(
    store: &Store,
    source: &str,
    skills: &[&Skill],
    auto: bool,
    dependencies: impl FnOnce() -> io::Result<&'a [String]>,
) -> io::Result<&'static str> {
    if source.starts_with("./") {
        for s in skills {
            let root = s
                .root(store)
                .ok_or_else(|| io::Error::other("Missing local source"))?
                .0;
            snapshot(&root, &[s], &[])?;
        }
        return Ok("local");
    }
    let dest = published(store, source);
    let stamp = dest.with_extension("checked");
    let dir = std::env::temp_dir()
        .join("skillhub/sources")
        .join(key(source));
    fs::create_dir_all(&dir)?;
    let lock = lock_file(&dir, "sync.lock")?;
    lock.lock()?;
    if auto
        && stamp
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|d| d < Duration::from_secs(86400)))
    {
        return Ok("cached");
    }
    fs::create_dir_all(dest.parent().unwrap())?;
    write_json(&stamp, &true)?;
    let root = checkout::checkout(&dir, source, skills)?;
    publication::publish(&dest, &root, skills, dependencies()?)
}
impl Store {
    pub fn update(&self, args: Value, auto: bool) -> Result<Value, String> {
        let (_, reg) = self.load()?;
        let fields = args.as_object().ok_or("Expected an object")?;
        let mut sources = BTreeSet::new();
        if fields.len() > 1 {
            return Err("Select a skill or a category, not both".into());
        }
        if let Some((field, val)) = fields.iter().next() {
            let id = val.as_str().ok_or("Expected an id")?;
            let root = match field.as_str() {
                "skill" => reg.skills.iter().find(|s| s.id == id),
                "category" => reg.skills.iter().find(|s| s.is_category() && s.key() == id),
                _ => None,
            }
            .ok_or("Unknown skill or category")?;
            sources.insert(&root.source);
            sources.extend(reg.descendants(root).into_values().map(|s| &s.source));
        } else {
            sources.extend(reg.skills.iter().map(|s| &s.source))
        }
        sources.retain(|s| !s.is_empty());
        let mut results = vec![];
        let mut ok = true;
        let local = std::cell::OnceCell::new();
        for source in sources {
            let group = reg
                .skills
                .iter()
                .filter(|s| &s.source == source)
                .collect::<Vec<_>>();
            let ids = group.iter().map(|s| &s.id).collect::<Vec<_>>();
            match sync_source(self, source, &group, auto, || {
                local
                    .get_or_init(|| local_dependencies(self, &reg.skills))
                    .as_deref()
                    .map_err(|e| io::Error::other(e.to_string()))
            }) {
                Ok(status) => results.push(json!({"skills":ids,"status":status})),
                Err(e) => {
                    ok = false;
                    results.push(json!({"skills":ids,"status":"failed","error":e.to_string()}))
                }
            }
        }
        let agents = self.agents(None)?;
        Ok(json!({"ok":ok,"sources":results,"agents":agents}))
    }
    pub fn start_sync(&self) {
        if std::env::var("SKILLHUB_DISABLE_AUTO_SYNC").as_deref() == Ok("1") {
            return;
        }
        let store = self.clone();
        tokio::spawn(async move {
            loop {
                let s = store.clone();
                let result = tokio::task::spawn_blocking(move || s.update(json!({}), true)).await;
                if !matches!(result,Ok(Ok(ref v)) if v["ok"]!=false && v["agents"]["warnings"].as_array().is_none_or(Vec::is_empty))
                {
                    crate::diagnostics::record(
                        json!({"event":"source_sync_failed","hint":"Call update for details"}),
                    );
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_copy_survives_checkout_loss_and_script_only_updates() {
        fs::create_dir_all(".tmp").unwrap();
        let temp = tempfile::tempdir_in(".tmp").unwrap();
        let store = Store {
            runtime: Default::default(),
            base: temp.path().into(),
            data: temp.path().join("data"),
        };
        let skill: Skill = serde_json::from_value(
            json!({"source":"npm:fixture","id":"forms","entry":"forms/SKILL.md"}),
        )
        .unwrap();
        let incoming = tempfile::tempdir_in(temp.path()).unwrap();
        let root = incoming.path();
        let script = "forms/scripts/fill.py";
        let template = "templates/blank.bin";
        for dir in ["forms/scripts", "templates", "empty", ".git"] {
            fs::create_dir_all(root.join(dir)).unwrap()
        }
        fs::write(root.join(".git/config"), "private").unwrap();
        fs::write(root.join("forms/SKILL.md"), "Guide").unwrap();
        fs::write(root.join(script), "v1").unwrap();
        fs::write(root.join(template), [0, 255, 1]).unwrap();
        let dest = published(&store, &skill.source);
        let publish = || publication::publish(&dest, root, &[&skill], &[]);
        let active = || publication::folder(&dest, &read_json(&dest).unwrap()).unwrap();
        assert_eq!(publish().unwrap(), "published");
        let first = active();
        assert!(first.join("empty").is_dir());
        assert!(!first.join(".git").exists());
        assert_eq!(publish().unwrap(), "unchanged");
        assert_eq!(active(), first);
        fs::write(root.join(script), "v2").unwrap();
        assert_eq!(publish().unwrap(), "published");
        let second = active();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first.join(script)).unwrap(), "v1");
        fs::remove_file(root.join("forms/SKILL.md")).unwrap();
        assert!(publish().is_err());
        assert_eq!(active(), second);
        incoming.close().unwrap();
        assert_eq!(fs::read_to_string(second.join(script)).unwrap(), "v2");
        assert_eq!(fs::read(second.join(template)).unwrap(), [0, 255, 1]);
        assert_eq!(document(&store, &skill, "SKILL.md").unwrap(), "Guide");
        assert!(
            read_document(
                &store,
                &serde_json::from_value(json!({"skills":[]})).unwrap(),
                &skill,
                "SKILL.md"
            )
            .unwrap()
            .contains("Local root: ")
        );
    }
    #[test]
    fn inline_output_examples_are_not_dependencies() {
        let examples = r#"`.../addforce.md` and `<output>\review.md`"#;
        let examples = format!("{examples} and `real.md` and real.md");
        assert!(
            links("SKILL.md", &examples, |_| Ok(false))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            markdown::render("demo", "SKILL.md", "SKILL.md", &examples, false, |_| true),
            examples
        );
        assert_eq!(
            links("SKILL.md", "[Real](real.md) and `@guide.md`", |_| Ok(false))
                .unwrap()
                .len(),
            2
        );
        for explicit in ["[Bad](../bad.md)", "`@../bad.md`"] {
            assert!(links("SKILL.md", explicit, |_| Ok(false)).is_err());
        }
    }
    #[test]
    fn only_local_dependencies_protect_external_files() {
        fs::create_dir_all(".tmp").unwrap();
        let temp = tempfile::tempdir_in(".tmp").unwrap();
        let root = temp.path().join("repo");
        let store = Store {
            runtime: Default::default(),
            base: temp.path().into(),
            data: temp.path().join("data"),
        };
        let skill: Skill = serde_json::from_value(
            json!({"source":"npm:fixture","id":"demo","entry":"sub/main.md"}),
        )
        .unwrap();
        let dest = published(&store, &skill.source);
        fs::create_dir_all(root.join("sub")).unwrap();
        let source = "[Related](other.md) [Guide](guide.md) [Web](https://example.org/a.md)\n\n`@AGENTS.md` and `@./AGENTS.md`\n\n@missing.md\n\n`@guide.md`\n\n~~~\n[Example](missing.md)\n~~~";
        fs::write(root.join("sub/main.md"), source).unwrap();
        fs::write(root.join("other.md"), "Wrong directory").unwrap();
        fs::write(root.join("sub/guide.md"), "Available").unwrap();
        let publish = || publication::publish(&dest, &root, &[&skill], &[]);
        publish().unwrap();
        let rendered = document(&store, &skill, "SKILL.md").unwrap();
        assert_eq!(
            rendered,
            source
                .replace("[Related](other.md)", "Related")
                .replace(
                    "`@guide.md`",
                    "[`@guide.md`](skill://skillhub/demo/guide.md)"
                )
                .replace("(guide.md)", "(skill://skillhub/demo/guide.md)")
        );
        assert_eq!(
            fs::read_to_string(root.join("sub/main.md")).unwrap(),
            source
        );
        let dir = store.base.join("skills/local");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("more.md"), "[Demo](skill://skillhub/demo/guide.md#topic)\n\n```\n[Sample](skill://skillhub/demo/missing.md)\n```").unwrap();
        let local: Skill =
            serde_json::from_value(json!({"source":"./skills/local","id":"local"})).unwrap();
        fs::write(dir.join("SKILL.md"), "`@missing.md`").unwrap();
        assert!(local_dependencies(&store, std::slice::from_ref(&local)).is_err());
        fs::write(dir.join("SKILL.md"), "[More](more.md)").unwrap();
        let required = local_dependencies(&store, &[local]).unwrap();
        assert_eq!(required, ["skill://skillhub/demo/guide.md#topic"]);
        let guarded = || publication::publish(&dest, &root, &[&skill], &required);
        guarded().unwrap();
        fs::remove_file(root.join("sub/guide.md")).unwrap();
        assert!(guarded().is_err());
        assert_eq!(document(&store, &skill, "guide.md").unwrap(), "Available");
        publish().unwrap();
        assert!(
            document(&store, &skill, "SKILL.md")
                .unwrap()
                .starts_with("Related Guide [Web]")
        );
        fs::remove_file(root.join("sub/main.md")).unwrap();
        assert!(publish().is_err());
    }
    #[test]
    fn verify_before_publishing_and_preserve_previous_snapshot() {
        fs::create_dir_all(".tmp").unwrap();
        let temp = tempfile::tempdir_in(".tmp").unwrap();
        let root = temp.path();
        let store = Store {
            runtime: Default::default(),
            base: root.into(),
            data: root.join("data"),
        };
        let skill:Skill=serde_json::from_value(json!({"source":"npm:fixture","id":"demo","entry":"absent.md","fallback":"sub/main.md"})).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/main.md"), "[Guide](../guide.md)\n\n@next.md").unwrap();
        fs::write(root.join("guide.md"), "Original").unwrap();
        fs::write(root.join("sub/next.md"), "[Cycle](main.md)").unwrap();
        let dest = published(&store, &skill.source);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let publish = || {
            let snap = snapshot(root, &[&skill], &[])?;
            write_json(&dest, &snap)
        };
        publish().unwrap();
        let md = document(&store, &skill, "SKILL.md").unwrap();
        assert_eq!(
            md,
            "[Guide](skill://skillhub/demo/../guide.md)\n\n[@next.md](skill://skillhub/demo/next.md)"
        );
        assert_eq!(
            document(&store, &skill, "next.md").unwrap(),
            "[Cycle](skill://skillhub/demo/SKILL.md)"
        );
        assert!(document(&store, &skill, "../../escape.md").is_none());
        assert!(document(&store, &skill, "@source/guide.md").is_none());
        fs::remove_file(root.join("sub/next.md")).unwrap();
        publish().unwrap();
        assert!(document(&store, &skill, "next.md").is_none());
        assert!(
            document(&store, &skill, "SKILL.md")
                .unwrap()
                .ends_with("\n\n@next.md")
        );
        assert_eq!(document(&store, &skill, "../guide.md").unwrap(), "Original");
        fs::write(root.join("sub/main.md"), "[Escape](../../escape.md)").unwrap();
        assert!(publish().is_err());
        assert_eq!(document(&store, &skill, "../guide.md").unwrap(), "Original");
        fs::write(root.join("sub/main.md"), "Updated").unwrap();
        publish().unwrap();
        assert_eq!(document(&store, &skill, "SKILL.md").unwrap(), "Updated");
        assert!(document(&store, &skill, "../guide.md").is_none());
    }
}
