use serde::Serialize;
use std::{
    env, fs,
    fs::{File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub struct Profile {
    pub dir: PathBuf,
    pub store: crate::store::Store,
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

impl Profile {
    pub fn backup(&self, path: &str) -> io::Result<()> {
        let destination = self.store.base.join(path);
        fs::create_dir_all(&destination)?;
        let destination = destination.canonicalize()?;
        if destination == self.store.base.canonicalize()? {
            return Err(io::Error::other(
                "Backup directory matches the active configuration",
            ));
        }
        let bytes = fs::read(self.settings_path())?;
        let config = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        crate::registry::Registry::parse(&config).map_err(io::Error::other)?;
        atomic_write(&destination.join(crate::settings::CONFIG), |f| {
            f.write_all(&bytes)
        })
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
        self.store.path()
    }
}
