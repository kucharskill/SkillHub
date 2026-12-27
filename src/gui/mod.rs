mod autostart;
mod inventory;
mod table;
mod tray;
use crate::{dashboard, hub::Hub, update};
use std::{
    env, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
pub use tray::show_owner;
use winsafe::{
    self as w, co,
    gui::{self, Horz, Vert, dpi, dpi_x, dpi_y},
    prelude::*,
};
const TITLE: &str = "MCP Hub Launcher";

pub fn error(message: &str) {
    let _ = w::HWND::NULL.MessageBox(message, TITLE, co::MB::ICONERROR);
}
pub fn wait_for_exit(dir: &Path) -> io::Result<()> {
    let lock = crate::profile::lock_file(dir, "gateway.lock")?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => return Err(e.into()),
        }
    }
}
fn quit(hwnd: &w::HWND, restart: bool) -> w::AnyResult<()> {
    if dashboard::snapshot().rows.values().any(|r| r.running != 0)
        && hwnd.MessageBox(
            "Active calls may lose their results. Continue?",
            TITLE,
            co::MB::YESNO | co::MB::ICONWARNING | co::MB::DEFBUTTON2,
        )? != co::DLGID::YES
    {
        return Ok(());
    }
    if restart {
        if update::checking() {
            let _ = hwnd.MessageBox(
                "Please wait for the update check to finish.",
                TITLE,
                co::MB::ICONINFORMATION,
            );
            return Ok(());
        }
        let result = env::current_exe().and_then(|exe| {
            Command::new(exe)
                .args(env::args_os().skip(1).filter(|a| a != "--relaunch"))
                .arg("--relaunch")
                .spawn()
        });
        if let Err(e) = result {
            error(&format!("Could not restart launcher. {e}"));
            return Ok(());
        }
    }
    hwnd.DestroyWindow()?;
    Ok(())
}
pub fn start(port: u16, hub: Hub) -> tokio::sync::oneshot::Receiver<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        if let Err(e) = run(port, hub) {
            error(&e.to_string());
        }
        let _ = tx.send(());
    });
    rx
}
fn copy(hwnd: &w::HWND, text: &str) -> w::SysResult<()> {
    let clipboard = hwnd.OpenClipboard()?;
    clipboard.EmptyClipboard()?;
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    clipboard.SetClipboardData(co::CF::UNICODETEXT, &bytes)
}
fn run(port: u16, hub: Hub) -> w::AnyResult<()> {
    let started = Instant::now();
    let wnd = gui::WindowMain::new(gui::WindowMainOpts {
        title: TITLE,
        class_name: &tray::class(std::process::id()),
        size: dpi(1040, 560),
        style: co::WS::OVERLAPPEDWINDOW | co::WS::CLIPCHILDREN,
        ..Default::default()
    });
    let label = |y| {
        gui::Label::new(
            &wnd,
            gui::LabelOpts {
                position: dpi(18, y),
                size: dpi(1004, 21),
                resize_behavior: (Horz::Resize, Vert::None),
                ..Default::default()
            },
        )
    };
    let url = format!("http://127.0.0.1:{port}/mcp");
    let _address = gui::Label::new(
        &wnd,
        gui::LabelOpts {
            text: &format!("HTTP     {url}"),
            position: dpi(18, 20),
            size: dpi(420, 22),
            ..Default::default()
        },
    );
    let button = |text, x, y, v| {
        gui::Button::new(
            &wnd,
            gui::ButtonOpts {
                text,
                position: dpi(x, y),
                width: dpi_x(116),
                height: dpi_y(30),
                resize_behavior: (Horz::Repos, v),
                ..Default::default()
            },
        )
    };
    let copy_url = button("Copy URL", 782, 12, Vert::None);
    let copy_token = button("Copy token", 908, 12, Vert::None);
    let status = label(49);
    let resources = label(71);
    let counts = label(93);
    let table = table::Table::new(&wnd, hub.profile.clone());
    let auto = gui::CheckBox::new(
        &wnd,
        gui::CheckBoxOpts {
            text: "Start with Windows",
            position: dpi(16, 515),
            size: dpi(180, 28),
            resize_behavior: (Horz::None, Vert::Repos),
            ..Default::default()
        },
    );
    let version = gui::Label::new(
        &wnd,
        gui::LabelOpts {
            position: dpi(214, 521),
            size: dpi(680, 25),
            resize_behavior: (Horz::Resize, Vert::Repos),
            ..Default::default()
        },
    );
    let restart = button("Restart launcher", 908, 514, Vert::Repos);
    let win = wnd.clone();
    let check = auto.clone();
    wnd.on().wm_create(move |_| {
        check.set_check(autostart::enabled());
        let h = win.hwnd();
        h.SetTimer(1, 750, None)?;
        if !tray::notify(h, true) {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    h.ptr(),
                    tray::SHOW,
                    0,
                    0,
                );
            }
        }
        Ok(0)
    });
    let check = auto.clone();
    auto.on().bn_clicked(move || {
        if let Err(e) = autostart::set(check.is_checked()) {
            error(&e.to_string());
        }
        check.set_check(autostart::enabled());
        Ok(())
    });
    let win = wnd.clone();
    restart.on().bn_clicked(move || quit(win.hwnd(), true));
    let win = wnd.clone();
    copy_url.on().bn_clicked(move || {
        if let Err(e) = copy(win.hwnd(), &url) {
            error(&e.to_string())
        }
        Ok(())
    });
    let win = wnd.clone();
    let token = hub.profile.http_token(false)?;
    copy_token.on().bn_clicked(move || {
        if let Err(e) = copy(win.hwnd(), &token) {
            error(&e.to_string())
        }
        Ok(())
    });
    let win = wnd.clone();
    wnd.on().wm_close(move || {
        win.hwnd().ShowWindow(co::SW::HIDE);
        Ok(())
    });
    let win = wnd.clone();
    wnd.on().wm_size(move |e| {
        if e.request == co::SIZE_R::MINIMIZED {
            win.hwnd().ShowWindow(co::SW::HIDE);
        }
        Ok(())
    });
    wnd.on().wm_get_min_max_info(|e| {
        e.info.ptMinTrackSize = w::POINT::with(dpi_x(780), dpi_y(370));
        Ok(())
    });
    let win = wnd.clone();
    wnd.on().wm_destroy(move || {
        tray::notify(win.hwnd(), false);
        Ok(())
    });
    let win = wnd.clone();
    wnd.on().wm(
        unsafe { co::WM::from_raw(w::RegisterWindowMessage("TaskbarCreated")?) },
        move |_| {
            if !tray::notify(win.hwnd(), true) {
                tray::show(win.hwnd())
            }
            Ok(0)
        },
    );
    let win = wnd.clone();
    wnd.on()
        .wm(unsafe { co::WM::from_raw(tray::SHOW) }, move |_| {
            tray::show(win.hwnd());
            Ok(0)
        });
    let win = wnd.clone();
    wnd.on()
        .wm(unsafe { co::WM::from_raw(tray::TRAY) }, move |e| {
            let h = win.hwnd();
            match tray::action(h, e.lparam as u32) {
                1 => tray::show(h),
                2 => quit(h, true)?,
                3 => quit(h, false)?,
                _ => {}
            }
            Ok(0)
        });
    let win = wnd.clone();
    let build = option_env!("MCPHUB_RELEASE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    wnd.on().wm_timer(1, move || {
        if !win.hwnd().IsWindowVisible() {
            return Ok(());
        }
        let state = dashboard::snapshot();
        let t = started.elapsed().as_secs();
        let backend = if hub.verified() {
            format!("127.0.0.1:{}", hub.current_port())
        } else {
            "Waiting for connection".into()
        };
        let uptime = format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60);
        let cache = format!(
            "{} hits / {} misses / {} last_known",
            state.hits, state.misses, state.last_known
        );
        let info =
            format!("MCPHub     {backend}          Uptime   {uptime}          Cache   {cache}");
        status.hwnd().SetWindowText(&info)?;
        resources.hwnd().SetWindowText(&state.resources)?;
        counts.hwnd().SetWindowText(&state.summary())?;
        version
            .hwnd()
            .SetWindowText(&format!("v{build}       {}", update::status()))?;
        table.refresh(&state)
    });
    wnd.run_main(Some(co::SW::HIDE))?;
    Ok(())
}
