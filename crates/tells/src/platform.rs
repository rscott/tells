//! The OS-specific pieces the worker uses, under one set of names.

#[cfg(target_os = "macos")]
pub use slop_platform::macos::{AppObserver, MacTextSource as Source};
#[cfg(windows)]
pub use slop_platform::windows::{AppObserver, WinTextSource as Source};

/// A tiny picture of the front window, to notice redraws nobody announces.
#[cfg(target_os = "macos")]
pub use slop_platform::macos::ocr::{window_thumb, Thumb};
#[cfg(windows)]
pub use slop_platform::windows::ocr::{window_thumb, Thumb};

/// The front window of `pid`, as a stable id, when that app is in front.
pub fn front_window_id(pid: i32) -> Option<u32> {
    #[cfg(target_os = "macos")]
    return slop_platform::macos::ocr::front_window_id(pid);
    #[cfg(windows)]
    return slop_platform::windows::front_window_id(pid);
}

#[cfg(target_os = "macos")]
extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

/// Give freed heap pages back to the system. Each pass allocates and
/// frees text and element lists; without this, malloc keeps the peak.
pub fn release_free_memory() {
    #[cfg(target_os = "macos")]
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0)
    };
}

/// `tells --setup-only` from a terminal: print to it (a windows-subsystem
/// program has no console of its own).
#[cfg(windows)]
pub fn attach_console() {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Tick (GetTickCount ms) of the latest mouse event, set by the mouse hook,
/// and of the latest input that wasn't one: a key.
#[cfg(windows)]
static POINTER_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
#[cfg(windows)]
static KEY_TICK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The mouse hook saw an event at `tick` (its message time).
#[cfg(windows)]
pub fn note_pointer(tick: u32) {
    POINTER_TICK.store(tick, std::sync::atomic::Ordering::Relaxed);
}

/// Was a key pressed within `d`? Reads only when the last input of any
/// kind happened (no keyboard hook, nothing about which key): input that
/// the mouse hook didn't see is a key.
#[cfg(windows)]
pub fn typed_within(d: std::time::Duration) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let now = unsafe { GetTickCount() };
    if unsafe { GetLastInputInfo(&mut li) }.as_bool() {
        let after_pointer = li.dwTime.wrapping_sub(POINTER_TICK.load(Relaxed)) as i32;
        if after_pointer > 30 {
            KEY_TICK.store(li.dwTime, Relaxed);
        }
    }
    let key = KEY_TICK.load(Relaxed);
    key != 0 && (now.wrapping_sub(key) as u64) < d.as_millis() as u64
}

/// Was a key pressed within `d`? Asks the window server when the last key
/// went down (no event tap, nothing about which key).
#[cfg(target_os = "macos")]
pub fn typed_within(d: std::time::Duration) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventSourceStateHIDSystemState, kCGEventKeyDown.
    let secs = unsafe { CGEventSourceSecondsSinceLastEventType(1, 10) };
    secs >= 0.0 && secs < d.as_secs_f64()
}

/// Did the user press a key, click or scroll within `d`? Same source as
/// `typed_within`: when, never what.
#[cfg(target_os = "macos")]
pub fn acted_within(d: std::time::Duration) -> bool {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventLeftMouseDown, kCGEventRightMouseDown, kCGEventKeyDown,
    // kCGEventScrollWheel.
    [1u32, 3, 10, 22].iter().any(|&t| {
        let secs = unsafe { CGEventSourceSecondsSinceLastEventType(1, t) };
        secs >= 0.0 && secs < d.as_secs_f64()
    })
}

/// Did the user give any input within `d`?
#[cfg(windows)]
pub fn acted_within(d: std::time::Duration) -> bool {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut li = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let now = unsafe { GetTickCount() };
    unsafe { GetLastInputInfo(&mut li) }.as_bool()
        && (now.wrapping_sub(li.dwTime) as u64) < d.as_millis() as u64
}

