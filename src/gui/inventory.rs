//! Local display metadata only. Never open a connection or refresh an MCP cache.
use crate::profile::{Profile, catalog_key, read_json};
use serde::Deserialize;
use std::{collections::BTreeMap, io, sync::Arc, thread::JoinHandle, time::SystemTime};

pub type Inventory = BTreeMap<String, Integration>;
#[derive(Default)]
pub struct Integration {
    pub disabled: bool,
    pub description: String,
    pub tools: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
struct Entry {
    catalog: Catalog,
}
#[derive(Deserialize)]
struct Catalog {
    tools: Vec<Tool>,
}
#[derive(Deserialize)]
struct Tool {
    name: String,
    description: Option<String>,
}

fn load(profile: &Profile) -> io::Result<Inventory> {
    let mut inventory = Inventory::new();
    for (name, config) in profile.registrations()? {
        if !config.is_object() {
            continue;
        }
        let disabled = config["enabled"] == false;
        let description = config["description"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let key = catalog_key(&name, config)?;
        let file = profile.dir.join("catalog").join(format!("{key}.json"));
        let tools = read_json::<Entry>(&file).ok().map(|entry| {
            entry
                .catalog
                .tools
                .into_iter()
                .map(|tool| (tool.name, tool.description.unwrap_or_default()))
                .collect()
        });
        inventory.insert(
            name,
            Integration {
                disabled,
                description,
                tools,
            },
        );
    }
    Ok(inventory)
}

type Stamp = (SystemTime, Option<SystemTime>);
#[derive(Default)]
pub struct Reader {
    pub data: Inventory,
    stamp: Option<Stamp>,
    pending: Option<JoinHandle<io::Result<Inventory>>>,
}
impl Reader {
    // The launcher replaces files atomically, changing the catalog directory timestamp.
    pub fn poll(&mut self, profile: &Arc<Profile>) -> bool {
        if self.pending.as_ref().is_some_and(|job| job.is_finished()) {
            let job = self.pending.take().unwrap();
            if let Ok(Ok(data)) = job.join() {
                self.data = data;
                return true;
            }
            self.stamp = None;
        }
        if self.pending.is_some() {
            return false;
        }
        let Ok(settings) = profile
            .settings_path()
            .metadata()
            .and_then(|m| m.modified())
        else {
            return false;
        };
        let stamp = (
            settings,
            profile
                .dir
                .join("catalog")
                .metadata()
                .and_then(|m| m.modified())
                .ok(),
        );
        if self.stamp != Some(stamp) {
            let profile = profile.clone();
            if let Ok(job) = std::thread::Builder::new().spawn(move || load(&profile)) {
                self.pending = Some(job);
                self.stamp = Some(stamp);
            }
        }
        false
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::write_json;
    use serde_json::json;
    use std::{
        fs,
        path::Path,
        time::{Duration, Instant},
    };

    #[test]
    fn offline_inventory_follows_cache_and_profile_replacements() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(".tmp")
            .join(uuid::Uuid::new_v4().to_string());
        let profile = Arc::new(Profile::open(dir.clone(), 31321).unwrap());
        let mut settings = json!({"mcpServers":{
            "alpha":{"command":"never-run","description":"Example"},
            "beta":{"command":"missing","enabled":false},
            "broken":{"command":"missing"}
        }});
        write_json(&profile.settings_path(), &settings).unwrap();
        let cache = dir.join("catalog");
        fs::create_dir_all(&cache).unwrap();
        let path = |name| cache.join(format!("{}.json", profile.catalog_key(name).unwrap()));
        fs::write(path("broken"), b"{").unwrap();
        let mut reader = Reader::default();
        let refresh = |reader: &mut Reader| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !reader.poll(&profile) {
                assert!(Instant::now() < deadline, "inventory did not refresh");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        refresh(&mut reader);
        assert_eq!(reader.data.len(), 3);
        assert!(reader.data["beta"].disabled);
        assert!(reader.data["alpha"].tools.is_none());
        assert_eq!(reader.data["alpha"].description, "Example");
        assert!(reader.data["broken"].tools.is_none());
        assert!(!reader.poll(&profile));
        for name in ["find", "write"] {
            write_json(
                &path("alpha"),
                &json!({"updated":1,"catalog":{"tools":[
                    {"name":name,"inputSchema":{"type":"object"},"description":"From cache"}
                ]}}),
            )
            .unwrap();
            refresh(&mut reader);
            let tools = reader.data["alpha"].tools.as_ref().unwrap();
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[name], "From cache");
        }
        settings["mcpServers"]["alpha"]["command"] = json!("changed");
        settings["mcpServers"]
            .as_object_mut()
            .unwrap()
            .remove("beta");
        write_json(&profile.settings_path(), &settings).unwrap();
        refresh(&mut reader);
        assert_eq!(reader.data.len(), 2);
        assert!(reader.data["alpha"].tools.is_none());
        assert_eq!(fs::read(path("broken")).unwrap(), b"{");
        fs::remove_dir_all(dir).unwrap();
    }
}
