//! Small Win32 helpers: the foreground window, its process, and the windows
//! stacked above it. Only window handles, rects, process ids and executable
//! names are handled here; window titles are read only to recognise canvas
//! pages and are never logged.

use std::ffi::c_void;

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    WindowFromPoint, GA_ROOT, GWL_EXSTYLE, GW_HWNDPREV, WS_EX_TRANSPARENT,
};

use crate::Rect;

/// The foreground window, if any.
pub fn foreground() -> Option<HWND> {
    let h = unsafe { GetForegroundWindow() };
    (!h.0.is_null()).then_some(h)
}

pub fn hwnd_from_id(id: u32) -> HWND {
    HWND(id as usize as *mut c_void)
}

pub fn hwnd_id(h: HWND) -> u32 {
    h.0 as usize as u32
}

pub fn window_pid(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

pub fn to_rect(r: RECT) -> Rect {
    Rect::new(
        r.left as f64,
        r.top as f64,
        (r.right - r.left) as f64,
        (r.bottom - r.top) as f64,
    )
}

/// Visible frame of a top-level window (without the invisible resize
/// borders Windows 10+ adds around it).
pub fn window_rect(h: HWND) -> Option<Rect> {
    let mut r = RECT::default();
    let ok = unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !ok && unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return None;
    }
    let r = to_rect(r);
    (!r.is_empty()).then_some(r)
}

/// Hidden by DWM (another virtual desktop, a suspended UWP app).
pub fn is_cloaked(h: HWND) -> bool {
    let mut c = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED,
            &mut c as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    }
    .is_ok()
        && c != 0
}

/// Apps are set to dark mode (Settings > Personalization > Colors).
pub fn apps_dark() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut v: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    r.is_ok() && v == 0
}

/// Draw this process's popup menus (the tray menu) dark or light, through
/// uxtheme's unnamed SetPreferredAppMode (ordinal 135) and
/// FlushMenuThemes (136), as Explorer and Notepad do. Does nothing on
/// Windows builds without them.
pub fn set_menu_theme(dark: bool) {
    use windows::core::{s, PCSTR};
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
    unsafe {
        let Ok(ux) = LoadLibraryA(s!("uxtheme.dll")) else {
            return;
        };
        // 2: force dark, 3: force light.
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            set(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(f);
            flush();
        }
    }
}

/// A window the user can actually see: visible, not cloaked, not empty.
/// WSL's hidden Remote Desktop client (msrdc.exe /wslg) takes the
/// foreground with an invisible window each time it restarts; the app the
/// user is looking at stays the one to read.
pub fn is_shown(h: HWND) -> bool {
    if !unsafe { IsWindowVisible(h) }.as_bool() || unsafe { IsIconic(h) }.as_bool() {
        return false;
    }
    if is_cloaked(h) {
        return false;
    }
    window_rect(h).is_some_and(|r| r.w >= 2.0 && r.h >= 2.0)
}

/// The front window of `pid`, as a stable id, when that app is in front.
pub fn front_window_id(pid: i32) -> Option<u32> {
    let h = foreground()?;
    (window_pid(h) as i32 == pid).then(|| hwnd_id(h))
}

/// Title of a window. Used only to recognise canvas pages (Google Docs);
/// never logged or stored.
pub fn window_title(h: HWND) -> String {
    let n = unsafe { GetWindowTextLengthW(h) };
    if n <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; n as usize + 1];
    let got = unsafe { GetWindowTextW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..got.max(0) as usize])
}

/// The app behind a window.
#[derive(Debug, Clone)]
pub struct AppInfo {
    pub pid: i32,
    /// Lower-case executable name, e.g. `chrome.exe`: the app's id for
    /// per-app settings, like a bundle id on the Mac.
    pub id: String,
    /// Display name from the executable's version info ("Google Chrome"),
    /// else the executable's name.
    pub name: String,
}

fn exe_path(pid: u32) -> Option<Vec<u16>> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut n = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n);
        let _ = CloseHandle(h);
        r.ok()?;
        buf.truncate(n as usize);
        Some(buf)
    }
}

