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

fn section(reg: &Registry) -> String {
    let mut block = format!(
        "{BEGIN}\n## Skill Hub\n\n\
Treat Skill Hub as an extension of your native skills catalog. Apply the same selection criteria to both. Use the list below without fetching the catalog on every request.\n\
Read the matching category on the skillhub MCP server for its guidance and skill descriptions. Pass each full skill://skillhub/ URI to skills_read as the uri argument.\n\
When a skill is regularly useful in a project, record its URI and purpose in the project's SKILLS.md and link that file from the project's agent instructions. Update existing entries to avoid duplicates.\n\n### Available categories\n"
    );
    for (id, v) in reg.views() {
        let tool = if v.tool {
            format!("skills_{id}()")
        } else {
            format!("skills_category({{\"id\":\"{id}\"}})")
        };
        block.push_str(&format!(
            "\n- {} (\u{60}{tool}\u{60}): {}",
            inline(&v.name),
            inline(&v.description)
        ));
        if !v.skills.is_empty() {
            let list = v
                .skills
                .iter()
                .map(|s| format!("{} [{}]", s.id, json!(s.priority).as_str().unwrap()))
                .collect::<Vec<_>>()
                .join(", ");
            block.push_str(&format!("\n  - {list}"));
        }
    }
    format!("{block}\n{END}")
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

static LAST_REFRESH: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);
fn fingerprint(store: &Store, raw: &Value) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::new()
        .chain_update(store.path().as_os_str().as_encoded_bytes())
        .chain_update(raw.to_string())
        .finalize()
        .into()
}
impl Store {
    pub fn catalog(&self) -> Result<(Value, Registry), String> {
        let (raw, reg) = self.load()?;
        if !reg.agent_files.is_empty()
            && *LAST_REFRESH.lock().unwrap() != Some(fingerprint(self, &raw))
        {
            self.agents(None)?;
        }
        Ok((raw, reg))
    }

    pub fn agents(&self, install: Option<&str>) -> Result<Value, String> {
        let lock =
            crate::profile::lock_file(&self.base, ".skillhub.lock").map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let (mut raw, reg) = self.load()?;
        let block = section(&reg);
        let mut files = reg.agent_files.clone();
        let mut written = 0;
        let mut removed = 0;
        let mut warnings = Vec::new();
        if let Some(path) = install {
            written +=
                usize::from(refresh_file(Path::new(path), &block).map_err(|e| e.to_string())?);
            if !files.iter().any(|p| p == path) {
                files.push(path.to_owned())
            }
        }
        files.retain(|p| {
            if Some(p.as_str()) == install {
                return true;
            }
            match refresh_file(Path::new(p), &block) {
                Ok(changed) => written += usize::from(changed),
                Err(e)
                    if e.kind() == io::ErrorKind::NotFound
                        && Path::new(p)
                            .ancestors()
                            .last()
                            .is_some_and(|root| root.is_dir()) =>
                {
                    removed += 1;
                    return false;
                }
                Err(e) => warnings.push(json!({"path":p,"error":e.to_string()})),
            }
            true
        });
        if files != reg.agent_files {
            raw["agentFiles"] = json!(files);
            crate::profile::write_json(&self.path(), &raw).map_err(|e| e.to_string())?;
        }
        *LAST_REFRESH.lock().unwrap() = Some(fingerprint(self, &raw));
        Ok(
            json!({"registered":files.len(),"written":written,"removed":removed,"warnings":warnings}),
        )
    }
}