/// The text box being typed in, for "Check my drafts".
#[cfg(target_os = "macos")]
pub use slop_platform::macos::capture::DraftBox;
#[cfg(windows)]
pub use slop_platform::windows::capture::DraftBox;

/// What tells one text box from another (the focused element).
#[cfg(target_os = "macos")]
pub type DraftElement = slop_platform::macos::ax::Element;
#[cfg(windows)]
pub type DraftElement = Vec<i32>;

pub fn draft_box(source: &Source) -> Option<DraftBox> {
    source.draft_box()
}

/// Screen Recording is granted (Mac), for the settings window.
#[cfg(target_os = "macos")]
pub fn screen_capture_allowed() -> bool {
    slop_platform::macos::ocr::screen_capture_allowed()
}

/// Is any app using the default microphone (a call or meeting)? Asks Core
/// Audio whether the default input device is running somewhere.
#[cfg(target_os = "macos")]
pub fn microphone_in_use() -> bool {
    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }
    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(
            id: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const std::ffi::c_void,
            size: *mut u32,
            data: *mut std::ffi::c_void,
        ) -> i32;
    }
    const fn four(c: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*c)
    }
    const SYSTEM_OBJECT: u32 = 1;
    let global = four(b"glob");
    let mut device: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let a = Address { selector: four(b"dIn "), scope: global, element: 0 };
    let ok = unsafe {
        AudioObjectGetPropertyData(SYSTEM_OBJECT, &a, 0, std::ptr::null(), &mut size, &mut device as *mut u32 as *mut _)
    };
    if ok != 0 || device == 0 {
        return false;
    }
    let mut running: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let a = Address { selector: four(b"gone"), scope: global, element: 0 };
    let ok = unsafe {
        AudioObjectGetPropertyData(device, &a, 0, std::ptr::null(), &mut size, &mut running as *mut u32 as *mut _)
    };
    ok == 0 && running != 0
}

/// Is any app using a microphone (a call or meeting)? Windows records each
/// app's microphone use under CapabilityAccessManager: an app whose last
/// use has a start time but no stop time is using it now. Reads app ids
/// and two timestamps, nothing else.
#[cfg(windows)]
pub fn microphone_in_use() -> bool {
    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
        RRF_RT_REG_QWORD,
    };
    const STORE: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";
    /// Any subkey of `key` with a start time and no stop time; `NonPackaged`
    /// (desktop apps) one level further down.
    unsafe fn any_running(key: HKEY, depth: u32) -> bool {
        let mut i = 0u32;
        loop {
            let mut name = [0u16; 512];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None)
                != ERROR_SUCCESS
            {
                return false;
            }
            i += 1;
            let sub = String::from_utf16_lossy(&name[..len as usize]);
            let q = |v: &str| {
                let mut x = 0u64;
                let mut n = 8u32;
                (RegGetValueW(
                    key,
                    &HSTRING::from(sub.as_str()),
                    &HSTRING::from(v),
                    RRF_RT_REG_QWORD,
                    None,
                    Some(&mut x as *mut u64 as *mut _),
                    Some(&mut n),
                ) == ERROR_SUCCESS)
                    .then_some(x)
            };
            if let (Some(start), Some(stop)) = (q("LastUsedTimeStart"), q("LastUsedTimeStop")) {
                if start > 0 && stop == 0 {
                    return true;
                }
            }
            if depth == 0 && sub.eq_ignore_ascii_case("NonPackaged") {
                let mut k = HKEY::default();
                if RegOpenKeyExW(key, &HSTRING::from(sub.as_str()), Some(0), KEY_READ, &mut k) == ERROR_SUCCESS {
                    let found = any_running(k, 1);
                    let _ = RegCloseKey(k);
                    if found {
                        return true;
                    }
                }
            }
        }
    }
    unsafe {
        let mut k = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(STORE), Some(0), KEY_READ, &mut k) != ERROR_SUCCESS {
            return false;
        }
        let found = any_running(k, 0);
        let _ = RegCloseKey(k);
        found
    }
}
