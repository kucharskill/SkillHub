//! Optional local processes for network integrations. Only the HTTP gateway owns jobs.
use crate::profile::Profile;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::Mutex;
#[cfg(windows)]
mod job;

pub fn schema() -> Value {
    json!({"type":"object","properties":{
        "owner":{"type":"string","description":"MCPHub account owning the integration. Loopback URLs require a trusted admin owner."},
        "instructions":{"type":"string","description":"Optional agent guidance returned by get_tools for this integration."},
        "startup":{"type":"object","description":"Optional local command for streamable-http or sse. Runs on launcher start and explicit reload. npx, node, bun and bunx use chub.",
            "required":["command"],"additionalProperties":false,"properties":{
                "command":{"type":"string","minLength":1},
                "args":{"type":"array","items":{"type":"string"}},
                "env":{"type":"object","additionalProperties":{"type":"string"}},
                "managed":{"type":"boolean","default":true,"description":"Manage the process tree until launcher exit. False runs a one-shot command without owning its processes."}
            }}
    }})
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Spec {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default = "managed")]
    managed: bool,
}
fn managed() -> bool {
    true
}

fn spec(config: &Value) -> Result<Option<Spec>, String> {
    let Some(value) = config.get("startup") else {
        return Ok(None);
    };
    if !matches!(config["type"].as_str(), Some("streamable-http" | "sse"))
        || !config["url"].is_string()
    {
        return Err("startup requires a streamable-http or sse integration with a URL".into());
    }
    let spec: Spec =
        serde_json::from_value(value.clone()).map_err(|_| "Invalid startup configuration")?;
    if spec.command.trim().is_empty()
        || spec.command.contains('\0')
        || spec.args.iter().any(|a| a.contains('\0'))
        || spec
            .env
            .iter()
            .any(|(k, v)| k.is_empty() || k.contains(['=', '\0']) || v.contains('\0'))
    {
        return Err("Invalid startup command, args or env".into());
    }
    Ok(Some(spec))
}

pub fn validate(config: &Value) -> Result<(), String> {
    spec(config).map(|_| ())
}

enum Process {
    Unmanaged,
    #[cfg(windows)]
    Managed(job::Job),
}

#[cfg(windows)]
fn runtime(command: &str) -> Option<&'static str> {
    ["bun", "bunx", "node", "npx", "chub"]
        .into_iter()
        .find(|name| {
            command.eq_ignore_ascii_case(name)
                || command.eq_ignore_ascii_case(&format!("{name}.exe"))
                || command.eq_ignore_ascii_case(&format!("{name}.cmd"))
        })
}

#[cfg(windows)]
async fn launch(spec: &Spec) -> Result<Process, String> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let mut cmd = if let Some(name) = runtime(&spec.command) {
        let mut cmd = crate::hub::runtime::chub()
            .await
            .map_err(|_| "Could not prepare chub for startup")?;
        if name != "chub" {
            cmd.arg(name);
        }
        cmd
    } else {
        Command::new(&spec.command)
    };
    cmd.args(&spec.args)
        .envs(&spec.env)
        .env_remove("MCPHUB_CREDENTIAL_ENCRYPTION_KEY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let result = if spec.managed {
        job::Job::spawn(&mut cmd).map(Process::Managed)
    } else {
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .map(|_| Process::Unmanaged)
    };
    result.map_err(|e| format!("Cannot run startup command: {e}"))
}

#[cfg(not(windows))]
async fn launch(_: &Spec) -> Result<Process, String> {
    Err("startup requires Windows".into())
}

#[derive(Default)]
pub struct Manager(Mutex<BTreeMap<String, (Spec, Process)>>);

impl Manager {
    pub async fn contains(&self, name: &str) -> bool {
        self.0.lock().await.contains_key(name)
    }
    pub async fn recover(&self, name: &str) -> Result<bool, String> {
        let mut entries = self.0.lock().await;
        #[cfg(windows)]
        if let Some((spec, process)) = entries.get_mut(name)
            && let Process::Managed(job) = process
            && !job.alive().map_err(|e| e.to_string())?
        {
            *process = launch(spec).await?;
            return Ok(true);
        }
        Ok(false)
    }

    pub async fn all(&self, profile: &Profile) -> Result<(), String> {
        let servers = profile.servers().map_err(|e| e.to_string())?;
        let mut failed = Vec::new();
        for (name, config) in servers {
            if config.get("startup").is_some()
                && let Err(error) = self.apply(&name, &config, true).await
            {
                failed.push(format!("{name}: {error}"));
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join(", "))
        }
    }

    pub async fn apply(&self, name: &str, config: &Value, restart: bool) -> Result<bool, String> {
        let mut entries = self.0.lock().await;
        let next = spec(config)?;
        if let Some((old, process)) = entries.get(name) {
            if !restart && Some(old) == next.as_ref() {
                match process {
                    Process::Unmanaged => return Ok(false),
                    #[cfg(windows)]
                    Process::Managed(job) if job.alive().map_err(|e| e.to_string())? => {
                        return Ok(false);
                    }
                    _ => {}
                }
            }
            #[cfg(windows)]
            if let Process::Managed(job) = process {
                job.stop().await.map_err(|e| e.to_string())?;
            }
            entries.remove(name);
        }
        if let Some(spec) = next {
            let process = launch(&spec).await?;
            entries.insert(name.into(), (spec, process));
            return Ok(true);
        }
        Ok(false)
    }
}
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn configuration_and_runtime_selection() {
        let mut config = json!({"type":"streamable-http","url":"http://localhost/mcp","startup":{"command":"node"}});
        assert!(spec(&config).unwrap().unwrap().managed);
        for name in ["node", "npx", "bun", "bunx", "chub"] {
            assert_eq!(runtime(name), Some(name));
        }
        assert_eq!(runtime("NPX.cmd"), Some("npx"));
        assert_eq!(runtime("sc.exe"), None);
        assert_eq!(runtime("C:/custom/node.exe"), None);
        config["type"] = json!("stdio");
        assert!(validate(&config).is_err());
        config["type"] = json!("sse");
        config["startup"]["managed"] = json!(false);
        assert!(!spec(&config).unwrap().unwrap().managed);
        config["startup"]["env"] = json!({"bad=name":"value"});
        assert!(validate(&config).is_err());
    }
}
