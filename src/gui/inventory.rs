use crate::profile::Profile;
use std::{collections::BTreeMap, io, sync::Arc, thread::JoinHandle, time::SystemTime};

pub type Inventory = BTreeMap<String, Category>;
#[derive(Default)]
pub struct Category {
    pub disabled: bool,
    pub description: String,
    pub tools: Option<BTreeMap<String, String>>,
}

fn load(profile: &Profile) -> io::Result<Inventory> {
    let (_, reg) = profile.store.catalog().map_err(io::Error::other)?;
    Ok(reg
        .views()
        .into_iter()
        .map(|(id, v)| {
            let tools = v
                .skills
                .into_iter()
                .map(|s| {
                    (
                        format!("{}.md", s.id),
                        s.listing(&profile.store)["description"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    )
                })
                .collect();
            (
                id.to_owned(),
                Category {
                    disabled: !v.tool,
                    description: v.description,
                    tools: Some(tools),
                },
            )
        })
        .collect())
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
                .join("published")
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
