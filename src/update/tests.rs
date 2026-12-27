use super::*;
use crate::settings::CONFIG;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn deadline() -> Instant {
    Instant::now() + UPDATE_BUDGET
}
fn directory() -> PathBuf {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(".tmp/native-update-tests")
        .join(format!("{}-{id}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("mcphub-launcher.exe"), b"old-image").unwrap();

    directory
}
fn save(directory: &Path, value: &Value) -> io::Result<()> {
    fs::write(directory.join(CONFIG), serde_json::to_vec(value)?)
}
fn state(dir: &Path) -> Value {
    crate::profile::read_json(&dir.join(CONFIG)).unwrap()
}
fn release(tag: &str) -> Value {
    json!({"tag_name":tag,"id":123,"assets":[{"name":"mcphub-launcher.exe", "digest":format!("sha256:{:x}",Sha256::digest(b"new-image")),
        "browser_download_url":"https://github.com/kucharskill/MCPHubLauncher/releases/download/v0.1.6-build.1/mcphub-launcher.exe"}]})
}
fn no_staging(directory: &Path) {
    assert!(!fs::read_dir(directory).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("mcphub-launcher.new-")
    }));
}

#[test]
fn fresh_installation_creates_config_and_checks_every_start() {
    let directory = directory();
    for _ in 0..2 {
        let mut calls = 0;
        let result = attempt(
            &directory,
            &Mutex::new(false),
            deadline(),
            |url, _, _, _| {
                assert_eq!(url, API);
                calls += 1;
                Err(io::Error::other("offline"))
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);
        assert_eq!(
            state(&directory),
            json!({"profileBackupDir":"","updatePath":API,"hubPort":31321,"httpPort":31322})
        );
    }
}
#[test]
fn different_digest_downloads_and_replaces_the_image() {
    let directory = directory();
    let mut requests = 0;
    attempt(
        &directory,
        &Mutex::new(false),
        deadline(),
        |url, output, _, _| {
            requests += 1;
            if url == API {
                output.write_all(&serde_json::to_vec(&release("v0.1.6-build.1")).unwrap())
            } else {
                output.write_all(b"new-image")
            }
        },
    )
    .unwrap();
    assert_eq!(requests, 2);
    assert_eq!(
        fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
        b"new-image"
    );
    let backups: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("mcphub-launcher.old-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path()).unwrap(), b"old-image");
    assert_eq!(
        state(&directory),
        json!({"profileBackupDir":"","updatePath":API,"hubPort":31321,"httpPort":31322})
    );
    no_staging(&directory);
}

#[test]
fn matching_digest_skips_download_regardless_of_version() {
    for tag in ["v0.1.5-build.7", "v0.1.4", "v99.0.0"] {
        let directory = directory();
        let mut requests = 0;
        attempt(
            &directory,
            &Mutex::new(false),
            deadline(),
            |url, output, _, _| {
                assert_eq!(url, API);
                requests += 1;
                let mut response = release(tag);
                response["assets"][0]["digest"] =
                    json!(digest(&directory.join("mcphub-launcher.exe")).unwrap());
                output.write_all(&serde_json::to_vec(&response).unwrap())
            },
        )
        .unwrap();
        assert_eq!(requests, 1);
        assert_eq!(
            fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
            b"old-image"
        );
    }
}

#[test]
fn busy_installer_lock_fails_immediately_without_network() {
    let directory = directory();
    let _lock = install_cleanup::lock(&directory).unwrap();
    let began = Instant::now();
    assert!(
        attempt(
            &directory,
            &Mutex::new(false),
            deadline(),
            |_, _, _, _| panic!("network while locked")
        )
        .is_err()
    );
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
fn concurrent_starts_make_one_attempt_while_locked() {
    let directory = directory();
    let requests = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..10)
        .map(|_| {
            let directory = directory.clone();
            let requests = requests.clone();
            thread::spawn(move || {
                let _ = attempt(
                    &directory,
                    &Mutex::new(false),
                    deadline(),
                    |_, output, _, _| {
                        requests.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(50));
                        let mut response = release("v0.1.5-build.7");
                        response["assets"][0]["digest"] =
                            json!(digest(&directory.join("mcphub-launcher.exe")).unwrap());
                        output.write_all(&serde_json::to_vec(&response).unwrap())
                    },
                );
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[test]
fn partial_download_failure_keeps_the_old_image() {
    let directory = directory();
    assert!(
        attempt(
            &directory,
            &Mutex::new(false),
            deadline(),
            |url, output, _, _| {
                if url == API {
                    output.write_all(&serde_json::to_vec(&release("v0.1.6-build.1")).unwrap())
                } else {
                    output.write_all(b"partial")?;
                    Err(io::Error::other("connection lost"))
                }
            }
        )
        .is_err()
    );
    assert_eq!(
        fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
        b"old-image"
    );
    no_staging(&directory);
}

#[test]
fn normal_exit_cancels_before_swap_and_locked_target_is_left_untouched() {
    use std::os::windows::fs::OpenOptionsExt;
    for cancel in [true, false] {
        let directory = directory();
        let held = if cancel {
            None
        } else {
            Some(
                fs::OpenOptions::new()
                    .read(true)
                    .share_mode(1)
                    .open(directory.join("mcphub-launcher.exe"))
                    .unwrap(),
            )
        };
        let result = attempt(
            &directory,
            &Mutex::new(cancel),
            deadline(),
            |url, output, _, _| {
                if url == API {
                    output.write_all(&serde_json::to_vec(&release("v0.1.6-build.1")).unwrap())
                } else {
                    output.write_all(b"new-image")
                }
            },
        );
        assert_eq!(result.is_ok(), cancel);
        drop(held);
        assert_eq!(
            fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
            b"old-image"
        );
        no_staging(&directory);
    }
}

#[test]
fn invalid_release_response_preserves_the_image() {
    for response in [b"invalid JSON".to_vec(),serde_json::to_vec(&json!({"tag_name":"v0.1.6","assets":[]})).unwrap(),
        serde_json::to_vec(&json!({"tag_name":"v0.1.6","assets":[{"name":"mcphub-launcher.exe","browser_download_url":"https://example.com/program.exe"}]})).unwrap()] {
        let directory=directory();
        assert!(attempt(&directory, &Mutex::new(false),deadline(), |url,output,_, _|{assert_eq!(url,API);output.write_all(&response)}).is_err());
        assert_eq!(fs::read(directory.join("mcphub-launcher.exe")).unwrap(),b"old-image");no_staging(&directory);
    }
}

#[test]
fn metadata_and_asset_share_a_deadline_and_late_files_are_discarded() {
    let dir = directory();
    let until = Instant::now() + Duration::from_millis(500);
    let mut calls = 0;
    let result = attempt(&dir, &Mutex::new(false), until, |url, out, _, end| {
        assert_eq!(end, until);
        calls += 1;
        if url == API {
            return out.write_all(&serde_json::to_vec(&release("v1")).unwrap());
        }
        thread::sleep(end.saturating_duration_since(Instant::now()) + Duration::from_millis(10));
        out.write_all(b"new-image")
    });
    assert_eq!(calls, 2);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(
        fs::read(dir.join("mcphub-launcher.exe")).unwrap(),
        b"old-image"
    );
    no_staging(&dir);
}

#[test]
fn slow_response_cannot_renew_the_download_budget() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buf = [0; 1024];
        socket.read_exact(&mut buf[..1]).unwrap();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: 40\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        for _ in 0..40 {
            if socket.write_all(b"x").is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });
    let mut bytes = Vec::new();
    let start = Instant::now();
    let result = http::get(
        &format!("http://{address}/slow"),
        &mut bytes,
        100,
        start + Duration::from_secs(1),
    );
    let elapsed = start.elapsed();
    server.join().unwrap();
    assert!(result.is_err());
    assert!(!bytes.is_empty() && bytes.len() < 40);
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(3),
        "{elapsed:?}"
    );
}

#[test]
fn native_http_streams_content_and_rejects_http_errors_and_oversized_responses() {
    for (status, limit, success) in [
        ("200 OK", 100, true),
        ("404 Not Found", 100, false),
        ("200 OK", 2, false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                connection.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            assert!(String::from_utf8_lossy(&request).starts_with("GET /asset?test=1 HTTP/"));
            write!(
                connection,
                "HTTP/1.1 {status}\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello"
            )
            .unwrap();
        });
        let mut bytes = Vec::new();
        let result = http::get(
            &format!("http://{address}/asset?test=1"),
            &mut bytes,
            limit,
            deadline(),
        );
        server.join().unwrap();
        assert_eq!(result.is_ok(), success);
        if success {
            assert_eq!(bytes, b"hello");
        }
    }
}

#[test]
fn dropping_the_startup_guard_waits_only_for_the_swap_section() {
    let directory = directory();
    let flag = Arc::new(Mutex::new(false));
    let guard = Guard(flag.clone());
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    let worker_dir = directory.clone();
    let worker = thread::spawn(move || {
        attempt(&worker_dir, &flag, deadline(), |url, output, _, _| {
            if url == API {
                output.write_all(&serde_json::to_vec(&release("v0.1.6-build.1")).unwrap())
            } else {
                entered_tx.send(()).unwrap();
                resume_rx.recv().unwrap();
                output.write_all(b"new-image")
            }
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let began = Instant::now();
    drop(guard);
    assert!(began.elapsed() < Duration::from_secs(1));
    resume_tx.send(()).unwrap();
    worker.join().unwrap().unwrap();
    assert_eq!(
        fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
        b"old-image"
    );
    no_staging(&directory);
}

#[test]
#[ignore = "downloads the latest public GitHub executable through reqwest"]
fn live_github_update() {
    let directory = directory();
    attempt(&directory, &Mutex::new(false), deadline(), http::get).unwrap();
    assert_eq!(
        state(&directory),
        json!({"profileBackupDir":"","updatePath":API,"hubPort":31321,"httpPort":31322})
    );
    let file = fs::read(directory.join("mcphub-launcher.exe")).unwrap();
    assert!(file.len() > 100_000);
    assert!(file.starts_with(b"MZ"));
    no_staging(&directory);
}

#[test]
fn local_update_uses_digest_without_network_and_preserves_settings() {
    let directory = directory();
    let source = directory.join("local-build.exe");
    fs::write(&source, b"local-image").unwrap();
    let mut record = json!({"other":42});
    record["updatePath"] = json!(source);
    save(&directory, &record).unwrap();
    attempt(&directory, &Mutex::new(false), deadline(), |_, _, _, _| {
        panic!("local mode must not use network")
    })
    .unwrap();
    assert_eq!(
        fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
        b"local-image"
    );
    assert_eq!(state(&directory)["updatePath"], record["updatePath"]);
    assert_eq!(state(&directory)["other"], 42);
    let before = directory
        .join("mcphub-launcher.exe")
        .metadata()
        .unwrap()
        .modified()
        .unwrap();
    attempt(&directory, &Mutex::new(false), deadline(), |_, _, _, _| {
        panic!("no network")
    })
    .unwrap();
    assert_eq!(
        directory
            .join("mcphub-launcher.exe")
            .metadata()
            .unwrap()
            .modified()
            .unwrap(),
        before
    );
    assert!(!fs::read_dir(&directory).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("mcphub-launcher.old-")
    }));
}

#[test]
fn missing_local_uses_github_until_the_relative_build_returns() {
    let dir = directory();
    let record =
        json!({"profileBackupDir":"","updatePath":"local.exe","httpPort":32111,"hubPort":32112});
    save(&dir, &record).unwrap();
    attempt(&dir, &Mutex::new(false), deadline(), |url, out, _, _| {
        if url == API {
            out.write_all(&serde_json::to_vec(&release("v1")).unwrap())
        } else {
            out.write_all(b"new-image")
        }
    })
    .unwrap();
    let installed = dir.join("mcphub-launcher.exe");
    assert_eq!(fs::read(&installed).unwrap(), b"new-image");
    fs::write(dir.join("local.exe"), b"local-image").unwrap();
    attempt(&dir, &Mutex::new(false), deadline(), |_, _, _, _| {
        panic!("network")
    })
    .unwrap();
    assert_eq!(fs::read(installed).unwrap(), b"local-image");
    assert_eq!(state(&dir), record);
}
#[test]
fn mismatched_asset_digest_preserves_installed_image() {
    let directory = directory();
    assert!(
        attempt(
            &directory,
            &Mutex::new(false),
            deadline(),
            |url, output, _, _| {
                if url == API {
                    output.write_all(&serde_json::to_vec(&release("v0.1.5")).unwrap())
                } else {
                    output.write_all(b"unexpected-image")
                }
            }
        )
        .is_err()
    );
    assert_eq!(
        fs::read(directory.join("mcphub-launcher.exe")).unwrap(),
        b"old-image"
    );
    no_staging(&directory);
}
#[test]
fn cli_hub_requires_matching_digest_and_reuses_the_local_copy() {
    let dir = directory();
    let bin = dir.join("bin");
    for valid in [false, true] {
        let response = install_chub_with(&bin, |url, out, _, _| {
            if url == "https://api.github.com/repos/kucharskill/CLIHub/releases/latest" {
                let meta = json!({"assets":[{"name":"chub.exe","digest":format!("sha256:{:x}", Sha256::digest(b"binary")), "browser_download_url":"https://github.com/kucharskill/CLIHub/releases/download/v1/chub.exe"}]});
                return out.write_all(meta.to_string().as_bytes());
            }
            assert_eq!(
                url,
                "https://github.com/kucharskill/CLIHub/releases/download/v1/chub.exe"
            );
            out.write_all(if valid { b"binary" } else { b"partial" })
        });
        assert_eq!(response.is_ok(), valid);
        assert_eq!(bin.join("chub.exe").exists(), valid);
        assert!(
            !fs::read_dir(&bin).unwrap().any(|e| e
                .unwrap()
                .path()
                .extension()
                .is_some_and(|s| s == "tmp"))
        );
    }
    install_chub_with(&bin, |_, _, _, _| panic!("unexpected download")).unwrap();
    let path = dir.as_os_str();
    let local = crate::hub::runtime::resolve(path, &bin).unwrap();
    assert_eq!(local.get_program(), bin.join("chub.exe"));
    assert_eq!(
        std::env::split_paths(local.get_envs().next().unwrap().1.unwrap())
            .next()
            .unwrap(),
        bin
    );
    fs::write(dir.join("chub.exe"), b"system").unwrap();
    let system = crate::hub::runtime::resolve(path, &bin).unwrap();
    assert_eq!(system.get_program(), dir.join("chub.exe"));
    assert_eq!(system.get_envs().count(), 0);
    fs::remove_dir_all(dir).unwrap();
}
