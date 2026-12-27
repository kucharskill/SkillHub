use crate::profile::{read_json, write_json};
use serde_json::{Value, json};
use std::{io, path::Path};

pub const API: &str = "https://api.github.com/repos/kucharskill/MCPHubLauncher/releases/latest";
pub const CONFIG: &str = "mcphub-launcher.json";
pub const HTTP_PORT: u16 = 31322;
const HUB_PORT: u16 = 31321;

pub fn ports(settings: &Value) -> (u16, u16) {
    let port = |key: &str, default| {
        settings[key]
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n != 0)
            .unwrap_or(default)
    };
    (port("hubPort", HUB_PORT), port("httpPort", HTTP_PORT))
}

pub fn load(dir: &Path) -> io::Result<Value> {
    let path = dir.join(CONFIG);
    let mut settings: Value = match read_json(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e),
    };
    let fields = settings
        .as_object_mut()
        .ok_or_else(|| io::Error::other("Invalid launcher settings"))?;
    let count = fields.len();
    fields.entry("profileBackupDir").or_insert(json!(""));
    fields.entry("updatePath").or_insert(json!(API));
    fields.entry("hubPort").or_insert(json!(HUB_PORT));
    fields.entry("httpPort").or_insert(json!(HTTP_PORT));
    if fields.len() != count {
        write_json(&path, &settings)?;
    }
    Ok(settings)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ports_validate_and_default_independently() {
        assert_eq!(
            ports(&json!({"hubPort":0,"httpPort":65536})),
            (31321, 31322)
        );
        assert_eq!(
            ports(&json!({"hubPort":41001,"httpPort":41002})),
            (41001, 41002)
        );
    }
}
