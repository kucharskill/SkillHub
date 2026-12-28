use crate::{
    registry::Registry,
    settings::{API, CONFIG, HTTP_PORT},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Store {
    pub runtime: std::sync::Arc<crate::watch::Runtime>,
    pub base: PathBuf,
    pub data: PathBuf,
}

pub(crate) fn save(path: &Path, bytes: &[u8], create: bool) -> std::io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if create {
        match tmp.persist_noclobber(path) {
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => (),
            result => {
                result?;
            }
        }
    } else {
        tmp.persist(path)?;
    }
    Ok(())
}
impl Store {
    pub fn path(&self) -> PathBuf {
        self.base.join(CONFIG)
    }
    pub fn init(&self) -> std::io::Result<()> {
        let lock = crate::profile::lock_file(&self.base, ".skillhub.lock")?;
        lock.lock()?;
        let legacy = self.base.join("skillhub.yaml");
        let exists = self.path().try_exists()?;
        let mut raw: Value = if exists {
            crate::profile::read_json(&self.path())?
        } else if legacy.try_exists()? {
            let doc: serde_yaml_ng::Value =
                serde_yaml_ng::from_slice(&fs::read(legacy)?).map_err(std::io::Error::other)?;
            serde_json::to_value(doc)?
        } else {
            let skill = self.base.join("skills/tailwindcss/SKILL.md");
            fs::create_dir_all(skill.parent().unwrap())?;
            save(
                &skill,
                include_bytes!("../skills/tailwindcss/SKILL.md"),
                true,
            )?;
            serde_json::from_str(include_str!("../defaults/skill-hub.json"))?
        };
        let fields = raw
            .as_object_mut()
            .ok_or_else(|| std::io::Error::other("Expected a JSON object"))?;
        let before = fields.len();
        fields.entry("httpPort").or_insert(json!(HTTP_PORT));
        fields.entry("profileBackupDir").or_insert(json!(""));
        fields.entry("updatePath").or_insert(json!(API));
        fields.entry("skills").or_insert(json!([]));
        let reset = fields["updatePath"].is_null()
            || fields["updatePath"]
                .as_str()
                .is_some_and(|v| v.trim().is_empty());
        if reset {
            fields.insert("updatePath".into(), json!(API));
        }
        let changed = reset || fields.len() != before;
        Registry::parse(&raw).map_err(std::io::Error::other)?;
        if !exists || changed {
            save(&self.path(), &serde_json::to_vec_pretty(&raw)?, !exists)?;
        }
        Ok(())
    }
    pub fn load(&self) -> Result<(Value, Registry), String> {
        let raw: Value = crate::profile::read_json(&self.path()).map_err(|e| e.to_string())?;
        let cfg = Registry::parse(&raw)?;
        Ok((raw, cfg))
    }
    pub fn change(&self, op: &str, mut args: Value) -> Result<(), String> {
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.base.join(".skillhub.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|_| "Another configuration change is in progress")?;
        let (mut raw, cfg) = self.load()?;
        let id = args["id"].as_str().ok_or("Missing id")?.to_owned();
        if op.ends_with("_category") {
            let exists = cfg.views().contains_key(id.as_str());
            args.as_object_mut().unwrap().remove("id");
            match op {
                "add_category" if exists => {
                    return Err("Category already exists. Use edit_category.".into());
                }
                "delete_category" => {
                    if raw["categories"]
                        .as_object_mut()
                        .and_then(|m| m.remove(&id))
                        .is_none()
                    {
                        return Err("No category overrides to delete".into());
                    }
                }
                "add_category" | "edit_category" => {
                    if op == "edit_category" && !exists {
                        return Err("Unknown category".into());
                    }
                    let meta = &mut raw["categories"][&id];
                    if meta.is_null() {
                        *meta = json!({})
                    }
                    patch(meta, args);
                }
                _ => return Err("Unknown operation".into()),
            }
        } else {
            let items = raw["skills"]
                .as_array_mut()
                .ok_or("Expected a skills list")?;
            let index = items.iter().position(|s| s["id"] == id);
            match (op, index) {
                ("add_skill", None) => items.push(args),
                ("add_skill", Some(_)) => return Err("Duplicate skill id".into()),
                ("edit_skill", Some(i)) => patch(&mut items[i], args),
                ("delete_skill", Some(i)) => {
                    items.remove(i);
                }
                _ => return Err("Unknown skill".into()),
            }
        }
        Registry::parse(&raw)?;
        let encoded = serde_json::to_vec_pretty(&raw).map_err(|e| e.to_string())?;
        save(&self.path(), &encoded, false).map_err(|e| e.to_string())?;
        Ok(())
    }
}

fn patch(target: &mut Value, fields: Value) {
    for (key, value) in fields.as_object().unwrap() {
        if value.is_null() {
            target.as_object_mut().unwrap().remove(key);
        } else {
            target[key] = value.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_preserves_overrides_and_local_files() {
        fs::create_dir_all(".tmp").unwrap();
        let temp = tempfile::tempdir_in(".tmp").unwrap();
        let store = Store {
            runtime: Default::default(),
            base: temp.path().to_owned(),
            data: temp.path().join("data"),
        };
        store.init().unwrap();
        let local = temp.path().join("skills/tailwindcss/SKILL.md");
        fs::write(&local, "custom").unwrap();
        store
            .change(
                "edit_category",
                json!({"id":"documents","name":"My docs","description":null}),
            )
            .unwrap();
        let next = Store {
            runtime: Default::default(),
            base: temp.path().to_owned(),
            data: temp.path().join("data"),
        };
        next.init().unwrap();
        let (_, reg) = next.load().unwrap();
        let views = reg.views();
        assert_eq!(views["documents"].name, "My docs");
        assert_eq!(views["documents"].description, "Skills for documents");
        assert!(
            views["documents"]
                .markdown
                .unwrap()
                .contains("skill://skillhub/pdfcraft/")
        );
        assert_eq!(fs::read_to_string(local).unwrap(), "custom");
        assert_eq!(reg.skills.len(), 9);
    }

    #[test]
    fn invalid_config_is_never_reseeded_or_overwritten() {
        fs::create_dir_all(".tmp").unwrap();
        let temp = tempfile::tempdir_in(".tmp").unwrap();
        let store = Store {
            runtime: Default::default(),
            base: temp.path().to_owned(),
            data: temp.path().join("data"),
        };
        for yaml in ["skills: []\nskills: []", "skills: invalid", "skills: ["] {
            fs::write(store.path(), yaml).unwrap();
            assert!(store.init().is_err());
            assert!(store.change("add_category", json!({"id":"demo"})).is_err());
            assert_eq!(fs::read_to_string(store.path()).unwrap(), yaml);
        }
    }
}
