#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
mod gui;
#[cfg(windows)]
fn headless() -> bool {
    std::env::args_os().any(|a| a == "--headless")
}
mod catalog;
mod dashboard;
mod diagnostics;
mod http;
mod hub;
#[cfg(windows)]
mod install_cleanup;
mod profile;
mod settings;
mod startup;
mod tools;
#[cfg(windows)]
mod update;
mod usage;

use hub::Hub;
use profile::Profile;
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

#[derive(Default)]
struct Options {
    profile_dir: Option<PathBuf>,
    port: Option<u16>,
    launch_hub: bool,
    restart_hub: bool,
    http_port: Option<u16>,
}

fn options() -> Result<Option<Options>, Box<dyn std::error::Error>> {
    let mut options = Options::default();
    let mut args = env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                writeln!(
                    io::stdout().lock(),
                    "Usage: mcphub-launcher [--profile-dir PATH] [--port PORT] [--http-port PORT] [--headless] [--restart-hub]\n--restart-hub interrupts all MCP operations and clears tool catalogs."
                )?;
                return Ok(None);
            }
            Some("--profile-dir") => {
                options.profile_dir =
                    Some(args.next().ok_or("--profile-dir requires a path")?.into())
            }
            // Existing scheduled commands may still pass the old flag.
            Some("--http-only" | "--headless" | "--relaunch") => {}
            Some("--port" | "--http-port") => {
                let port = args
                    .next()
                    .and_then(|value| value.to_str()?.parse::<u16>().ok())
                    .filter(|port| *port != 0)
                    .ok_or("Port must be a number between 1 and 65535")?;
                if arg == "--port" {
                    options.port = Some(port);
                } else {
                    options.http_port = Some(port);
                }
            }
            Some("--restart-hub") => options.restart_hub = true,
            Some("--launch-hub") => options.launch_hub = true,
            _ => return Err("Unknown argument. See --help.".into()),
        }
    }
    if options.restart_hub && (options.launch_hub || options.http_port.is_some()) {
        return Err("--restart-hub cannot be combined with server modes".into());
    }
    Ok(Some(options))
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Some(options) = options()? else {
        return Ok(());
    };
    let dir = match options.profile_dir {
        Some(dir) => dir,
        None => profile::default_dir()?,
    };
    let config = env::current_exe()?.with_file_name(settings::CONFIG);
    let settings = profile::read_json(&config).unwrap_or_default();
    let (hub_port, http_port) = settings::ports(&settings);
    let mut profile = Profile::open(dir, options.port.unwrap_or(hub_port))?;
    profile.backup_dir = settings["profileBackupDir"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(|path| config.with_file_name(path));
    let hub = Hub::new(profile)?;
    #[cfg(windows)]
    {
        // A detached runtime must not keep the caller's redirected pipes open.
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        for handle in [
            io::stdin().as_raw_handle(),
            io::stdout().as_raw_handle(),
            io::stderr().as_raw_handle(),
        ] {
            if !handle.is_null() && handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                unsafe {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
    }
    if options.restart_hub {
        writeln!(
            io::stdout().lock(),
            "{}",
            hub.restart().await.map_err(io::Error::other)?
        )?;
        return Ok(());
    }
    if options.launch_hub {
        hub.launch().await.map_err(io::Error::other)?;
        return Ok(());
    }
    #[cfg(windows)]
    if env::args_os().any(|a| a == "--relaunch") {
        gui::wait_for_exit(&hub.profile.dir)?;
    }
    let Some(listener) = http::bind(&hub, options.http_port.unwrap_or(http_port))? else {
        return Ok(());
    };
    #[cfg(windows)]
    let _update = update::start();
    diagnostics::start(&hub.profile.dir);
    hub.usage.start();
    hub.profile.backup().await;
    if let Err(error) = hub.jobs.all(&hub.profile).await {
        diagnostics::record(serde_json::json!({"event":"startup.failed","error":error}));
        eprintln!("{error}");
    }
    let background = hub.clone();
    tokio::spawn(async move {
        if let Err(error) = background.ready().await {
            if dashboard::active() {
                dashboard::event("hub/start", true)
            } else {
                eprintln!("MCPHub startup: {error}");
            }
            return;
        }
        // A shared MCPHub may already be running when the launcher starts.
        #[cfg(windows)]
        if let Err(error) = hub::runtime::command().await {
            eprintln!("Cannot prepare CLI Hub: {error}");
        }
    });
    listener.serve(hub).await?;
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let result = run().await;
    diagnostics::record(serde_json::json!({"event":"shutdown","error":result.is_err()}));
    if let Err(error) = result {
        eprintln!("mcphub-launcher: {error}");
        #[cfg(windows)]
        if env::args_os().len() == 1 {
            gui::error(&error.to_string());
        }
        std::process::exit(1);
    }
}
