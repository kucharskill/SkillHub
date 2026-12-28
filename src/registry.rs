use crate::store::Store;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    #[serde(default, rename = "agentFiles")]
    pub agent_files: Vec<String>,
    /// Existing agent skill folders that receive copies of visible skills.
    #[serde(default, rename = "agentSkillFolders")]
    pub agent_skill_folders: Vec<String>,
    #[serde(rename = "httpPort")]
    pub http_port: Option<u16>,
    #[serde(rename = "profileBackupDir")]
    pub backup_dir: Option<String>,
    #[serde(rename = "updatePath")]
    _update_path: Option<String>,
    #[serde(default)]
    pub categories: BTreeMap<String, Option<Category>>,
    pub skills: Vec<Skill>,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Category {
    name: Option<String>,
    /// Short discovery text. Defaults to "Skills for <category>".
    description: Option<String>,
    /// Inline Markdown returned only when the category is opened.
    markdown: Option<String>,
    /// Defaults to true.
    tool: Option<bool>,
}

#[derive(
    Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Mandatory,
    High,
    #[default]
    Medium,
    Low,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    /// Unique alias in skill://skillhub/<id>/SKILL.md.
    #[schemars(regex(pattern = "^[a-z0-9]+(-[a-z0-9]+)*$"))]
    pub id: String,
    /// Git URL, npm:package, composer:vendor/package or local ./skills/<directory>.
    pub source: String,
    /// Source-relative Markdown path. Defaults to SKILL.md.
    pub entry: Option<String>,
    pub fallback: Option<String>,
    /// Additional Git directories relative to the repository. Entry directories are included automatically.
    #[serde(default)]
    pub sparse: Vec<String>,
    /// Related skill IDs. Hidden skills remain readable. Use [] to remove all links.
    #[serde(default)]
    pub children: Vec<String>,
    /// Assigning a new id creates a category. Reserved ids are catalog, category and read.
    #[schemars(regex(pattern = "^[a-z0-9]+(-[a-z0-9]+)*$"))]
    pub category: String,
    description: Option<String>,
    category_description: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub priority: Priority,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mandatory => "Mandatory",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
        }
    }
}

pub fn valid_id(s: &str) -> bool {
    s.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    })
}
fn valid_category(s: &str) -> bool {
    valid_id(s) && !matches!(s, "catalog" | "category" | "read")
}
pub fn valid_path(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
        && !path.contains(['\\', ':', '\0'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.ends_with(['.', ' ']))
}

pub struct View<'a> {
    pub name: String,
    pub description: String,
    pub markdown: Option<&'a str>,
    pub tool: bool,
    pub skills: Vec<&'a Skill>,
}
fn text(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !v.trim().is_empty())
}
impl Registry {
    pub fn parse(raw: &Value) -> Result<Self, String> {
        if !raw.is_object() || !raw["skills"].is_array() {
            return Err("Expected a mapping with a skills list".into());
        }
        let r: Self = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        let mut ids = BTreeSet::new();
        for id in r
            .categories
            .keys()
            .chain(r.skills.iter().map(|s| &s.category))
        {
            if !valid_category(id) {
                return Err(format!("Invalid or reserved category id: {id}"));
            }
        }
        for s in &r.skills {
            if !valid_id(&s.id) || !ids.insert(&s.id) {
                return Err(format!("Invalid or duplicate skill id: {}", s.id));
            }
            if !s.sparse.is_empty()
                && (!s.source.starts_with("https://")
                    || s.sparse.iter().any(|dir| {
                        !valid_path(&format!("{dir}/SKILL.md"))
                            || dir.split('/').any(|p| p.eq_ignore_ascii_case(".git"))
                            || dir.contains(['\n', '\r', '*', '?', '[', ']'])
                    }))
            {
                return Err(format!("Invalid sparse Git directory for {}", s.id));
            }
            if s.source.trim().is_empty()
                || s.entry.iter().chain(&s.fallback).any(|p| !valid_path(p))
            {
                return Err(format!("Invalid source or Markdown path for {}", s.id));
            }
        }
        // Resolve leaves first. Cycles would send readers back to a parent.
        let mut parents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut pending = BTreeMap::new();
        let mut ready = vec![];
        for skill in &r.skills {
            let mut seen = BTreeSet::new();
            for child in &skill.children {
                if !ids.contains(child) || !seen.insert(child) {
                    return Err(format!(
                        "Unknown or duplicate child {child} of {}",
                        skill.id
                    ));
                }
                parents.entry(child).or_default().push(&skill.id);
            }
            if skill.children.is_empty() {
                ready.push(skill.id.as_str());
            } else {
                pending.insert(skill.id.as_str(), skill.children.len());
            }
        }
        while let Some(done) = ready.pop() {
            for parent in parents.remove(done).unwrap_or_default() {
                let left = pending.get_mut(parent).unwrap();
                *left -= 1;
                if *left == 0 {
                    ready.push(parent);
                }
            }
        }
        if let Some((id, _)) = pending.iter().find(|(_, n)| **n > 0) {
            return Err(format!("Cyclic child dependency affecting {id}"));
        }
        Ok(r)
    }

