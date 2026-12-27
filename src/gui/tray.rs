use windows_sys::{
    Win32::{
        Foundation::POINT,
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};
use winsafe::{self as w, co};

pub const TRAY: u32 = WM_APP + 10;
pub const SHOW: u32 = WM_APP + 11;
pub fn class(pid: u32) -> String {
    format!("SkillHub.{pid}")
}
pub fn show_owner(pid: u32) {
    let name = w::WString::from_str(class(pid));
    unsafe {
        let h = FindWindowW(name.as_ptr(), std::ptr::null());
        if !h.is_null() {
            AllowSetForegroundWindow(pid);
            PostMessageW(h, SHOW, 0, 0);
        }
    }
}
pub fn show(hwnd: &w::HWND) {
    hwnd.ShowWindow(if hwnd.IsIconic() {
        co::SW::RESTORE
    } else {
        co::SW::SHOW
    });
    let _ = hwnd.SetForegroundWindow();
}
// The shell copies the icon. Keep no drawing resources while the window is hidden.
fn make_icon() -> HICON {
    let mut pixels = [0u32; 16 * 16];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = (i % 16, i / 16);
        let edge = x.min(15 - x) + y.min(15 - y);
        if edge < 2 {
            continue;
        }
        let stroke = (4..=11).contains(&x) && matches!(y, 3 | 4 | 7 | 8 | 11 | 12);
        let sides = (x == 4 || x == 5) && (5..=6).contains(&y)
            || (x == 10 || x == 11) && (9..=10).contains(&y);
        *pixel = if stroke || sides {
            0xffffffff
        } else {
            0xff087769
        };
    }
    unsafe {
        CreateIcon(
            std::ptr::null_mut(),
            16,
            16,
            1,
            32,
            [0u8; 32].as_ptr(),
            pixels.as_ptr().cast(),
        )
    }
}
pub fn notify(hwnd: &w::HWND, add: bool) -> bool {
    let mut icon = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd.ptr(),
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
        uCallbackMessage: TRAY,
        hIcon: if add {
            make_icon()
        } else {
            std::ptr::null_mut()
        },
        ..Default::default()
    };
    for (dest, c) in icon.szTip.iter_mut().zip(super::TITLE.encode_utf16()) {
        *dest = c;
    }
    unsafe {
        let ok = Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &icon) != 0;
        if !icon.hIcon.is_null() {
            DestroyIcon(icon.hIcon);
        }
        ok
    }
}
pub fn action(hwnd: &w::HWND, msg: u32) -> u32 {
    match msg {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => 1,
        WM_RBUTTONUP => unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 1;
            }
            AppendMenuW(menu, MF_STRING, 1, w!("Show"));
            AppendMenuW(menu, MF_STRING, 2, w!("Restart Skill Hub"));
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, 3, w!("Exit"));
            let mut p = POINT::default();
            GetCursorPos(&mut p);
            let _ = hwnd.SetForegroundWindow();
            let choice = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                p.x,
                p.y,
                0,
                hwnd.ptr(),
                std::ptr::null(),
            );
            DestroyMenu(menu);
            PostMessageW(hwnd.ptr(), WM_NULL, 0, 0);
            choice as u32
        },
        _ => 0,
    }
}
