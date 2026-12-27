use crate::store::Store;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    #[serde(default, rename = "agentFiles")]
    pub agent_files: Vec<String>,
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
            if s.source.trim().is_empty()
                || s.entry.iter().chain(&s.fallback).any(|p| !valid_path(p))
            {
                return Err(format!("Invalid source or Markdown path for {}", s.id));
            }
        }
        Ok(r)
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
        if !valid_path(path) {
            return None;
        }
        if !self.source.starts_with("./")
            && let Some((md, _)) = crate::sync::document(store, self, path)
        {
            return Some(md);
        }
        let (root, published) = self.root(store)?;
        let read = |file: &str| {
            let p = root.join(file).canonicalize().ok()?;
            if !p.starts_with(&root) || !p.is_file() {
                return None;
            }
            fs::read_to_string(p).ok()
        };
        if published || path != "SKILL.md" {
            return read(path);
        }
        read(self.entry.as_deref().unwrap_or("SKILL.md"))
            .or_else(|| read(self.fallback.as_deref()?))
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
