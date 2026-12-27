use std::{io, process::Command};

#[cfg(windows)]
pub(crate) fn resolve(path: &std::ffi::OsStr, bin: &std::path::Path) -> io::Result<Command> {
    use std::env;
    let installed = env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("chub.exe"))
        .find(|exe| exe.is_file());
    let cmd = if let Some(exe) = installed {
        Command::new(exe)
    } else {
        let exe = bin.join("chub.exe");
        if !exe.is_file() {
            crate::update::install_chub(bin)?;
        }
        let mut command = Command::new(exe);
        let dirs = std::iter::once(bin.to_owned())
            .chain(env::split_paths(path).filter(|p| !p.as_os_str().is_empty()));
        command.env("PATH", env::join_paths(dirs).map_err(io::Error::other)?);
        command
    };
    Ok(cmd)
}

#[cfg(windows)]
pub(crate) async fn chub() -> io::Result<Command> {
    tokio::task::spawn_blocking(|| {
        let bin = std::env::current_exe()?.with_file_name("bin");
        resolve(&std::env::var_os("PATH").unwrap_or_default(), &bin)
    })
    .await?
}

pub(crate) async fn command() -> io::Result<Command> {
    #[cfg(windows)]
    let mut cmd = chub().await?;
    #[cfg(windows)]
    cmd.arg("bunx");
    #[cfg(not(windows))]
    let mut cmd = {
        let mut cmd = Command::new("bun");
        cmd.arg("x");
        cmd
    };
    cmd.args(["--bun", "--ignore-scripts", "@samanhappy/mcphub@latest"]);
    Ok(cmd)
}