fn file_description(path: &[u16]) -> Option<String> {
    let mut z = path.to_vec();
    z.push(0);
    let p = PCWSTR(z.as_ptr());
    unsafe {
        let size = GetFileVersionInfoSizeW(p, None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(p, None, size, buf.as_mut_ptr() as *mut c_void).ok()?;
        let mut out: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(
            buf.as_ptr() as *const c_void,
            &HSTRING::from("\\VarFileInfo\\Translation"),
            &mut out,
            &mut len,
        )
        .as_bool()
            || len < 4
        {
            return None;
        }
        let lang = *(out as *const u16);
        let cp = *(out as *const u16).add(1);
        let key = HSTRING::from(format!(
            "\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"
        ));
        if !VerQueryValueW(buf.as_ptr() as *const c_void, &key, &mut out, &mut len).as_bool()
            || len == 0
        {
            return None;
        }
        let s = std::slice::from_raw_parts(out as *const u16, len as usize);
        let s = String::from_utf16_lossy(s);
        let s = s.trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// Window classes of the taskbar and the notification area (the tray, its
/// overflow flyout, and Windows 11's taskbar flyouts).
const SHELL_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "XamlExplorerHostIslandWindow",
];

/// Processes that host Start, Search and the shell's own flyouts.
const SHELL_HOSTS: &[&str] = &[
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "searchapp.exe",
    "shellexperiencehost.exe",
    "shellhost.exe",
];

/// True for the taskbar, the tray and Start/Search: places the user passes
/// through on the way to something else (clicking the Tells tray icon makes
/// the taskbar the foreground window), never the app they are working in.
pub fn is_shell_surface(class: &str, exe_id: &str) -> bool {
    SHELL_CLASSES.contains(&class) || SHELL_HOSTS.contains(&exe_id)
}

/// A window's class name.
pub fn class_name(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

pub fn app_info(h: HWND) -> Option<AppInfo> {
    let pid = window_pid(h);
    if pid == 0 {
        return None;
    }
    let path = exe_path(pid);
    let file = path
        .as_ref()
        .map(|p| String::from_utf16_lossy(p))
        .and_then(|p| p.rsplit(['\\', '/']).next().map(str::to_owned))
        .unwrap_or_default();
    let id = file.to_lowercase();
    let name = path
        .as_deref()
        .and_then(file_description)
        .unwrap_or_else(|| {
            let stem = file
                .strip_suffix(".exe")
                .or(file.strip_suffix(".EXE"))
                .unwrap_or(&file);
            let mut c = stem.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        });
    Some(AppInfo {
        pid: pid as i32,
        id,
        name,
    })
}

/// Top-level window at a screen point (click-through overlays are passed
/// over by the hit test).
pub fn root_at(x: f64, y: f64) -> Option<HWND> {
    let h = unsafe {
        WindowFromPoint(POINT {
            x: x as i32,
            y: y as i32,
        })
    };
    if h.0.is_null() {
        return None;
    }
    let r = unsafe { GetAncestor(h, GA_ROOT) };
    Some(if r.0.is_null() { h } else { r })
}

/// Rects of the windows stacked above `front` (menus, popups, other apps'
/// windows, the taskbar), leaving out click-through overlays (ours and
/// other apps') and windows of `skip_pid`.
pub fn windows_above(front: HWND, skip_pid: u32) -> Vec<Rect> {
    let mut out = Vec::new();
    let Some(target) = window_rect(front) else {
        return out;
    };
    let mut h = front;
    for _ in 0..400 {
        h = match unsafe { GetWindow(h, GW_HWNDPREV) } {
            Ok(p) if !p.0.is_null() => p,
            _ => break,
        };
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                continue;
            }
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TRANSPARENT.0 != 0 {
                continue;
            }
        }
        if is_cloaked(h) || window_pid(h) == skip_pid {
            continue;
        }
        if let Some(r) = window_rect(h) {
            if r.intersects(&target) {
                out.push(r);
            }
        }
    }
    out
}

#[cfg(test)]
mod shell_tests {
    use super::is_shell_surface;

    #[test]
    fn taskbar_and_tray_are_shell() {
        assert!(is_shell_surface("Shell_TrayWnd", "explorer.exe"));
        assert!(is_shell_surface("Shell_SecondaryTrayWnd", "explorer.exe"));
        assert!(is_shell_surface("TopLevelWindowForOverflowXamlIsland", "explorer.exe"));
        assert!(is_shell_surface("Windows.UI.Core.CoreWindow", "searchhost.exe"));
    }

    #[test]
    fn apps_are_not_shell() {
        // File Explorer windows are a real app.
        assert!(!is_shell_surface("CabinetWClass", "explorer.exe"));
        assert!(!is_shell_surface("Chrome_WidgetWin_1", "claude.exe"));
        assert!(!is_shell_surface("Chrome_WidgetWin_1", "chrome.exe"));
    }
}
