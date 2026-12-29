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
        let migrated = crate::migration::normalize(&mut raw).map_err(std::io::Error::other)?;
        Registry::parse(&raw).map_err(std::io::Error::other)?;
        if !exists || changed || migrated {
            save(&self.path(), &serde_json::to_vec_pretty(&raw)?, !exists)?;
        }
        Ok(())
    }
    pub fn load(&self) -> Result<(Value, Registry), String> {
        let mut raw: Value = crate::profile::read_json(&self.path()).map_err(|e| e.to_string())?;
        crate::migration::normalize(&mut raw)?;
        let cfg = Registry::parse(&raw)?;
        Ok((raw, cfg))
    }
    pub fn change(&self, op: &str, mut args: Value) -> Result<String, String> {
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
        let (action, kind) = op.split_once('_').ok_or("Unknown operation")?;
        let items = raw["skills"]
            .as_array_mut()
            .ok_or("Expected a skills list")?;
        if kind == "category" {
            args["type"] = json!("category");
            if let Some(category) = cfg.skills.iter().find(|s| s.is_category() && s.key() == id) {
                args["id"] = json!(category.id);
            } else if action != "add" {
                return Err("Unknown category".into());
            }
        }
        let node_id = args["id"].as_str().ok_or("Missing skill id")?.to_owned();
        let index = items.iter().position(|s| s["id"] == args["id"]);
        match (action, index) {
            ("add", None) => items.push(args),
            ("add", Some(_)) => return Err("Duplicate skill id".into()),
            ("edit", Some(i)) => {
                if args.get("category").is_some() {
                    return Err("Edit category children to change membership".into());
                }
                patch(&mut items[i], args)
            }
            ("delete", Some(i)) => {
                items.remove(i);
                for parent in items.iter_mut().filter(|s| s["type"] == "category") {
                    if let Some(children) = parent.get_mut("children").and_then(Value::as_array_mut)
                    {
                        children.retain(|v| v != &args["id"]);
                    }
                }
            }
            _ => return Err("Unknown skill or action".into()),
        }
        crate::migration::normalize(&mut raw)?;
        let next = Registry::parse(&raw)?;
        let result = if action == "delete" { &cfg } else { &next };
        let skill = result
            .skills
            .iter()
            .find(|s| s.id == node_id)
            .ok_or("Unknown skill")?;
        if action != "delete" {
            skill
                .prepend_text(self)
                .map_err(|e| format!("Invalid prepend for {node_id}: {e}"))?;
        }
        let uri = skill.link(self, (action != "delete").then_some(result)).uri;
        let encoded = serde_json::to_vec_pretty(&raw).map_err(|e| e.to_string())?;
        save(&self.path(), &encoded, false).map_err(|e| e.to_string())?;
        Ok(uri)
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
        assert_eq!(
            views["documents"].node.summary(&next),
            "Skills for documents"
        );
        assert!(
            views["documents"]
                .node
                .markdown
                .as_deref()
                .unwrap()
                .contains("skill://skillhub/pdfcraft/")
        );
        assert_eq!(fs::read_to_string(local).unwrap(), "custom");
        assert_eq!(reg.skills.len(), 12);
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
