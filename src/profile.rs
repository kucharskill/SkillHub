use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
struct Credentials {
    token: String,
    jwt_secret: String,
    admin_password: String,
}

pub struct Profile {
    pub dir: PathBuf,
    pub port: u16,
    credentials: Credentials,
    pub backup_dir: Option<PathBuf>,
}

pub fn default_dir() -> io::Result<PathBuf> {
    Ok(env::current_exe()?.with_file_name("data"))
}

pub fn lock_file(dir: &Path, name: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))
}

fn secret() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)
}

pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    atomic_write(path, |file| {
        serde_json::to_writer_pretty(&mut *file, value)?;
        file.write_all(b"\n")
    })
}

fn atomic_write(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    // The temporary file is on the same volume; a reader never sees partial JSON.
    let staged = path.with_extension(format!("{}.tmp", Uuid::new_v4().simple()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&staged)?;
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&staged, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(staged);
    }
    result
}

fn backup_settings(source: &Path, dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let dir = dir.canonicalize()?;
    let profile = source
        .parent()
        .ok_or_else(|| io::Error::other("Missing profile directory"))?;
    if profile == dir {
        return Err(io::Error::other(
            "Backup directory matches the active profile",
        ));
    }
    let lock = lock_file(profile, "profile.lock")?;
    lock.lock()?;
    let bytes = fs::read(source)?;
    if !serde_json::from_slice::<Value>(&bytes)?["mcpServers"].is_object() {
        return Err(io::Error::other("Invalid MCPHub settings"));
    }
    atomic_write(&dir.join("mcp_settings.json"), |file| {
        file.write_all(&bytes)
    })
}

impl Profile {
    pub fn open(dir: PathBuf, port: u16) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let dir = dir.canonicalize()?;
        let lock = lock_file(&dir, "profile.lock")?;
        lock.lock()?;
        let credentials_path = dir.join("credentials.json");
        let credentials = match read_json(&credentials_path) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if dir.join("mcp_settings.json").exists() {
                    return Err(io::Error::other(
                        "Existing hub settings require the original profile credentials",
                    ));
                }
                let credentials = Credentials {
                    token: format!("mcphub_{}", secret()),
                    jwt_secret: secret(),
                    admin_password: format!("Aa1!{}", secret()),
                };
                write_json(&credentials_path, &credentials)?;
                credentials
            }
            Err(error) => return Err(error),
        };
        let profile = Self {
            dir,
            port,
            credentials,
            backup_dir: None,
        };
        if !profile.settings_path().exists() {
            let token_hash = format!("{:x}", Sha256::digest(profile.token().as_bytes()));
            write_json(
                &profile.settings_path(),
                &json!({
                    "mcpServers": {},
                    "users": [],
                    "bearerKeys": [{
                        "id": Uuid::new_v4().to_string(),
                        "name": "MCP Hub Launcher",
                        "tokenHash": token_hash,
                        "kind": "system",
                        "enabled": true,
                        "accessType": "all"
                    }],
                    "systemConfig": {"routing": {"enableBearerAuth": true}}
                }),
            )?;
        }
        Ok(profile)
    }

    pub async fn backup(self: &std::sync::Arc<Self>) {
        let Some(dir) = self.backup_dir.clone() else {
            return;
        };
        let source = self.settings_path();
        let result = tokio::task::spawn_blocking(move || backup_settings(&source, &dir)).await;
        if !matches!(result, Ok(Ok(()))) {
            crate::diagnostics::record(json!({"event":"profile.backup_failed"}));
            eprintln!("Could not back up mcp_settings.json. Check profileBackupDir.");
        }
    }

    pub fn http_token(&self, create: bool) -> io::Result<String> {
        let path = self.dir.join("http-token.json");
        let http_token: String = match read_json(&path) {
            Ok(value) => value,
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                let value = secret();
                write_json(&path, &value)?;
                value
            }
            Err(e) => return Err(e),
        };
        if http_token.len() != 64 || !http_token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::other("Invalid launcher HTTP token"));
        }
        Ok(http_token)
    }

    pub fn settings_path(&self) -> PathBuf {
        self.dir.join("mcp_settings.json")
    }

    pub fn token(&self) -> &str {
        &self.credentials.token
    }

    pub fn admin_password(&self) -> &str {
        &self.credentials.admin_password
    }

    pub fn jwt_secret(&self) -> &str {
        &self.credentials.jwt_secret
    }

    pub fn registrations(&self) -> io::Result<BTreeMap<String, Value>> {
        #[derive(Deserialize)]
        struct Settings {
            #[serde(rename = "mcpServers")]
            servers: BTreeMap<String, Value>,
        }
        Ok(read_json::<Settings>(&self.settings_path())?.servers)
    }

    pub fn servers(&self) -> io::Result<BTreeMap<String, Value>> {
        let mut servers = self.registrations()?;
        servers.retain(|_, v| v.is_object() && v["enabled"] != false);
        Ok(servers)
    }

    pub fn catalog_key(&self, server: &str) -> io::Result<String> {
        self.catalog_context(server).map(|(key, _)| key)
    }

    pub fn catalog_context(&self, server: &str) -> io::Result<(String, usize)> {
        let mut servers = self.servers()?;
        let count = servers.len();
        let config = servers
            .remove(server)
            .ok_or_else(|| io::Error::other("The requested MCP is missing or disabled"))?;
        Ok((catalog_key(server, config)?, count))
    }
}

