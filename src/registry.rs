use crate::store::Store;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const READ_URI: &str = r#"On the `skillhub` MCP server, call `skills_read({"path":"<URI>"})`. Replace `<URI>` with the full linked URI exactly as shown."#;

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
    pub skills: Vec<Skill>,
}

#[derive(Default, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Skill,
    Category,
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
#[serde(untagged, deny_unknown_fields)]
pub enum Prepend {
    Text(String),
    File { file: String },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    /// Unique alias in skill://skillhub/<id>/SKILL.md.
    #[schemars(regex(pattern = "^[a-z0-9]+(-[a-z0-9]+)*$"))]
    pub id: String,
    #[serde(default, rename = "type")]
    pub kind: Kind,
    pub name: Option<String>,
    /// Stable category route when the original id conflicts with a skill.
    pub route: Option<String>,
    pub tool: Option<bool>,
    /// Keep links and parent descriptions, but omit standalone listings and native copies.
    #[serde(default)]
    pub hidden: bool,
    pub markdown: Option<String>,
    /// Markdown placed after frontmatter on every guide read, or a file under ./skills/.
    pub prepend: Option<Prepend>,
    /// Git URL, npm:package, composer:vendor/package or local ./skills/<directory>.
    #[serde(default)]
    pub source: String,
    /// Source-relative Markdown path. Defaults to SKILL.md.
    pub entry: Option<String>,
    pub fallback: Option<String>,
    /// Additional Git directories relative to the repository. Entry directories are included automatically.
    #[serde(default)]
    pub sparse: Vec<String>,
    /// Direct child IDs. Categories publish their direct children. Use [] to remove all links.
    #[serde(default)]
    pub children: Vec<String>,
    description: Option<String>,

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
    pub hidden_children: String,
    pub name: String,
    pub node: &'a Skill,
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
        let mut routes = BTreeSet::new();
        for s in &r.skills {
            if s.is_category() {
                if !valid_category(s.key()) || !routes.insert(s.key()) {
                    return Err(format!("Invalid or duplicate category route: {}", s.key()));
                }
            } else if s.route.is_some() || s.tool.is_some() {
                return Err("Only categories support route and tool".into());
            }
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
            if (s.source.is_empty()
                && (s.entry.is_some()
                    || s.fallback.is_some()
                    || (!s.is_category() && s.children.is_empty() && text(&s.markdown).is_none())))
                || (!s.source.is_empty() && (s.source.trim().is_empty() || s.markdown.is_some()))
                || s.entry.iter().chain(&s.fallback).any(|p| !valid_path(p))
                || matches!(&s.prepend, Some(Prepend::File { file }) if !file.strip_prefix("./skills/").is_some_and(valid_path))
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
    pub fn descendants<'a>(&'a self, parent: &'a Skill) -> BTreeMap<&'a str, &'a Skill> {
        let mut seen = BTreeMap::new();
        if parent.children.is_empty() {
            return seen;
        }
        let index: BTreeMap<_, _> = self.skills.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut pending: Vec<_> = parent.children.iter().collect();
        while let Some(id) = pending.pop() {
            let child = index[id.as_str()];
            if seen.insert(id.as_str(), child).is_none() {
                pending.extend(&child.children);
            }
        }
        seen
    }

