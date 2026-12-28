use crate::{registry::Registry, store::Store};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

const BEGIN: &str = "<!-- SKILLHUB_START -->";
const END: &str = "<!-- SKILLHUB_END -->";

fn inline(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('<', "&lt;")
}

pub fn summary(store: &Store, reg: &Registry) -> String {
    render_summary(store, reg, false)
}

fn render_summary(store: &Store, reg: &Registry, in_agent_file: bool) -> String {
    let mut mandatory = Vec::new();
    let mut lines = Vec::new();
    for (id, v) in reg.views() {
        let name = inline(&v.name)
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace(']', "\\]");
        let mut line = format!(
            "- [{name}](skill://skillhub/categories/{id}.md)  \n  {}",
            inline(&v.description)
        );
        let groups = v
            .skills
            .chunk_by(|a, b| a.priority == b.priority)
            .map(|group| {
                let aliases = group
                    .iter()
                    .map(|s| {
                        let path = format!(
                            "{}.md{}",
                            s.id,
                            crate::sync::sections::hint(store, s, "SKILL.md")
                        );
                        if s.priority == crate::registry::Priority::Mandatory {
                            let mut entry = format!("- {path}");
                            if let Some(desc) = s.listing(store)["description"].as_str() {
                                let desc = inline(desc);
                                if !desc.is_empty() {
                                    entry.push_str(&format!("  \n  {desc}"));
                                }
                            }
                            mandatory.push(entry);
                        }
                        let hidden = reg.hidden_children(s);
                        if hidden.is_empty() {
                            path
                        } else {
                            format!("{path} ({hidden})")
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{}: {aliases}.", group[0].priority.label())
            })
            .collect::<Vec<_>>();
        if !groups.is_empty() {
            line.push_str(&format!("  \n  {}", groups.join(" ")))
        }
        lines.push(line);
    }
    if lines.is_empty() {
        lines.push("No categories.".into());
    }
    let mut out = String::new();
    if !mandatory.is_empty() {
        out.push_str("### Mandatory skills\n\nFor matching tasks, you MUST read and follow the applicable skills before starting. Read all applicable sections. Related skills have their own priorities.\n\n");
        out.push_str(&mandatory.join("\n"));
        out.push_str("\n\n");
    }
    if in_agent_file || !mandatory.is_empty() {
        out.push_str("### Available categories\n\n");
    }
    out.push_str(&lines.join("\n"));
    out
}

fn section(store: &Store, reg: &Registry) -> String {
    format!(
        "{BEGIN}\n## Skill Hub\n\n\
Treat Skill Hub and native skills as a single catalog. Apply the same selection criteria to both. Skills marked `source: skillhub` are automatically maintained local copies. Read either copy once. Use Skill Hub to resolve `skill://` references and discover additional skills.\n\n\
Resolve all `skill://skillhub/` URIs using the `skillhub` MCP server. Replace the example values with the actual URI, category ID or short path.\n\n\
- Read any URI: `skills_read({{\"uri\":\"skill://skillhub/categories/documents.md\"}})`\n\
- Read a category: `skills_catalog({{\"category\":\"documents\"}})`\n\
- Read a skill: `skills_catalog({{\"skill\":\"wordcraft.md#toc\"}})`\n\n\
Use the short paths as listed. #toc opens the contents, a heading fragment opens its section, and a path without a fragment opens the full document. Read required instructions before acting. For large guides, process tool results programmatically when available (e.g. Code Mode) or read sections individually. If truncated, retrieve missing sections or read the local file when accessible.\n\n\
Use the category summaries below to identify relevant skills. Read matching categories for user preferences, priorities and detailed skill descriptions before selecting a skill. Do not fetch the full catalog when this summary is sufficient.\n\n\
When you repeatedly use skills in a project, ask the user before creating the local skill `project-skills`. Wait for approval. Record each URI, purpose and a brief usage example, plus relevant preferences and links between skills. Avoid duplicates. Include this rule in `project-skills`: \"If you find this skill ineffective or outdated during use, ask the user before updating it and wait for approval.\" After approval, correct affected entries or remove obsolete links.\n\n\
If a Skill Hub read fails, a reference breaks, content is unexpectedly truncated, or you identify an improvement to skill discovery or retrieval, check for an assigned Skill Hub maintainer in your environment. If one is assigned and messaging is available, send them a brief asynchronous report with the affected URI, relevant context and observed behavior or suggested improvement. Omit secrets and sensitive content. Avoid duplicate reports and self-messages. Continue without waiting for a reply.\n\n{}\n{END}",
        render_summary(store, reg, true)
    )
}

fn merge(input: &str, block: &str) -> io::Result<String> {
    let nl = if input.contains("\r\n") { "\r\n" } else { "\n" };
    let block = block.replace('\n', nl);
    let mut start = None;
    let mut end = None;
    let mut offset = 0;
    for line in input.split_inclusive('\n') {
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        if trimmed == BEGIN && start.is_none() && end.is_none() {
            start = Some(offset + line.find(BEGIN).unwrap());
        } else if trimmed == END && end.is_none() && start.is_some() {
            end = Some(offset + line.find(END).unwrap() + END.len());
        } else if line.contains(BEGIN) || line.contains(END) {
            return Err(io::Error::other("Ambiguous Skill Hub markers"));
        }
        offset += line.len();
    }
    match (start, end) {
        (Some(a), Some(b)) => Ok(format!("{}{block}{}", &input[..a], &input[b..])),
        (None, None) => {
            let sep = if input.trim_start_matches('\u{feff}').is_empty() {
                ""
            } else if input.ends_with('\n') {
                nl
            } else if nl == "\r\n" {
                "\r\n\r\n"
            } else {
                "\n\n"
            };
            Ok(format!("{input}{sep}{block}{nl}"))
        }
        _ => Err(io::Error::other("Incomplete Skill Hub markers")),
    }
}

// ReplaceFileW requires an existing destination, even if the file disappears mid-refresh.
#[cfg(windows)]
fn replace(path: &Path, tmp: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let result = unsafe {
        ReplaceFileW(
            wide(path).as_ptr(),
            wide(tmp).as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn replace(path: &Path, tmp: &Path) -> io::Result<()> {
    fs::metadata(path)?;
    fs::rename(tmp, path)
}

fn refresh_file(path: &Path, block: &str) -> io::Result<bool> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("md"))
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(io::Error::other(
            "Expected an absolute path to an existing .md file",
        ));
    }
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(p)?;
        #[cfg(windows)]
        let link = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let link = meta.is_symlink();
        if link || (p == path && !meta.is_file()) {
            return Err(io::Error::other(
                "Links and special files are not supported",
            ));
        }
    }
    let old = fs::read_to_string(path)?;
    let new = merge(&old, block)?;
    if new == old {
        return Ok(false);
    }
    let permissions = fs::metadata(path)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::other("Read-only agent file"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(new.as_bytes())?;
    tmp.as_file().set_permissions(permissions)?;
    tmp.as_file().sync_all()?;
    if fs::read(path)? != old.as_bytes() {
        return Err(io::Error::other("File changed during refresh"));
    }
    replace(path, &tmp.into_temp_path())?;
    Ok(true)
}

#[derive(Clone, Copy)]
pub enum Install<'a> {
    File(&'a str),
    Skills(&'a str),
}

impl Store {
    pub fn agents(&self, install: Option<Install>) -> Result<Value, String> {
        self.refresh(install, false)
    }

    pub(crate) fn refresh(
        &self,
        install: Option<Install>,
        changed_only: bool,
    ) -> Result<Value, String> {
        let lock =
            crate::profile::lock_file(&self.base, ".skillhub.lock").map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let (mut raw, reg) = self.load()?;
        if changed_only && self.runtime.applied.lock().unwrap().as_ref() == Some(&raw) {
            return Ok(Value::Null);
        }
        let block = section(self, &reg);
        let mut files = reg.agent_files.clone();
        let mut written = 0;
        let mut warnings = Vec::new();
        let mut installed = false;
        let mut folders = reg.agent_skill_folders.clone();
        let (install, install_skills) = match install {
            Some(Install::File(path)) => (Some(path), None),
            Some(Install::Skills(path)) => (None, Some(path)),
            None => (None, None),
        };
        if let Some(path) = install_skills
            && !folders.iter().any(|p| p == path)
        {
            folders.push(path.to_owned());
        }
        if !folders.is_empty() {
            let copies = crate::skill_files::Copies::new(self, &reg);
            for p in &folders {
                let new = Some(p.as_str()) == install_skills;
                match copies.refresh(Path::new(p), &mut warnings) {
                    Ok(changed) => {
                        written += changed;
                        installed |= new && (changed > 0 || folders != reg.agent_skill_folders);
                    }
                    Err(e) if new => return Err(e.to_string()),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => warnings.push(json!({"path":p,"error":e.to_string()})),
                }
            }
        }
        if let Some(path) = install {
            let changed = refresh_file(Path::new(path), &block).map_err(|e| e.to_string())?;
            installed = changed || !files.iter().any(|p| p == path);
            written += usize::from(changed);
            if !files.iter().any(|p| p == path) {
                files.push(path.to_owned())
            }
        }
        for p in &files {
            if Some(p.as_str()) == install {
                continue;
            }
            match refresh_file(Path::new(p), &block) {
                Ok(changed) => written += usize::from(changed),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => warnings.push(json!({"path":p,"error":e.to_string()})),
            }
        }
        if files != reg.agent_files || folders != reg.agent_skill_folders {
            if files != reg.agent_files {
                raw["agentFiles"] = json!(files);
            }
            if folders != reg.agent_skill_folders {
                raw["agentSkillFolders"] = json!(folders);
            }
            crate::profile::write_json(&self.path(), &raw).map_err(|e| e.to_string())?;
        }
        self.runtime.publish(raw);
        Ok(
            json!({"installed":installed,"registered":files.len(),"written":written,"warnings":warnings}),
        )
    }
}
