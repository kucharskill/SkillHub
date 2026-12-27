#![cfg_attr(windows, windows_subsystem = "windows")]
mod dashboard;
mod diagnostics;
#[cfg(windows)]
mod gui;
mod http;
mod hub;
#[cfg(windows)]
mod install_cleanup;
mod profile;
mod registry;
mod server;
mod settings;
mod store;
#[cfg(windows)]
mod update;
mod usage;
use hub::Hub;
use profile::Profile;
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
};
use store::Store;

#[cfg(windows)]
fn headless() -> bool {
    env::args_os().any(|a| a == "--headless")
}

#[derive(Default)]
struct Options {
    profile_dir: Option<PathBuf>,
    http_port: Option<u16>,
    relaunch: bool,
}

fn options() -> Result<Option<Options>, Box<dyn std::error::Error>> {
    let mut o = Options::default();
    let mut args = env::args_os().skip(1);
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--headless") => {}
            Some("--relaunch") => o.relaunch = true,
            Some("--profile-dir") => {
                o.profile_dir = Some(args.next().ok_or("Missing profile path")?.into())
            }
            Some("--http-port" | "--port") => {
                o.http_port = Some(
                    args.next()
                        .and_then(|a| a.to_str()?.parse().ok())
                        .filter(|p| *p > 0)
                        .ok_or("Expected a port between 1 and 65535")?,
                )
            }
            Some("--schema") => {
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    serde_json::to_string_pretty(&schemars::schema_for!(registry::Registry))?
                )?;
                return Ok(None);
            }
            Some("--help" | "-h") => {
                writeln!(
                    io::stdout().lock(),
                    "Usage: skill-hub [--headless] [--profile-dir PATH] [--http-port PORT] [--schema]\nStreamable HTTP on http://127.0.0.1:{}/mcp by default. Headless mode prints the bearer token.",
                    settings::HTTP_PORT
                )?;
                return Ok(None);
            }
            _ => return Err("Unknown argument. Use --help.".into()),
        }
    }
    Ok(Some(o))
}
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(o) = options()? else { return Ok(()) };
    let dir = o.profile_dir.unwrap_or(profile::default_dir()?);
    std::fs::create_dir_all(&dir)?;
    let dir = dir.canonicalize()?;
    if dir.join("mcp_settings.json").exists() {
        return Err("Refusing to use an MCP Hub profile".into());
    }
    let store = Store {
        data: dir.clone(),
        base: env::current_exe()?
            .parent()
            .ok_or("Missing installation directory")?
            .to_owned(),
    };
    store.init()?;
    let (_, cfg) = store.load()?;
    let port = o.http_port.or(cfg.http_port).unwrap_or(settings::HTTP_PORT);
    if port == 0 {
        return Err("Invalid httpPort".into());
    }
    let usage = Arc::new(usage::Usage::open(&dir));
    let hub = Hub {
        profile: Arc::new(Profile { dir, store }),
        usage,
    };
    #[cfg(windows)]
    if o.relaunch {
        gui::wait_for_exit(&hub.profile.dir)?;
    }
    let Some(listener) = http::bind(&hub, port)? else {
        return Ok(());
    };
    diagnostics::start(&hub.profile.dir);
    if let Some(path) = cfg.backup_dir.filter(|p| !p.trim().is_empty())
        && let Err(e) = hub.profile.backup(&path)
    {
        diagnostics::record(serde_json::json!({"event":"profile.backup_failed"}));
        eprintln!("Cannot back up skillhub.yaml: {e}");
    }
    #[cfg(windows)]
    let _update = cfg
        .update_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|_| update::start());
    hub.usage.start();
    #[cfg(windows)]
    if cfg
        .skills
        .iter()
        .any(|s| s.source.starts_with("npm:") || s.source.starts_with("composer:"))
    {
        tokio::spawn(async {
            if let Err(e) = hub::runtime::chub().await {
                diagnostics::record(serde_json::json!({"event":"runtime.unavailable"}));
                eprintln!("Cannot prepare CLI Hub: {e}");
            }
        });
    }
    listener.serve(hub).await?;
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let result = run().await;
    diagnostics::record(serde_json::json!({"event":"shutdown","error":result.is_err()}));
    if let Err(error) = result {
        eprintln!("skill-hub: {error}");
        #[cfg(windows)]
        if env::args_os().len() == 1 {
            gui::error(&error.to_string());
        }
        std::process::exit(1);
    }
}
