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

// Keep a single checkout per Git source, including hidden aliases and fallbacks.
fn patterns(skills: &[&super::Skill]) -> io::Result<Vec<String>> {
    let mut paths = std::collections::BTreeSet::new();
    for skill in skills {
        for entry in std::iter::once(skill.entry.as_deref().unwrap_or("SKILL.md"))
            .chain(skill.fallback.as_deref())
        {
            if let Some((parent, _)) = entry.rsplit_once('/') {
                if parent.contains(['\n', '\r', '*', '?', '[', ']'])
                    || parent.split('/').any(|p| p.eq_ignore_ascii_case(".git"))
                {
                    return Err(io::Error::other("Invalid Git entry directory"));
                }
                paths.insert(format!("/{parent}/"));
            } else if skill.sparse.is_empty() {
                // A skill rooted at the repository owns the package.
                return Ok(Vec::new());
            } else {
                paths.insert(format!("/{entry}"));
            }
        }
        paths.extend(skill.sparse.iter().map(|p| format!("/{p}/")));
    }
    paths.insert("/LICENSE".into());
    paths.insert("/LICENSE.txt".into());
    paths.insert("/LICENSE.md".into());
    Ok(paths.into_iter().collect())
}

pub fn checkout(dir: &Path, source: &str, skills: &[&super::Skill]) -> io::Result<PathBuf> {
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
    let paths = patterns(skills)?;
    let repo = dir.join(if paths.is_empty() { "repo" } else { "scoped" });
    fs::create_dir_all(&repo)?;
    let command = || {
        let mut cmd = Command::new("git");
        cmd.args([
            "-c",
            "core.hooksPath=",
            "-c",
            "core.symlinks=false",
            "-c",
            "core.longpaths=true",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
        ]);
        cmd
    };
    let git = |args: &[&str]| run(command(), &repo, args);
    git(&["init", "-q"])?;
    // LFS resolves its endpoint from origin during detached checkouts.
    git(&[
        "config",
        "--local",
        "--replace-all",
        "remote.origin.url",
        url,
    ])?;
    let mut fetch = vec!["fetch", "--depth=1", "--no-tags", "--no-recurse-submodules"];
    if !paths.is_empty() {
        // Git otherwise silently falls back to fetching every blob on older servers.
        let trace = tempfile::NamedTempFile::new_in(dir)?;
        let mut probe = command();
        probe.env("GIT_TRACE_PACKET", trace.path());
        run(
            probe,
            &repo,
            &[
                "-c",
                "protocol.version=2",
                "ls-remote",
                "--",
                "origin",
                "HEAD",
            ],
        )?;
        let packet = fs::read(trace.path())?;
        if !String::from_utf8_lossy(&packet).lines().any(|line| {
            line.split_once("< fetch=")
                .is_some_and(|(_, caps)| caps.split_whitespace().any(|cap| cap == "filter"))
        }) {
            return Err(io::Error::other(
                "Server did not advertise Git v2 filtering; refusing a full download",
            ));
        }
        git(&["config", "--local", "remote.origin.promisor", "true"])?;
        git(&[
            "config",
            "--local",
            "remote.origin.partialclonefilter",
            "blob:none",
        ])?;
        fetch.push("--filter=blob:none");
        let mut set = vec![
            "sparse-checkout",
            "set",
            "--no-cone",
            "--no-sparse-index",
            "--",
        ];
        set.extend(paths.iter().map(String::as_str));
        git(&set)?;
    }
    fetch.extend(["--", "origin", reference]);
    git(&fetch)?;
    git(&["checkout", "--detach", "--force", "FETCH_HEAD"])?;
    Ok(repo)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combine_only_requested_git_directories() {
        let reg=crate::registry::Registry::parse(&json!({"skills":[
            {"id":"a","source":"https://example.org/repo","entry":"skills/a/SKILL.md","category":"demo","sparse":["shared"]},
            {"id":"b","source":"https://example.org/repo","entry":"skills/b/main.md","fallback":"old/b.md","category":"demo","hidden":true}
        ]})).unwrap();
        assert_eq!(
            patterns(&reg.skills.iter().collect::<Vec<_>>()).unwrap(),
            [
                "/LICENSE",
                "/LICENSE.md",
                "/LICENSE.txt",
                "/old/",
                "/shared/",
                "/skills/a/",
                "/skills/b/"
            ]
        );
        let root = serde_json::from_value(
            json!({"id":"root","category":"demo","source":"https://example.org/repo"}),
        )
        .unwrap();
        assert!(patterns(&[&root]).unwrap().is_empty());
        for path in ["../other", "/", "*", "a/.git", "a\\b", "a\n/*"] {
            assert!(crate::registry::Registry::parse(&json!({"skills":[{"id":"a","category":"demo","source":"https://example.org/repo","sparse":[path]}]})).is_err());
        }
    }
}