    pub fn children<'a>(&'a self, parent: &Skill) -> Vec<&'a Skill> {
        let mut children: Vec<_> = parent
            .children
            .iter()
            .filter_map(|id| self.skills.iter().find(|s| &s.id == id))
            .collect();
        children.sort_by_key(|s| s.priority);
        children
    }
    // Keep the related list when a category links to a hidden guide.
    pub fn content_chain<'a>(&'a self, start: &'a Skill) -> Vec<&'a Skill> {
        let mut chain = vec![start];
        let mut node = start;
        while node.is_category()
            && let [id] = node.children.as_slice()
        {
            let child = self
                .skills
                .iter()
                .find(|s| s.id == *id)
                .expect("validated child");
            if child.hidden {
                break;
            }
            node = child;
            chain.push(node);
        }
        chain
    }
    pub fn child_names(&self, parent: &Skill) -> String {
        Self::names(self.children(parent))
    }
    fn names(children: Vec<&Skill>) -> String {
        children
            .into_iter()
            .map(|s| s.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub fn append_child_names(&self, text: &mut String, parent: &Skill) {
        let names = self.child_names(parent);
        if !names.is_empty() {
            text.push_str(&format!(" ({names})"));
        }
    }
    // Each native folder and the mandatory list get one entry per published id.
    pub fn published(&self) -> impl Iterator<Item = &Skill> {
        let mut seen = BTreeSet::new();
        self.views()
            .into_values()
            .flat_map(|v| std::iter::once(v.node).chain(v.skills))
            .filter(move |s| seen.insert(&s.id))
    }
    pub fn parent_category(&self, s: &Skill) -> Option<&Skill> {
        self.skills
            .iter()
            .find(|p| p.is_category() && p.children.contains(&s.id))
    }
    pub fn read_target(
        &self,
        tool: &str,
        args: &serde_json::Map<String, Value>,
    ) -> Option<(&Skill, String)> {
        let (key, value) = args.iter().next()?;
        let input = value.as_str()?;
        match (tool, key.as_str()) {
            ("skills_read", "path") | ("skills_catalog", "skill") if !input.contains("://") => {
                let (alias, path) = crate::sync::sections::shortcut(input);
                Some((self.skills.iter().find(|s| s.id == alias)?, path))
            }
            ("skills_read", "path" | "uri") => self.resolve_uri(input),
            ("skills_catalog", "category") => {
                self.resolve_uri(&format!("skill://skillhub/categories/{input}.md"))
            }
            _ => None,
        }
    }

    pub fn resolve_uri(&self, uri: &str) -> Option<(&Skill, String)> {
        let (alias, path) = uri.strip_prefix("skill://skillhub/")?.split_once('/')?;
        if alias == "categories" && !path.starts_with("SKILL.md") {
            let end = path.find(['#', '?']).unwrap_or(path.len());
            let key = path[..end].strip_suffix(".md")?;
            let s = self
                .skills
                .iter()
                .find(|s| s.is_category() && s.key() == key)?;
            Some((s, format!("SKILL.md{}", &path[end..])))
        } else {
            Some((self.skills.iter().find(|s| s.id == alias)?, path.to_owned()))
        }
    }

    pub fn related(&self, store: &Store, parent: &Skill, suggest: bool) -> String {
        if parent.children.is_empty() {
            return String::new();
        }
        let mut md =
            format!("\n\n## Related skills\n\nEach skill has its own priority. {READ_URI}\n",);
        for child in self.children(parent) {
            let link = child.link(store, suggest.then_some(self));
            md.push_str(&format!(
                "\n- [{}]({}) [{}]",
                link.short,
                link.uri,
                child.priority.label()
            ));
            self.append_child_names(&mut md, child);
            if let Some(desc) = child.description(store) {
                md.push(' ');
                md.push_str(&desc);
            }
        }
        md
    }
    pub fn views(&self) -> BTreeMap<&str, View<'_>> {
        self.skills
            .iter()
            .filter(|s| s.is_category() && !s.hidden)
            .map(|s| {
                let (hidden_children, skills) =
                    self.children(s).into_iter().partition(|c| c.hidden);
                (
                    s.key(),
                    View {
                        name: s.title(),
                        node: s,
                        tool: s.tool.unwrap_or(true),
                        skills,
                        hidden_children: Self::names(hidden_children),
                    },
                )
            })
            .collect()
    }
}

pub struct EntryLink {
    pub short: String,
    pub uri: String,
}

impl Skill {
    pub fn prepend_text(&self, store: &Store) -> std::io::Result<String> {
        match &self.prepend {
            None => Ok(String::new()),
            Some(Prepend::Text(text)) => Ok(text.clone()),
            Some(Prepend::File { file }) => {
                let path = store.base.join(file).canonicalize()?;
                if !path.starts_with(store.base.canonicalize()?.join("skills")) || !path.is_file() {
                    return Err(std::io::Error::other("Expected a file under ./skills/"));
                }
                std::fs::read_to_string(path)
            }
        }
    }

    pub fn is_category(&self) -> bool {
        self.kind == Kind::Category
    }
    pub fn key(&self) -> &str {
        self.route.as_deref().unwrap_or(&self.id)
    }
    pub fn title(&self) -> String {
        text(&self.name).map(String::from).unwrap_or_else(|| {
            self.key()
                .split('-')
                .map(|s| format!("{}{}", s[..1].to_uppercase(), &s[1..]))
                .collect::<Vec<_>>()
                .join(" ")
        })
    }
    pub(crate) fn configured_description(&self) -> Option<&str> {
        text(&self.description)
    }
    pub fn summary(&self, store: &Store) -> String {
        self.description(store)
            .unwrap_or_else(|| format!("Skills for {}", self.key().replace('-', " ")))
    }
    pub fn uri(&self) -> String {
        format!("skill://skillhub/{}/SKILL.md", self.id)
    }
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
    pub fn link(&self, store: &Store, reg: Option<&Registry>) -> EntryLink {
        let suffix = reg.map_or("", |reg| {
            crate::sync::sections::hint(store, reg, self, "SKILL.md")
        });
        EntryLink {
            short: format!("{}.md{suffix}", self.id),
            uri: format!("{}{suffix}", self.uri()),
        }
    }
    pub fn description(&self, store: &Store) -> Option<String> {
        self.configured_description().map(String::from).or_else(|| {
            if self.source.is_empty() {
                return None;
            }
            crate::sync::sections::source_description(&self.read(store, "SKILL.md")?)
        })
    }
}