pub(crate) fn catalog_key(server: &str, mut config: Value) -> io::Result<String> {
    if let Some(fields) = config.as_object_mut() {
        fields.remove("instructions");
    }
    if let Some(options) = config.get_mut("options").and_then(Value::as_object_mut) {
        options.remove("timeout");
        options.remove("maxTotalTimeout");
        if options.is_empty() {
            config.as_object_mut().unwrap().remove("options");
        }
    }
    let mut hash = Sha256::new();
    hash.update(b"catalog-v1\0");
    hash.update(server.as_bytes());
    hash.update([0]);
    hash.update(serde_json::to_vec(&config)?);
    Ok(format!("{:x}", hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timeouts_and_instructions_preserve_the_catalog() {
        let key = |config| catalog_key("echo", config).unwrap();
        let base = key(json!({"command":"echo"}));
        assert_eq!(
            base,
            key(json!({"command":"echo","options":{"timeout":1500,"maxTotalTimeout":5000}}))
        );
        assert_eq!(
            base,
            key(json!({"command":"echo","instructions":"Use echo once."}))
        );
        assert_ne!(base, key(json!({"command":"changed"})));
        assert_ne!(
            base,
            key(json!({"command":"echo","options":{"startOnDemand":true}}))
        );
    }
}
#[test]
fn backup_keeps_exact_bytes_and_rejects_bad_input() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".tmp")
        .join(Uuid::new_v4().to_string());
    let profile = Profile::open(root.join("data"), 31321).unwrap();
    let dir = root.join("copy");
    let source = profile.settings_path();
    let target = dir.join("mcp_settings.json");
    for bytes in [
        br#"{"mcpServers":{}}"#.as_slice(),
        br#"{"mcpServers": {"test": {"enabled":false}}}"#,
    ] {
        fs::write(&source, bytes).unwrap();
        backup_settings(&source, &dir).unwrap();
        assert_eq!(fs::read(&target).unwrap(), bytes);
    }
    assert!(backup_settings(&source, &profile.dir).is_err());
    let saved = fs::read(&target).unwrap();
    fs::write(&source, "{").unwrap();
    assert!(backup_settings(&source, &dir).is_err());
    assert_eq!(fs::read(&target).unwrap(), saved);
    fs::remove_dir_all(root).unwrap();
}
