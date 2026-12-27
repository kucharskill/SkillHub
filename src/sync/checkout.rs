use crate::profile::{read_json, write_json};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn run(mut cmd: Command, dir: &Path, args: &[&str]) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("COMPOSER_NO_INTERACTION", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "{} exited with {status}",
                    args[0]
                )))
            };
        }
        if start.elapsed() > Duration::from_secs(180) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Source update timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn bun(dir: &Path, composer: bool, args: &[&str]) -> io::Result<()> {
    #[cfg(windows)]
    let mut cmd = crate::hub::runtime::chub()?;
    #[cfg(windows)]
    cmd.arg(if composer { "bunx" } else { "bun" });
    #[cfg(not(windows))]
    let mut cmd = Command::new(if composer { "bunx" } else { "bun" });
    if composer {
        cmd.args(["--bun", "php-cli-runtime@latest", "--composer"]);
    }
    run(cmd, dir, args)
}

fn package(input: &str, composer: bool) -> io::Result<(&str, &str)> {
    let (name, version) = input
        .rsplit_once('@')
        .filter(|(n, _)| !n.is_empty())
        .unwrap_or((input, if composer { "*" } else { "latest" }));
    let parts: Vec<_> = name.trim_start_matches('@').split('/').collect();
    if parts.len()
        != if composer || name.starts_with('@') {
            2
        } else {
            1
        }
        || (composer && name.starts_with('@'))
        || name.starts_with("@@")
        || parts.iter().any(|s| {
            s.is_empty()
                || s.starts_with(['.', '-'])
                || s.ends_with('.')
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        })
        || version.is_empty()
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".^~*-_".contains(&b))
    {
        return Err(io::Error::other("Invalid package name or version"));
    }
    Ok((name, version))
}

fn composer(dir: &Path, spec: &str) -> io::Result<PathBuf> {
    let (name, version) = package(spec, true)?;
    let args = [
        "update",
        "--no-dev",
        "--no-scripts",
        "--no-plugins",
        "--no-interaction",
        "--no-progress",
        "--no-audit",
        "--no-autoloader",
    ];
    write_json(
        &dir.join("composer.json"),
        &json!({"require":{(name):version}}),
    )?;
    let mut resolve = args.to_vec();
    resolve.push("--no-install");
    bun(dir, true, &resolve)?;
    // Use Composer's resolver, then install only the selected distribution.
    let lock: Value = read_json(&dir.join("composer.lock"))?;
    let pkg = lock["packages"]
        .as_array()
        .and_then(|a| a.iter().find(|p| p["name"] == name))
        .ok_or_else(|| io::Error::other("Missing package in composer.lock"))?;
    let dist = &pkg["dist"];
    if dist["type"] != "zip"
        || !dist["url"]
            .as_str()
            .is_some_and(|s| s.starts_with("https://"))
    {
        return Err(io::Error::other("Expected an HTTPS Composer distribution"));
    }
    let work = dir.join("package");
    fs::create_dir_all(&work)?;
    write_json(
        &work.join("composer.json"),
        &json!({"require":{(name):pkg["version"]},
        "repositories":[{"type":"package","package":{"name":name,"version":pkg["version"],"dist":dist}},{"packagist.org":false}]}),
    )?;
    bun(&work, true, &args)?;
    Ok(work.join("vendor").join(name))
}

pub fn checkout(dir: &Path, source: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    if let Some(pkg) = source.strip_prefix("npm:") {
        let (name, version) = package(pkg, false)?;
        write_json(
            &dir.join("package.json"),
            &json!({"dependencies":{(name):version},"trustedDependencies":[]}),
        )?;
        bun(dir, false, &["update", "--ignore-scripts"])?;
        return Ok(dir.join("node_modules").join(name));
    }
    if let Some(pkg) = source.strip_prefix("composer:") {
        return composer(dir, pkg);
    }
    if !source.starts_with("https://") {
        return Err(io::Error::other("Unsupported skill source"));
    }
    let (url, reference) = source.split_once('#').unwrap_or((source, "HEAD"));
    if reference.is_empty() || reference.starts_with('-') || reference.contains([':', '*', ' ']) {
        return Err(io::Error::other("Invalid Git ref"));
    }
    let repo = dir.join("repo");
    fs::create_dir_all(&repo)?;
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.args([
            "-c",
            "core.hooksPath=",
            "-c",
            "core.symlinks=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
        ]);
        run(cmd, &repo, args)
    };
    git(&["init", "-q"])?;
    git(&[
        "fetch",
        "--depth=1",
        "--no-tags",
        "--no-recurse-submodules",
        "--",
        url,
        reference,
    ])?;
    git(&["checkout", "--detach", "--force", "FETCH_HEAD"])?;
    Ok(repo)
}
