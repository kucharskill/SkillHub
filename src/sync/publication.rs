use super::{Skill, Snapshot, read_json, snapshot, write_json};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_file() || meta.is_dir()
}

// Hash paths, empty directories, and bytes, including files not mentioned in Markdown.
fn tree(dir: &Path, copy: Option<&Path>, hash: &mut Sha256) -> io::Result<()> {
    if !regular(&fs::symlink_metadata(dir)?) {
        return Err(io::Error::other("Unsupported source link"));
    }
    let mut items = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    items.sort_by_key(|item| item.file_name());
    for item in items {
        let name = item.file_name();
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let src = item.path();
        let meta = fs::symlink_metadata(&src)?;
        if !regular(&meta) {
            return Err(io::Error::other(format!(
                "Unsupported source link or special file: {}",
                src.display()
            )));
        }
        let target = copy.map(|p| p.join(&name));
        hash.update(name.as_encoded_bytes());
        hash.update([0, u8::from(meta.is_dir())]);
        if meta.is_dir() {
            if let Some(p) = &target {
                fs::create_dir(p)?
            }
            tree(&src, target.as_deref(), hash)?;
        } else {
            hash.update(meta.len().to_le_bytes());
            let mut input = fs::File::open(&src)?;
            io::copy(&mut input, hash)?;
            if let Some(p) = target {
                fs::copy(&src, p)?;
            }
        }
    }
    hash.update([0, 2]);
    Ok(())
}

fn digest(dir: &Path, copy: Option<&Path>) -> io::Result<String> {
    let mut hash = Sha256::new();
    tree(dir, copy, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(super) fn folder(dest: &Path, snap: &Snapshot) -> Option<PathBuf> {
    let name = snap.generation.as_deref()?;
    if !name.starts_with("pkg-") || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let root = dest.parent()?.join(name);
    let meta = fs::symlink_metadata(&root).ok()?;
    (meta.is_dir() && regular(&meta)).then_some(root)
}

pub(super) fn publish(dest: &Path, source: &Path, skills: &[&Skill]) -> io::Result<&'static str> {
    let dir = dest.parent().unwrap();
    fs::create_dir_all(dir)?;
    let stage = tempfile::Builder::new()
        .prefix("pkg-")
        .rand_bytes(16)
        .tempdir_in(dir)?;
    let fingerprint = digest(source, Some(stage.path()))?;
    if fingerprint != digest(stage.path(), None)? {
        return Err(io::Error::other("Incomplete source copy"));
    }
    let previous = read_json::<Snapshot>(dest).ok();
    let prior_root = previous.as_ref().and_then(|old| folder(dest, old));
    let mut next = snapshot(stage.path(), skills, |target| {
        if let Some(old) = &prior_root {
            if previous
                .as_ref()
                .is_some_and(|s| s.templates.contains(target))
            {
                return old.join(target).with_extension("blade.php").try_exists();
            }
            return old.join(target).try_exists();
        }
        Ok(previous
            .as_ref()
            .is_some_and(|s| s.files.contains_key(target)))
    })?;
    next.files.clear();
    if let Some(old) = previous
        && old.entries == next.entries
        && old.digest == fingerprint
        && let Some(root) = folder(dest, &old)
        && digest(&root, None).is_ok_and(|hash| hash == fingerprint)
    {
        return Ok("unchanged");
    }
    next.digest = fingerprint;
    next.generation = Some(
        stage
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    );
    // Readers see one complete generation for both the Markdown and the physical paths.
    write_json(dest, &next)?;
    let _ = stage.keep();
    Ok("published")
}
