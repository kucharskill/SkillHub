use std::{io, os::windows::ffi::OsStrExt};
use windows_sys::{
    Win32::{
        System::Registry::{HKEY_CURRENT_USER, REG_SZ},
        UI::Shell::{SHDeleteValueW, SHGetValueW, SHSetValueW},
    },
    core::w,
};
const KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: *const u16 = w!("MCPHubLauncher");

fn command() -> io::Result<Vec<u16>> {
    let exe = std::env::current_exe()?;
    let mut data = vec![34];
    data.extend(exe.as_os_str().encode_wide());
    data.push(34);
    let mut args = std::env::args_os().skip(1);
    while let Some(flag) = args.next() {
        if flag == "--port" || flag == "--http-port" || flag == "--profile-dir" {
            let Some(value) = args.next() else { break };
            let value = if flag == "--profile-dir" {
                std::path::absolute(value)?.into_os_string()
            } else {
                value
            };
            data.push(32);
            data.extend(flag.encode_wide());
            data.extend([32, 34]);
            let start = data.len();
            data.extend(value.encode_wide());
            let trailing = data[start..].iter().rev().take_while(|&&c| c == 92).count();
            data.extend(std::iter::repeat_n(92, trailing));
            data.push(34);
        }
    }
    data.push(0);
    Ok(data)
}
pub fn enabled() -> bool {
    let Ok(expected) = command() else {
        return false;
    };
    let mut data = vec![0u16; expected.len()];
    let mut size = (data.len() * 2) as u32;
    let mut kind = 0;
    let code = unsafe {
        SHGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    code == 0 && kind == REG_SZ && data == expected
}
pub fn set(enable: bool) -> io::Result<()> {
    let code = if enable {
        let data = command()?;
        if data.len() > 260 {
            return Err(io::Error::other("Path too long for Windows startup"));
        }
        unsafe {
            SHSetValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        }
    } else if enabled() {
        unsafe { SHDeleteValueW(HKEY_CURRENT_USER, KEY, NAME) as i32 }
    } else {
        return Ok(());
    };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    Ok(())
}