    // Resolve mentions through the whole graph, but list only direct children in related().
    pub fn descendants<'a>(&'a self, parent: &'a Skill) -> BTreeSet<&'a str> {
        let mut seen = BTreeSet::new();
        if parent.children.is_empty() {
            return seen;
        }
        let index: BTreeMap<_, _> = self.skills.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut pending: Vec<_> = parent.children.iter().collect();
        while let Some(id) = pending.pop() {
            if seen.insert(id.as_str()) {
                pending.extend(&index[id.as_str()].children);
            }
        }
        seen
    }

    // Listings omit hidden skills, so the parent's entry names its direct hidden children.
    pub fn hidden_children(&self, parent: &Skill) -> String {
        let mut hidden: Vec<_> = parent
            .children
            .iter()
            .filter_map(|id| self.skills.iter().find(|s| &s.id == id && s.hidden))
            .collect();
        hidden.sort_by_key(|s| s.priority);
        hidden
            .iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn related(&self, store: &Store, parent: &Skill) -> String {
        if parent.children.is_empty() {
            return String::new();
        }
        let mut children = parent
            .children
            .iter()
            .filter_map(|id| self.skills.iter().find(|s| &s.id == id))
            .collect::<Vec<_>>();
        children.sort_by_key(|s| s.priority);
        let mut md = String::from(
            "\n\n## Related skills available through Skill Hub\n\nEach related skill has its own priority. Read relevant skills with `skills_read` using the linked URI.\n",
        );
        for child in children {
            child.append_listing(store, &mut md);
        }
        md
    }
    pub fn views(&self) -> BTreeMap<&str, View<'_>> {
        let mut groups: BTreeMap<&str, Vec<&Skill>> = self
            .categories
            .keys()
            .map(|k| (k.as_str(), vec![]))
            .collect();
        for s in &self.skills {
            let group = groups.entry(&s.category).or_default();
            if !s.hidden {
                group.push(s)
            }
        }
        groups
            .into_iter()
            .map(|(id, mut skills)| {
                skills.sort_by_key(|s| s.priority);
                let meta = self.categories.get(id).and_then(Option::as_ref);
                let name = meta
                    .and_then(|m| text(&m.name))
                    .map(String::from)
                    .unwrap_or_else(|| {
                        id.split('-')
                            .map(|s| format!("{}{}", s[..1].to_uppercase(), &s[1..]))
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
                let description = meta
                    .and_then(|m| text(&m.description))
                    .map(String::from)
                    .unwrap_or_else(|| format!("Skills for {}", id.replace('-', " ")));
                (
                    id,
                    View {
                        name,
                        description,
                        skills,
                        markdown: meta.and_then(|m| text(&m.markdown)),
                        tool: meta.and_then(|m| m.tool).unwrap_or(true),
                    },
                )
            })
            .collect()
    }
}

impl Skill {
    pub(crate) fn root(&self, store: &Store) -> Option<(std::path::PathBuf, bool)> {
        if self.source.starts_with("./") {
            let local = store.base.join(&self.source).canonicalize().ok()?;
            let allowed = store.base.canonicalize().ok()?.join("skills");
            if !local.starts_with(&allowed) || local == allowed {
                return None;
            }
            Some((local, false))
        } else {
            let published = store.data.join("published/skillhub").canonicalize().ok()?;
            let dir = published.join(&self.id).canonicalize().ok()?;
            dir.starts_with(published).then_some((dir, true))
        }
    }
    pub fn read(&self, store: &Store, path: &str) -> Option<String> {
        crate::sync::document(store, self, path)
    }
    pub fn append_listing(&self, store: &Store, md: &mut String) {
        let item = self.listing(store);
        let suffix = crate::sync::sections::hint(store, self, "SKILL.md");
        md.push_str(&format!(
            "\n- [{}.md{suffix}](skill://skillhub/{}/SKILL.md{suffix}) [{}]",
            self.id,
            self.id,
            self.priority.label()
        ));
        if let Some(desc) = item["description"].as_str() {
            md.push(' ');
            md.push_str(desc);
        }
    }
    pub fn listing(&self, store: &Store) -> Value {
        let description = text(&self.category_description)
            .or_else(|| text(&self.description))
            .map(String::from)
            .or_else(|| {
                let md = self.read(store, "SKILL.md")?.replace("\r\n", "\n");
                let (header, _) = md
                    .trim_start_matches('\u{feff}')
                    .strip_prefix("---\n")?
                    .split_once("\n---")?;
                let fields: Value = serde_yaml_ng::from_str(header).ok()?;
                Some(fields["description"].as_str()?.to_owned())
            });
        json!({"id":self.id,"priority":self.priority,"uri":format!("skill://skillhub/{}/SKILL.md",self.id),"description":description})
    }
}
