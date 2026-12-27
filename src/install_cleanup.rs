pub const LOCK_FILE: &str = ".skill-hub-install.lock";

pub fn clean(directory: &std::path::Path) {
    use std::fs;
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if retired_name(name) || staging_name(name) {
            // Mapped/locked images remain until a later startup. Never terminate their processes.
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub fn lock(directory: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    let path = directory.join(LOCK_FILE);
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
}

fn staging_name(name: &str) -> bool {
    name.strip_prefix("skill-hub.new-")
        .and_then(|name| name.strip_suffix(".exe"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn retired_name(name: &str) -> bool {
    name.strip_prefix("skill-hub.old-")
        .and_then(|name| name.strip_suffix(".exe"))
        .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_accepts_only_exact_installer_backup_names() {
        assert!(staging_name(
            "skill-hub.new-0123456789abcdef0123456789abcdef.exe"
        ));
        assert!(retired_name(
            "skill-hub.old-0123456789abcdef0123456789abcdef.exe"
        ));
        for name in [
            "skill-hub.exe",
            "other.old-0123456789abcdef0123456789abcdef.exe",
            "skill-hub.old-not-a-guid.exe",
            "skill-hub.old-0123456789abcdef0123456789abcdef.exe.bak",
        ] {
            assert!(!retired_name(name));
        }
    }
}
