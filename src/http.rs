mod handler;
mod sessions;
use crate::dashboard;

use crate::{
    hub::Hub,
    profile::{lock_file, read_json, write_json},
};
use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    middleware::{self, Next},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, TryLockError},
    io::{self, Write},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;

#[derive(Serialize, Deserialize)]
struct Owner {
    pid: u32,
    port: u16,
}

pub struct Listener {
    // Release the executable first so a relaunch waiting on the profile can proceed.
    _executable: File,
    _profile: File,
    socket: TcpListener,
    auth: String,
}

// Keep credentials separate from stderr diagnostics. A detached server may have no stdout.
fn print_token(token: &str) {
    #[cfg(windows)]
    if !crate::headless() {
        return;
    }
    let _ = writeln!(io::stdout().lock(), "{token}");
}

pub fn bind(hub: &Hub, preferred: u16) -> io::Result<Option<Listener>> {
    let dir = &hub.profile.dir;
    // Serialize the short bind/publish step so a concurrent start sees the new address.
    let startup = lock_file(dir, "profile.lock")?;
    startup.lock()?;
    let lock = lock_file(dir, "gateway.lock")?;
    let path = dir.join("runtime.json");
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let owner: Owner = read_json(&path)?;
            eprintln!(
                "Already running (PID {}) http://127.0.0.1:{}/mcp",
                owner.pid, owner.port
            );
            #[cfg(windows)]
            if !crate::headless() {
                crate::gui::show_owner(owner.pid);
            }
            print_token(&hub.profile.http_token(false)?);
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    // Keep the lock independent of the image that the updater replaces.
    let exe = std::env::current_exe()?;
    let install = exe
        .parent()
        .ok_or_else(|| io::Error::other("Missing installation directory"))?;
    let executable = lock_file(install, "mcphub-launcher.lock")?;
    match executable.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            eprintln!("Already running with another profile");
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let token = hub.profile.http_token(true)?;
    let preferred = if preferred == hub.profile.port {
        0
    } else {
        preferred
    };
    let socket = match std::net::TcpListener::bind(("127.0.0.1", preferred)) {
        Ok(l) => l,
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::AddrInUse | io::ErrorKind::PermissionDenied
            ) =>
        {
            std::net::TcpListener::bind(("127.0.0.1", 0))?
        }
        Err(e) => return Err(e),
    };
    socket.set_nonblocking(true)?;
    let socket = TcpListener::from_std(socket)?;
    let port = socket.local_addr()?.port();
    write_json(
        &path,
        &Owner {
            pid: std::process::id(),
            port,
        },
    )?;
    print_token(&token);
    Ok(Some(Listener {
        _executable: executable,
        _profile: lock,
        socket,
        auth: format!("Bearer {token}"),
    }))
}

impl Listener {
    pub async fn serve(self, hub: Hub) -> io::Result<()> {
        let usage = hub.usage.clone();
        let result = Self::run(self.socket, self.auth, hub).await;
        usage.flush();
        result
    }

    async fn run(socket: TcpListener, auth: String, hub: Hub) -> io::Result<()> {
        let port = socket.local_addr()?.port();
        // An open SSE subscription can stay idle between tool calls for hours.
        // Keep the session until the client sends DELETE or the listener exits.
        let mut sessions = LocalSessionManager::default();
        sessions.session_config.keep_alive = None;
        let mut config = StreamableHttpServerConfig::default().with_json_response(true);
        let store = Arc::new(sessions::Store::open(&hub.profile.dir, &auth)?);
        config.session_store = Some(store.clone());
        #[cfg(windows)]
        let monitor = hub.clone();
        let panel = hub.clone();
        let service = StreamableHttpService::new(
            move || Ok(handler::Handler::new(hub.clone(), store.clone())),
            Arc::new(sessions),
            config,
        );
        let app = Router::new()
            .route_service("/mcp", service)
            .layer(middleware::from_fn(move |req: Request, next: Next| {
                let valid = req
                    .headers()
                    .get(header::AUTHORIZATION)
                    .is_some_and(|h| h.as_bytes() == auth.as_bytes());
                async move {
                    let method = req.method().clone();
                    let path = if req.uri().path() == "/mcp" {
                        "/mcp"
                    } else {
                        "<other>"
                    };
                    let session = req.headers().get("mcp-session-id").cloned();
                    let response = if req.headers().contains_key(header::ORIGIN) {
                        Err(StatusCode::FORBIDDEN)
                    } else if !valid {
                        Err(StatusCode::UNAUTHORIZED)
                    } else {
                        Ok(next.run(req).await)
                    };
                    let status = response.as_ref().map_or_else(|s| *s, |r| r.status());
                    let assigned = response
                        .as_ref()
                        .ok()
                        .and_then(|r| r.headers().get("mcp-session-id"));
                    if dashboard::active() {
                        if !status.is_success() {
                            dashboard::event(&format!("HTTP {}", status.as_u16()), true)
                        } else if method == axum::http::Method::DELETE {
                            dashboard::event("disconnect", false)
                        } else if method == axum::http::Method::GET {
                            dashboard::event("GET /mcp (SSE)", false)
                        }
                    } else if !status.is_success()
                        || method != axum::http::Method::POST
                        || assigned.is_some()
                    {
                        let tag = session
                            .as_ref()
                            .or(assigned)
                            .map(|id| {
                                let digest = Sha256::digest(id.as_bytes());
                                format!(
                                    "{:02x}{:02x}{:02x}{:02x}",
                                    digest[0], digest[1], digest[2], digest[3]
                                )
                            })
                            .unwrap_or_else(|| "-".into());
                        let verb = match method.as_str() {
                            "GET" | "POST" | "DELETE" | "HEAD" | "OPTIONS" => method.as_str(),
                            _ => "<other>",
                        };
                        eprintln!(
                            "{} HTTP {} {verb} {path} session={tag}",
                            now(),
                            status.as_u16()
                        );
                    }
                    response
                }
            }));
        let exit = dashboard::start(port, panel);
        if !dashboard::active() {
            eprintln!("{} START http://127.0.0.1:{port}/mcp", now());
        }
        #[cfg(windows)]
        tokio::spawn(async move {
            loop {
                let hub = monitor.clone();
                let _ = tokio::task::spawn_blocking(move || dashboard::sample(&hub)).await;
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        let server = axum::serve(socket, app).into_future();
        tokio::pin!(server);
        if let Some(exit) = exit {
            tokio::select! {result=&mut server=>return result,Ok(())=exit=>return Ok(())}
        }
        server.await
    }
}

fn now() -> jiff::fmt::strtime::Display<'static> {
    jiff::Timestamp::now().strftime("%H:%M:%SZ")
}
