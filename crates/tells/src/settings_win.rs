//! The settings window (Windows): the same sections and choices as the
//! Mac's (General, Apps, Models, Marks, Rules, Privacy), laid out the way
//! Windows 11 Settings is (a side list of sections, then cards of rows with
//! the control on the right), in the apps' light or dark mode and the
//! system accent color.
//!
//! Drawn by hand into one bitmap (shapes anti-aliased here, text by GDI)
//! rather than built from Win32 controls, which can't follow dark mode.
//! Every control goes through the same functions as the tray menu
//! (`ui::set_*`), so the two stay in step and every choice is saved.

use std::cell::{Cell, RefCell};

use slop_engine::Sensitivity;
use slop_model::registry::{self, Pick};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW, DeleteDC,
    DeleteObject, DrawTextW, EndPaint, GdiFlush, IntersectClipRect, InvalidateRect, ScreenToClient,
    SelectClipRgn, SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FW_NORMAL, FW_SEMIBOLD, HBITMAP, HDC,
    HFONT, HGDIOBJ, LOGFONTW, PAINTSTRUCT, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_BINARY};
use windows::Win32::UI::Controls::Dialogs::{ChooseColorW, CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LWIN, VK_MENU, VK_NEXT,
    VK_PRIOR, VK_RWIN, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    GetClientRect, GetCursorPos, LoadCursorW, MessageBoxW, RegisterClassExW,
    SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, TrackPopupMenuEx, IDC_ARROW,
    IDOK, MB_ICONWARNING, MB_OKCANCEL, MF_CHECKED, MF_STRING, MINMAXINFO, SPI_GETWORKAREA,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_TOPALIGN, WINDOW_EX_STYLE, WM_ACTIVATE, WM_CHAR, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_SETTINGCHANGE, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN,
    WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

use crate::prefs::{self, Prefs};
use crate::rules_file::{self, RuleRow};
use crate::shortcuts::{self, Action, Shortcut};
use crate::ui::{self, ModelChoice};
use crate::tlog;

/// Window size at 100% scaling (DIPs).
const W: f64 = 980.0;
const H: f64 = 700.0;
const MIN_W: f64 = 720.0;
const MIN_H: f64 = 480.0;
/// The side list of sections.
const NAV: f64 = 280.0;
/// Room above the page (its title).
const TITLE_H: f64 = 76.0;
const PAD: f64 = 36.0;
/// Widest a page's cards get.
const PAGE_MAX: f64 = 1000.0;
const RADIUS: f64 = 6.0;
const CTRL_H: f64 = 32.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DWMCOLORIZATIONCOLORCHANGED: u32 = 0x0320;

/// The sections: (title, Segoe Fluent Icons glyph).
const SECTIONS: [(&str, char); 6] = [
    ("General", '\u{E713}'),
    ("Apps", '\u{E71D}'),
    ("Models", '\u{E950}'),
    ("Marks", '\u{E790}'),
    ("Rules", '\u{E8FD}'),
    ("Privacy", '\u{EA18}'),
];
const CHEVRON_DOWN: char = '\u{E70D}';
const CHECK: char = '\u{E73E}';

type Rgb = (u8, u8, u8);

/// A preset color's dot and the gap between dots (DIPs).
const PRESET: f64 = 24.0;
const PRESET_GAP: f64 = 10.0;

// ---------------------------------------------------------------- state

/// What the window shows, read when it opens and after each change.
struct View {
    paused: bool,
    prefs: Prefs,
    errors: Vec<(Action, String)>,
    chrome: bool,
    apps: Vec<AppRow>,
    models: Option<Models>,
    rules: Vec<(String, Vec<RuleRow>)>,
}

struct AppRow {
    id: String,
    name: String,
    /// None automatic, Some(false) accessibility, Some(true) screenshot.
    mode: Option<bool>,
    paused: bool,
}

struct Models {
    /// (folder name, title) of the versions for slides and for other apps.
    slides: Vec<(String, String)>,
    others: Vec<(String, String)>,
    /// Index into `slides` (len: none).
    slide: usize,
    /// Index into `others` (len: same as slides, len + 1: none).
    other: usize,
    /// (title, details) of each installed version, newest first.
    versions: Vec<(String, String)>,
}

fn gather() -> View {
    let (paused, prefs, errors) = match ui::shown() {
        Some(s) => (s.paused, s.prefs, s.shortcut_errors),
        None => (false, Prefs::load(), Vec::new()),
    };
    let seen = prefs::seen_apps();
    let modes = rules_file::app_modes();
    let hidden = rules_file::hidden_apps();
    let mut ids: Vec<String> = seen.keys().cloned().collect();
    for id in modes.keys().chain(hidden.iter()) {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    let name = |id: &str| seen.get(id).cloned().filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
    ids.sort_by_key(|id| name(id).to_lowercase());
    let apps = ids
        .into_iter()
        .map(|id| AppRow {
            name: name(&id),
            mode: modes.get(&id).copied(),
            paused: hidden.contains(&id),
            id,
        })
        .collect();
    View {
        paused,
        prefs,
        errors,
        chrome: rules_file::extension_alive(),
        apps,
        models: gather_models(),
        rules: rules_file::rule_rows(),
    }
}

fn gather_models() -> Option<Models> {
    let root = registry::root()?;
    let entries = registry::list(&root);
    let sel = registry::selection(&root, &entries);
    let pair = |e: &registry::Entry| (e.name.clone(), e.title());
    let slides: Vec<_> = entries.iter().filter(|e| e.serves("slide")).map(pair).collect();
    let others: Vec<_> = entries.iter().filter(|e| e.serves("message")).map(pair).collect();
    let slide = sel
        .slide
        .as_ref()
        .and_then(|n| slides.iter().position(|(m, _)| m == n))
        .unwrap_or(slides.len());
    let other = match &sel.message {
        Pick::Model(m) => others.iter().position(|(n, _)| n == m).unwrap_or(others.len()),
        Pick::UseSlide => others.len(),
        Pick::Off => others.len() + 1,
    };
    let mut sorted: Vec<&registry::Entry> = entries.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.modified));
    let versions = sorted
        .into_iter()
        .map(|e| {
            let dir = registry::models_dir(&root).join(&e.name);
            let meta = slop_model::read_meta(&dir).unwrap_or_default();
            let size: u64 = std::fs::read_dir(&dir)
                .map(|rd| rd.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum())
                .unwrap_or(0);
            let when = e
                .modified
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| date(d.as_secs() as i64))
                .unwrap_or_default();
            let mut line = format!("{} model, {when}, {} MB", e.kind, size / 1_000_000);
            if let Some([l, n, h]) = meta.false_alarms {
                line.push_str(&format!(". False alarms: {} / {} / {}", rate(l), rate(n), rate(h)));
            }
            if !meta.sources.is_empty() {
                line.push_str(&format!(". Trained on: {}", meta.sources.join(", ")));
            }
            (e.title(), line)
        })
        .collect();
    Some(Models { slides, others, slide, other, versions })
}

/// "1 in 300" for a rate.
fn rate(r: f32) -> String {
    if r <= 0.0 {
        return "none".into();
    }
    format!("1 in {}", (1.0 / r as f64).round() as u64)
}

/// YYYY-MM-DD from Unix seconds (UTC).
fn date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{}-{m:02}-{d:02}", if m <= 2 { y + 1 } else { y })
}

/// Things that can be clicked, and what they're about.
#[derive(Clone, Debug, PartialEq)]
enum Hot {
    Nav(usize),
    Toggle(Tog),
    Drop(Dd),
    Btn(Bt),
    Check(Ck),
    Keys(Action),
    Slider,
    Swatch,
    /// One of the preset mark colors.
    Preset(usize),
    Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tog {
    Paused,
    Calls,
    Robot,
    Bars,
    Drafts,
    DraftClean,
    Hover,
}

#[derive(Clone, Debug, PartialEq)]
enum Dd {
    Sensitivity,
    DraftWords,
    MarkStyle,
    Slide,
    Other,
    AppMode(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Bt {
    RestoreKeys,
    Chrome,
    ShowModels,
    RefreshModels,
    ResetColor,
    OpenRules,
    ResetRules,
    OpenLog,
    ClearLog,
    ShowFolder,
    AppReset(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Ck {
    AppPaused(String),
    Rule(String),
}

struct Win {
    hwnd: HWND,
    view: View,
    section: usize,
    /// How far the page is scrolled (DIPs).
    scroll: f64,
    hover: Option<Hot>,
    pressed: Option<Hot>,
    /// The shortcut being recorded.
    recording: Option<Action>,
    /// Dragging the thickness slider, or the scroll bar (from this point,
    /// at this scroll).
    drag: Option<(Hot, f64, f64)>,
    /// Interactive rects of the last paint (client DIPs; the page's are
    /// already scrolled), and the page's height.
    hits: Vec<(Rct, Hot)>,
    page_h: f64,
    tracking: bool,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
    /// A reload is posted and not yet run.
    static RELOAD: Cell<bool> = const { Cell::new(false) };
    static CUSTOM: RefCell<[COLORREF; 16]> = const { RefCell::new([COLORREF(0x00FF_FFFF); 16]) };
}

fn with_win<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

fn hwnd() -> Option<HWND> {
    with_win(|w| w.hwnd)
}

// ---------------------------------------------------------------- API

/// Open the window (or bring it forward).
pub fn open() {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
        reload();
        return;
    }
    unsafe {
        let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc_),
            hInstance: inst.into(),
            lpszClassName: w!("TellsSettings"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hIcon: app_icon(inst.into()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let dpi = GetDpiForSystem();
        let s = dpi as f64 / 96.0;
        let mut r = RECT { left: 0, top: 0, right: (W * s) as i32, bottom: (H * s) as i32 };
        let _ = AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi);
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        // Centered on the main screen's work area.
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let x = wa.left + ((wa.right - wa.left) - ww).max(0) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - wh).max(0) / 2;
        let Ok(h) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("TellsSettings"),
            w!("Tells Settings"),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            ww,
            wh,
            None,
            None,
            Some(inst.into()),
            None,
        ) else {
            return;
        };
        WIN.with(|w| {
            *w.borrow_mut() = Some(Win {
                hwnd: h,
                view: gather(),
                section: 0,
                scroll: 0.0,
                hover: None,
                pressed: None,
                recording: None,
                drag: None,
                hits: Vec::new(),
                page_h: 0.0,
                tracking: false,
            })
        });
        dark_title(h);
        let _ = ShowWindow(h, SW_SHOW);
        let _ = SetForegroundWindow(h);
    }
}

/// Something the window shows changed (from the menu, a shortcut, or the
/// window itself): read it again once the current message is handled.
pub fn changed() {
    if hwnd().is_none() || RELOAD.with(|r| r.replace(true)) {
        return;
    }
    ui::later(|| {
        RELOAD.with(|r| r.set(false));
        reload();
    });
}

/// Light or dark mode, or the accent color, changed.
pub fn theme_changed() {
    if let Some(h) = hwnd() {
        dark_title(h);
        repaint();
    }
}

fn reload() {
    let v = gather();
    with_win(|w| w.view = v);
    repaint();
}

fn repaint() {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = InvalidateRect(Some(h), None, false);
        }
    }
}

/// The app icon (embedded in tells.exe by build.rs as resource 1) for the
/// title bar and taskbar. Falls back to the tray robot if it's missing.
fn app_icon(inst: windows::Win32::Foundation::HINSTANCE) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    use windows::Win32::UI::WindowsAndMessaging::{CreateIcon, LoadIconW};
    // MAKEINTRESOURCE(1)
    if let Ok(icon) = unsafe { LoadIconW(Some(inst), windows::core::PCWSTR(1usize as *const u16)) } {
        return icon;
    }
    let px = 32u32;
    let dark = slop_platform::windows::win::apps_dark();
    let ink = if dark { [245, 245, 245] } else { [24, 24, 24] };
    let rgba = crate::icon::rgba_colored(px, ink, Some(crate::icon::verdict_color(slop_platform::Verdict::Ai, dark)));
    // BGRA, and an all-zero AND mask (the alpha channel decides).
    let bgra: Vec<u8> = rgba.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    let mask = vec![0u8; (px * px / 8) as usize];
    unsafe {
        CreateIcon(None, px as i32, px as i32, 1, 32, mask.as_ptr(), bgra.as_ptr()).unwrap_or_default()
    }
}

/// A dark title bar in dark mode.
fn dark_title(h: HWND) {
    let dark: i32 = slop_platform::windows::win::apps_dark() as i32;
    unsafe {
        // DWMWA_USE_IMMERSIVE_DARK_MODE
        let _ = DwmSetWindowAttribute(
            h,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(20),
            &dark as *const i32 as *const _,
            4,
        );
    }
}

/// Dev aid (`tells --settings-snapshot <dir>`): draw each section, the
/// whole page tall, in light and dark, to `dir/settings-<n>-<light|dark>.bmp`.
pub fn snapshot(dir: &std::path::Path) {
    let view = gather();
    let s = 1.5;
    for dark in [false, true] {
        let th = Theme::new(dark);
        let fonts = Fonts::new(s);
        for section in 0..SECTIONS.len() {
            let st = Paint { view: &view, th: &th, section, scroll: 0.0, hover: None, recording: None };
            // Measure, then draw the page's full height.
            let (_, page_h) = unsafe { render(None, &fonts, s, (W * s) as i32, (H * s) as i32, &st) };
            let h = ((TITLE_H + page_h).max(H) * s) as i32;
            let w = (W * s) as i32;
            unsafe {
                let dc = CreateCompatibleDC(None);
                let Some((bmp, bits)) = dib(dc, w, h) else { continue };
                let old = SelectObject(dc, bmp.into());
                let px = std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize);
                let _ = render(Some((dc, px)), &fonts, s, w, h, &st);
                let _ = GdiFlush();
                let name = format!("settings-{section}-{}.bmp", if dark { "dark" } else { "light" });
                let _ = std::fs::write(dir.join(name), bmp_file(px, w, h));
                SelectObject(dc, old);
                let _ = DeleteObject(bmp.into());
                let _ = DeleteDC(dc);
            }
        }
    }
}

/// Dev aid (`tells --settings-preview`): the window on its own, without
/// the tray app (so beside a running Tells). Choices made in it aren't
/// applied or saved.
pub fn preview() {
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, GetMessageW, TranslateMessage, MSG};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    open();
    let mut msg = MSG::default();
    unsafe {
        while hwnd().is_some() && GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn bmp_file(px: &[u8], w: i32, h: i32) -> Vec<u8> {
    let size = 54 + px.len() as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&(-h).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&[0u8; 24]);
    // Opaque: GDI text leaves alpha at zero.
    out.extend(px.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]));
    out
}

// ---------------------------------------------------------------- look

#[derive(Clone, Copy)]
struct Theme {
    dark: bool,
    bg: Rgb,
    nav_hover: Rgb,
    nav_sel: Rgb,
    card: Rgb,
    card_border: Rgb,
    text: Rgb,
    text2: Rgb,
    ctrl: Rgb,
    ctrl_hover: Rgb,
    ctrl_border: Rgb,
    divider: Rgb,
    accent: Rgb,
    on_accent: Rgb,
    off: Rgb,
    error: Rgb,
    thumb: Rgb,
}

impl Theme {
    fn now() -> Self {
        Self::new(slop_platform::windows::win::apps_dark())
    }

    fn new(dark: bool) -> Self {
        let (light_accent, dark_accent) = accents();
        if dark {
            Theme {
                dark,
                bg: (32, 32, 32),
                nav_hover: (45, 45, 45),
                nav_sel: (45, 45, 45),
                card: (43, 43, 43),
                card_border: (29, 29, 29),
                text: (255, 255, 255),
                text2: (206, 206, 206),
                ctrl: (55, 55, 55),
                ctrl_hover: (61, 61, 61),
                ctrl_border: (68, 68, 68),
                divider: (29, 29, 29),
                accent: dark_accent,
                on_accent: (0, 0, 0),
                off: (160, 160, 160),
                error: (255, 153, 164),
                thumb: (69, 69, 69),
            }
        } else {
            Theme {
                dark,
                bg: (243, 243, 243),
                nav_hover: (234, 234, 234),
                nav_sel: (234, 234, 234),
                card: (251, 251, 251),
                card_border: (229, 229, 229),
                text: (26, 26, 26),
                text2: (96, 96, 96),
                ctrl: (254, 254, 254),
                ctrl_hover: (249, 249, 249),
                ctrl_border: (214, 214, 214),
                divider: (234, 234, 234),
                accent: light_accent,
                on_accent: (255, 255, 255),
                off: (128, 128, 128),
                error: (196, 43, 28),
                thumb: (255, 255, 255),
            }
        }
    }
}

/// The system accent, as Windows 11 uses it on light and on dark
/// backgrounds (shades of the accent palette).
fn accents() -> (Rgb, Rgb) {
    let mut p = [0u8; 32];
    let mut n = 32u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(p.as_mut_ptr() as *mut _),
            Some(&mut n),
        )
        .is_ok()
    } && n >= 24;
    if !ok {
        return ((0, 95, 184), (96, 205, 255));
    }
    let at = |i: usize| (p[i * 4], p[i * 4 + 1], p[i * 4 + 2]);
    // Light 3, 2, 1, the accent, Dark 1, 2, 3.
    (at(4), at(1))
}

struct Fonts {
    title: HFONT,
    head: HFONT,
    body: HFONT,
    small: HFONT,
    icon: HFONT,
    icon_small: HFONT,
}

impl Fonts {
    fn new(s: f64) -> Self {
        let text = if font_file("SegUIVar.ttf") { "Segoe UI Variable Text" } else { "Segoe UI" };
        let display = if font_file("SegUIVar.ttf") { "Segoe UI Variable Display" } else { "Segoe UI" };
        let icons = if font_file("SegoeIcons.ttf") { "Segoe Fluent Icons" } else { "Segoe MDL2 Assets" };
        Fonts {
            title: font(display, 28.0 * s, FW_SEMIBOLD.0 as i32),
            head: font(text, 14.0 * s, FW_SEMIBOLD.0 as i32),
            body: font(text, 14.0 * s, FW_NORMAL.0 as i32),
            small: font(text, 12.0 * s, FW_NORMAL.0 as i32),
            icon: font(icons, 16.0 * s, FW_NORMAL.0 as i32),
            icon_small: font(icons, 12.0 * s, FW_NORMAL.0 as i32),
        }
    }

    fn get(&self, f: F) -> HFONT {
        match f {
            F::Title => self.title,
            F::Head => self.head,
            F::Body => self.body,
            F::Small => self.small,
            F::Icon => self.icon,
            F::IconSmall => self.icon_small,
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for f in [self.title, self.head, self.body, self.small, self.icon, self.icon_small] {
            unsafe {
                let _ = DeleteObject(f.into());
            }
        }
    }
}

fn font_file(name: &str) -> bool {
    let dir = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    std::path::Path::new(&dir).join("Fonts").join(name).is_file()
}

fn font(face: &str, px: f64, weight: i32) -> HFONT {
    let mut lf = LOGFONTW { lfHeight: -(px.round() as i32), lfWeight: weight, ..Default::default() };
    // CLEARTYPE_QUALITY
    lf.lfQuality = windows::Win32::Graphics::Gdi::FONT_QUALITY(5);
    for (d, c) in lf.lfFaceName.iter_mut().zip(face.encode_utf16()) {
        *d = c;
    }
    unsafe { CreateFontIndirectW(&lf) }
}

#[derive(Clone, Copy, PartialEq)]
enum F {
    Title,
    Head,
    Body,
    Small,
    Icon,
    IconSmall,
}

// ---------------------------------------------------------------- layout

/// A rect in DIPs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rct {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rct {
    fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rct { x, y, w, h }
    }
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    fn down(&self, dy: f64) -> Self {
        Rct { y: self.y + dy, ..*self }
    }
}

/// One drawing step.
enum El {
    Fill { r: Rct, rad: f64, c: Rgb },
    /// A ring `t` wide inside `r`.
    Ring { r: Rct, rad: f64, t: f64, c: Rgb },
    Text { r: Rct, s: String, f: F, c: Rgb, flags: DRAW_TEXT_FORMAT },
}

/// Lays out one page top-down, measuring text with `dc`.
struct Page<'a> {
    dc: HDC,
    fonts: &'a Fonts,
    s: f64,
    th: &'a Theme,
    hover: Option<&'a Hot>,
    x: f64,
    w: f64,
    y: f64,
    els: Vec<El>,
    hits: Vec<(Rct, Hot)>,
}

/// The control on the right of a row.
enum Ctl {
    None,
    Toggle(Tog, bool),
    Drop(Dd, String),
    Btn(Bt, String),
    Keys(Action, String, bool),
    Slider(f64),
    Color([f64; 3]),
    /// The preset mark colors, the current one ringed.
    Presets([f64; 3]),
}

impl<'a> Page<'a> {
    fn hovered(&self, h: &Hot) -> bool {
        self.hover == Some(h)
    }

    /// Width and height (DIPs) of `s` in `f`, wrapped at `w` (0: one line).
    fn measure(&self, s: &str, f: F, w: f64) -> (f64, f64) {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        let mut r = RECT { left: 0, top: 0, right: if w > 0.0 { (w * self.s) as i32 } else { 100_000 }, bottom: 0 };
        let flags = if w > 0.0 { DT_WORDBREAK } else { DT_SINGLELINE };
        unsafe {
            let old = SelectObject(self.dc, self.fonts.get(f).into());
            DrawTextW(self.dc, &mut v, &mut r, DT_CALCRECT | DT_NOPREFIX | flags);
            SelectObject(self.dc, old);
        }
        ((r.right - r.left) as f64 / self.s, (r.bottom - r.top) as f64 / self.s)
    }

    fn text(&mut self, r: Rct, s: &str, f: F, c: Rgb, flags: DRAW_TEXT_FORMAT) {
        self.els.push(El::Text { r, s: s.to_string(), f, c, flags });
    }

    /// A group's heading.
    fn heading(&mut self, s: &str) {
        if self.y > 0.0 {
            self.y += 22.0;
        }
        let r = Rct::new(self.x + 2.0, self.y, self.w, 20.0);
        self.text(r, s, F::Head, self.th.text, DT_SINGLELINE | DT_VCENTER);
        self.y += 28.0;
    }

    /// A paragraph of secondary text across the page.
    fn note(&mut self, s: &str) {
        let (_, h) = self.measure(s, F::Body, self.w - 4.0);
        let r = Rct::new(self.x + 2.0, self.y, self.w - 4.0, h);
        self.text(r, s, F::Body, self.th.text2, DT_WORDBREAK);
        self.y += h + 12.0;
    }

    fn card(&mut self, r: Rct) {
        self.els.push(El::Fill { r, rad: RADIUS, c: self.th.card_border });
        self.els.push(El::Fill { r: Rct::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0), rad: RADIUS - 1.0, c: self.th.card });
    }

    /// A setting: its name (and a line or two under it) on the left, its
    /// control on the right, on a card of its own.
    fn row(&mut self, title: &str, desc: &str, ctl: Ctl) {
        self.row_err(title, desc, None, ctl)
    }

    fn row_err(&mut self, title: &str, desc: &str, err: Option<&str>, ctl: Ctl) {
        let cw = self.ctl_width(&ctl);
        let tw = self.w - 32.0 - cw - if cw > 0.0 { 24.0 } else { 0.0 };
        let (_, th) = self.measure(title, F::Body, tw);
        let dh = if desc.is_empty() { 0.0 } else { self.measure(desc, F::Small, tw).1 };
        let eh = err.map_or(0.0, |e| self.measure(e, F::Small, tw).1);
        let text_h = th + if dh > 0.0 { 2.0 + dh } else { 0.0 } + if eh > 0.0 { 2.0 + eh } else { 0.0 };
        let h = (text_h + 26.0).max(if desc.is_empty() { 52.0 } else { 64.0 }).max(CTRL_H + 20.0);
        let card = Rct::new(self.x, self.y, self.w, h);
        self.card(card);
        let mut ty = self.y + (h - text_h) / 2.0;
        self.text(Rct::new(self.x + 16.0, ty, tw, th), title, F::Body, self.th.text, DT_WORDBREAK);
        ty += th + 2.0;
        if dh > 0.0 {
            self.text(Rct::new(self.x + 16.0, ty, tw, dh), desc, F::Small, self.th.text2, DT_WORDBREAK);
            ty += dh + 2.0;
        }
        if let Some(e) = err {
            self.text(Rct::new(self.x + 16.0, ty, tw, eh), e, F::Small, self.th.error, DT_WORDBREAK);
        }
        let cx = self.x + self.w - 16.0 - cw;
        self.control(cx, self.y + h / 2.0, cw, ctl);
        self.y += h + 4.0;
    }

    fn ctl_width(&self, ctl: &Ctl) -> f64 {
        match ctl {
            Ctl::None => 0.0,
            Ctl::Toggle(..) => 80.0,
            Ctl::Drop(_, s) => (self.measure(s, F::Body, 0.0).0 + 60.0).clamp(200.0, 360.0),
            Ctl::Btn(_, s) => self.button_width(s),
            Ctl::Keys(..) => 200.0,
            Ctl::Slider(_) => 260.0,
            Ctl::Color(_) => 40.0 + 8.0 + self.button_width("Reset Color"),
            Ctl::Presets(_) => slop_platform::MARK_PRESETS.len() as f64 * (PRESET + PRESET_GAP) - PRESET_GAP,
        }
    }

    fn button_width(&self, s: &str) -> f64 {
        (self.measure(s, F::Body, 0.0).0 + 32.0).max(96.0)
    }

    /// Draw `ctl` `w` wide at `x`, centered on `cy`.
    fn control(&mut self, x: f64, cy: f64, w: f64, ctl: Ctl) {
        let th = *self.th;
        match ctl {
            Ctl::None => {}
            Ctl::Toggle(t, on) => {
                let r = Rct::new(x + w - 40.0, cy - 10.0, 40.0, 20.0);
                let hot = Hot::Toggle(t);
                let hov = self.hovered(&hot);
                let label = if on { "On" } else { "Off" };
                self.text(Rct::new(x, cy - 10.0, w - 52.0, 20.0), label, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | windows::Win32::Graphics::Gdi::DT_RIGHT);
                let knob = if hov { 14.0 } else { 12.0 };
                if on {
                    self.els.push(El::Fill { r, rad: 10.0, c: th.accent });
                    let kx = r.x + r.w - 10.0 - knob / 2.0 - (10.0 - knob / 2.0) + 0.0;
                    let kx = kx.min(r.x + r.w - 4.0 - knob);
                    self.els.push(El::Fill { r: Rct::new(kx, cy - knob / 2.0, knob, knob), rad: knob / 2.0, c: th.on_accent });
                } else {
                    if hov {
                        self.els.push(El::Fill { r, rad: 10.0, c: th.ctrl_hover });
                    }
                    self.els.push(El::Ring { r, rad: 10.0, t: 1.0, c: th.off });
                    let kx = r.x + 4.0 + (12.0 - knob) / 2.0;
                    self.els.push(El::Fill { r: Rct::new(kx, cy - knob / 2.0, knob, knob), rad: knob / 2.0, c: th.off });
                }
                // The label clicks too.
                self.hits.push((Rct::new(x, cy - 16.0, w, 32.0), hot));
            }
            Ctl::Drop(d, label) => {
                let r = Rct::new(x, cy - CTRL_H / 2.0, w, CTRL_H);
                let hot = Hot::Drop(d);
                self.button_face(r, &hot);
                self.text(Rct::new(r.x + 12.0, r.y, r.w - 44.0, r.h), &label, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
                self.text(Rct::new(r.x + r.w - 32.0, r.y, 20.0, r.h), &CHEVRON_DOWN.to_string(), F::IconSmall, th.text2, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                self.hits.push((r, hot));
            }
            Ctl::Btn(b, label) => {
                let r = Rct::new(x, cy - CTRL_H / 2.0, w, CTRL_H);
                let hot = Hot::Btn(b);
                self.button_face(r, &hot);
                self.text(r, &label, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                self.hits.push((r, hot));
            }
            Ctl::Keys(a, label, recording) => {
                let r = Rct::new(x, cy - CTRL_H / 2.0, w, CTRL_H);
                let hot = Hot::Keys(a);
                self.button_face(r, &hot);
                if recording {
                    self.els.push(El::Ring { r, rad: 4.0, t: 2.0, c: th.accent });
                    self.text(r, "Press the new keys\u{2026}", F::Body, th.text2, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                } else {
                    self.text(r, &label, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
                self.hits.push((r, hot));
            }
            Ctl::Slider(v) => {
                let label = format!("{} px", fmt_half(v));
                self.text(Rct::new(x, cy - 10.0, 56.0, 20.0), &label, F::Body, th.text2, DT_SINGLELINE | DT_VCENTER);
                let track = Rct::new(x + 70.0, cy - 2.0, w - 70.0, 4.0);
                let t = ((v - 1.0) / 3.0).clamp(0.0, 1.0);
                let tx = track.x + 10.0 + t * (track.w - 20.0);
                self.els.push(El::Fill { r: track, rad: 2.0, c: th.off });
                self.els.push(El::Fill { r: Rct::new(track.x, track.y, tx - track.x, 4.0), rad: 2.0, c: th.accent });
                let hot = Hot::Slider;
                let hov = self.hovered(&hot);
                self.els.push(El::Fill { r: Rct::new(tx - 10.0, cy - 10.0, 20.0, 20.0), rad: 10.0, c: th.ctrl_border });
                self.els.push(El::Fill { r: Rct::new(tx - 9.0, cy - 9.0, 18.0, 18.0), rad: 9.0, c: th.thumb });
                let inner = if hov { 14.0 } else { 10.0 };
                self.els.push(El::Fill { r: Rct::new(tx - inner / 2.0, cy - inner / 2.0, inner, inner), rad: inner / 2.0, c: th.accent });
                self.hits.push((Rct::new(track.x, cy - 14.0, track.w, 28.0), hot));
            }
            Ctl::Color(c) => {
                let sw = Rct::new(x, cy - 16.0, 40.0, 32.0);
                let hot = Hot::Swatch;
                self.button_face(sw, &hot);
                let rgb = to_rgb(c, th.dark);
                self.els.push(El::Fill { r: Rct::new(sw.x + 5.0, sw.y + 5.0, 30.0, 22.0), rad: 3.0, c: rgb });
                self.hits.push((sw, hot));
                let bw = self.button_width("Reset Color");
                self.control(x + 48.0, cy, bw, Ctl::Btn(Bt::ResetColor, "Reset Color".into()));
            }
            Ctl::Presets(cur) => {
                for (i, (_, c)) in slop_platform::MARK_PRESETS.iter().enumerate() {
                    let rgb = slop_platform::preset_rgb(*c);
                    let on_ = cur.iter().zip(rgb).all(|(a, b)| (a - b).abs() < 0.005);
                    let r = Rct::new(x + i as f64 * (PRESET + PRESET_GAP), cy - PRESET / 2.0, PRESET, PRESET);
                    let hot = Hot::Preset(i);
                    if on_ || self.hovered(&hot) {
                        let ring = Rct::new(r.x - 3.0, r.y - 3.0, r.w + 6.0, r.h + 6.0);
                        let c = if on_ { th.text } else { th.ctrl_border };
                        self.els.push(El::Ring { r: ring, rad: ring.w / 2.0, t: 2.0, c });
                    }
                    self.els.push(El::Fill { r, rad: PRESET / 2.0, c: (c[0], c[1], c[2]) });
                    self.hits.push((r, hot));
                }
            }
        }
    }

    /// A Windows 11 button's face: fill, hover and a border.
    fn button_face(&mut self, r: Rct, hot: &Hot) {
        let th = *self.th;
        let fill = if self.hovered(hot) { th.ctrl_hover } else { th.ctrl };
        self.els.push(El::Fill { r, rad: 4.0, c: th.ctrl_border });
        self.els.push(El::Fill { r: Rct::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0), rad: 3.0, c: fill });
    }

    /// A row of buttons on the page, under the cards.
    fn buttons(&mut self, items: &[(Bt, &str)]) {
        let mut x = self.x;
        for (b, s) in items {
            let w = self.button_width(s);
            self.control(x, self.y + CTRL_H / 2.0, w, Ctl::Btn(b.clone(), s.to_string()));
            x += w + 8.0;
        }
        self.y += CTRL_H + 12.0;
    }

    /// A check box with its label at (x, y).
    fn check(&mut self, x: f64, y: f64, w: f64, label: &str, on: bool, ck: Ck) {
        let th = *self.th;
        let hot = Hot::Check(ck);
        let hov = self.hovered(&hot);
        let b = Rct::new(x, y + 6.0, 20.0, 20.0);
        if on {
            self.els.push(El::Fill { r: b, rad: 4.0, c: th.accent });
            self.text(b, &CHECK.to_string(), F::IconSmall, th.on_accent, DT_SINGLELINE | DT_VCENTER | DT_CENTER);
        } else {
            self.els.push(El::Fill { r: b, rad: 4.0, c: th.off });
            let fill = if hov { th.ctrl_hover } else { th.ctrl };
            self.els.push(El::Fill { r: Rct::new(b.x + 1.0, b.y + 1.0, 18.0, 18.0), rad: 3.0, c: fill });
        }
        self.text(Rct::new(x + 30.0, y, w - 30.0, 32.0), label, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        let lw = self.measure(label, F::Body, 0.0).0.min(w - 30.0);
        self.hits.push((Rct::new(x, y, 30.0 + lw + 4.0, 32.0), hot));
    }
}

fn fmt_half(v: f64) -> String {
    if (v - v.round()).abs() < 0.01 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

/// A picked phrase color as drawn: the model's purple follows dark mode.
fn to_rgb(c: [f64; 3], dark: bool) -> Rgb {
    let p = slop_platform::MODEL_RGB;
    let c = if (c[0] - p.0).abs() < 0.005 && (c[1] - p.1).abs() < 0.005 && (c[2] - p.2).abs() < 0.005 {
        slop_platform::model_rgb(dark)
    } else {
        (c[0], c[1], c[2])
    };
    let b = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    (b(c.0), b(c.1), b(c.2))
}

// ---------------------------------------------------------------- pages

/// "Show from" choices for the draft chip, as on the Mac.
const DRAFT_WORDS: [usize; 6] = [5, 8, 12, 15, 20, 30];

fn general(p: &mut Page, v: &View, recording: Option<Action>) {
    let pr = &v.prefs;
    p.heading("Tells");
    p.row("Pause Tells", "No underlines anywhere until you turn this off.", Ctl::Toggle(Tog::Paused, v.paused));
    p.row(
        "Pause during calls",
        "While any app is using a microphone.",
        Ctl::Toggle(Tog::Calls, pr.pause_in_calls),
    );
    p.row(
        "Color the robot by verdict",
        "The tray robot turns purple while something reads as AI-written. Off: it stays plain.",
        Ctl::Toggle(Tog::Robot, pr.robot_color),
    );
    let sens = match pr.sensitivity() {
        Sensitivity::Low => "Low",
        Sensitivity::Normal => "Normal",
        Sensitivity::High => "High",
    };
    p.row(
        "Sensitivity",
        "Low flags only the clearest cases; High also flags milder ones.",
        Ctl::Drop(Dd::Sensitivity, sens.into()),
    );

    p.heading("Keyboard shortcuts");
    let (all, app) = pr.shortcuts();
    for (name, desc, a, sc) in [
        ("Pause everywhere", "Pause or resume Tells in every app.", Action::PauseAll, all),
        ("Pause in front app", "Remembered for that app.", Action::PauseApp, app),
    ] {
        let err = v.errors.iter().find(|(x, _)| *x == a).map(|(_, e)| e.as_str());
        let label = sc.map_or("None".to_string(), |s| s.label());
        p.row_err(name, desc, err, Ctl::Keys(a, label, recording == Some(a)));
    }
    p.y += 4.0;
    p.note(
        "Click a shortcut, then press the new keys: Ctrl, Alt or the Windows key with a letter, \
         digit or F-key. Backspace turns it off; Esc keeps the old one.",
    );
    p.buttons(&[(Bt::RestoreKeys, "Restore Defaults")]);

    p.heading("Check my drafts");
    p.row(
        "Draft chip",
        "Show the chip on the text box you're typing in.",
        Ctl::Toggle(Tog::Drafts, pr.drafts),
    );
    let i = DRAFT_WORDS.iter().position(|&w| w >= pr.draft_min_words).unwrap_or(1);
    p.row(
        "Show from",
        "The chip appears once the draft is this long.",
        Ctl::Drop(Dd::DraftWords, format!("{} words", DRAFT_WORDS[i.min(DRAFT_WORDS.len() - 1)])),
    );
    p.row(
        "Also show it when the draft reads clean",
        "An aqua dot (\u{201c}Reads as yours\u{201d}) while nothing in it reads as AI.",
        Ctl::Toggle(Tog::DraftClean, pr.draft_show_clean),
    );

    p.heading("Chrome");
    let (status, btn) = if v.chrome {
        ("Connected. Tells underlines Chrome pages through it.", "Set Up Again\u{2026}")
    } else {
        ("Not connected. Tells reads Chrome itself until it is.", "Set Up\u{2026}")
    };
    p.row("Chrome extension", status, Ctl::Btn(Bt::Chrome, btn.into()));
}

fn apps(p: &mut Page, v: &View) {
    p.note(
        "How Tells reads each app, and whether it's paused there. Automatic reads through UI \
         Automation, or by screenshot when an app has no readable text. Choices apply to the whole app.",
    );
    p.heading("Apps Tells has seen");
    if v.apps.is_empty() {
        p.note("Apps show up here once they've been in front while Tells runs.");
        return;
    }
    let th = *p.th;
    let (x, w) = (p.x, p.w);
    let row_h = 52.0;
    let head_h = 36.0;
    let h = head_h + row_h * v.apps.len() as f64;
    p.card(Rct::new(x, p.y, w, h));
    let reset_w = p.button_width("Reset");
    let cols = [x + 16.0, x + w - 16.0 - reset_w - 16.0 - 110.0 - 16.0 - 200.0];
    let mode_x = cols[1];
    let pause_x = mode_x + 200.0 + 16.0;
    let reset_x = x + w - 16.0 - reset_w;
    for (cx, s) in [(cols[0], "App"), (mode_x, "Read by"), (pause_x, "Tells")] {
        p.text(Rct::new(cx, p.y, 200.0, head_h), s, F::Small, th.text2, DT_SINGLELINE | DT_VCENTER);
    }
    let mut y = p.y + head_h;
    for a in &v.apps {
        p.els.push(El::Fill { r: Rct::new(x + 1.0, y, w - 2.0, 1.0), rad: 0.0, c: th.divider });
        let cy = y + row_h / 2.0;
        p.text(Rct::new(cols[0], y, mode_x - cols[0] - 16.0, row_h), &a.name, F::Body, th.text, DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS);
        let mode = match a.mode {
            None => "Automatic",
            Some(false) => "UI Automation",
            Some(true) => "Screenshot",
        };
        p.control(mode_x, cy, 200.0, Ctl::Drop(Dd::AppMode(a.id.clone()), mode.into()));
        p.check(pause_x, cy - 16.0, 110.0, "Paused", a.paused, Ck::AppPaused(a.id.clone()));
        p.control(reset_x, cy, reset_w, Ctl::Btn(Bt::AppReset(a.id.clone()), "Reset".into()));
        y += row_h;
    }
    p.y = y + 4.0;
}

fn models(p: &mut Page, v: &View) {
    let Some(m) = &v.models else {
        p.note("No models folder yet.");
        return;
    };
    p.heading("In use");
    let slide = m.slides.get(m.slide).map_or("None".to_string(), |s| s.1.clone());
    p.row("Slides", "Decks in PowerPoint and Google Slides, scored as a whole.", Ctl::Drop(Dd::Slide, slide));
    let other = match m.others.get(m.other) {
        Some(s) => s.1.clone(),
        None if m.other == m.others.len() => "Same as slides".into(),
        None => "None".into(),
    };
    p.row("Other apps", "Chat, mail, documents and web pages.", Ctl::Drop(Dd::Other, other));
    p.y += 4.0;
    p.buttons(&[(Bt::ShowModels, "Show Models Folder"), (Bt::RefreshModels, "Refresh")]);

    p.heading("Installed versions");
    p.note(
        "New versions are added as new folders; older ones stay selectable. False alarms: the \
         share of held-out human writing each version flags at Low, Normal and High sensitivity.",
    );
    if m.versions.is_empty() {
        p.note("No versions in the models folder yet.");
    }
    for (title, line) in &m.versions {
        p.row(title, line, Ctl::None);
    }
}

fn marks(p: &mut Page, v: &View) {
    let pr = &v.prefs;
    p.heading("Marks");
    p.row("Color", "One color for every mark: the model's flags and the phrase lines.", Ctl::Color(pr.colors[2]));
    p.row("Presets", "Purple, blue, teal, green, orange or pink.", Ctl::Presets(pr.colors[2]));
    let style = match pr.look().style {
        slop_platform::MarkStyle::Underline => "Underline",
        slop_platform::MarkStyle::LeftBar => "Bar on the left",
    };
    p.row(
        "Style",
        "How the model flags a paragraph: a line under its text, or a bar beside it.",
        Ctl::Drop(Dd::MarkStyle, style.into()),
    );
    p.note(
        "Underline: a solid line under text that\u{2019}s likely AI, dotted when possibly. Bar on the left: \
         the same flag as a bar beside the paragraph. Either way, strong phrases get a wavy underline and \
         medium ones a dotted one, in the same color. Google Chrome follows these too.",
    );
    p.heading("Why card");
    p.row(
        "Show the card when the pointer rests on a mark",
        "Off: click a mark or its bar to see why it was flagged. Google Chrome follows this too.",
        Ctl::Toggle(Tog::Hover, pr.hover_cards),
    );
    p.heading("Underlines");
    p.row("Thickness", "Of the phrase underlines, at 100% scaling.", Ctl::Slider(pr.thickness));
    p.heading("Whole paragraphs");
    p.row(
        "Mark paragraphs and messages the model flags",
        "Off: only phrases are marked.",
        Ctl::Toggle(Tog::Bars, pr.bars),
    );
}

fn rules(p: &mut Page, v: &View) {
    p.note(
        "Phrase rules, from your rules file. Turning one off writes \u{201c}enabled = false\u{201d} \
         to it; everything else in the file stays as you wrote it.",
    );
    p.buttons(&[(Bt::OpenRules, "Open Rules File"), (Bt::ResetRules, "Reset to Bundled\u{2026}")]);
    let th = *p.th;
    for (cat, rows) in &v.rules {
        p.heading(cat);
        let line = 36.0;
        let h = 8.0 + line * rows.len() as f64 + 8.0;
        let (x, w) = (p.x, p.w);
        p.card(Rct::new(x, p.y, w, h));
        let mut y = p.y + 8.0;
        for r in rows {
            let label = format!("{}  ({})", r.name, r.severity);
            p.check(x + 16.0, y + 2.0, w - 32.0, &label, r.enabled, Ck::Rule(r.id.clone()));
            y += line;
        }
        let _ = th;
        p.y += h + 4.0;
    }
}

fn privacy(p: &mut Page) {
    p.heading("What Tells reads and keeps");
    for s in [
        "Tells reads the text of the front window through UI Automation, or from one screenshot of \
         that window when an app needs it. Everything runs on this PC: no text is sent anywhere, and \
         the Chrome extension only talks to the Tells app on this PC.",
        "Text is held in memory for one scan and then dropped. The hover card and draft chip keep \
         a few quoted words of what they show while they're on screen.",
        "The log holds counts, rule ids, app ids and timings, never text. Settings keep your choices \
         and the ids and names of apps you've used Tells with.",
        "Password fields are never read.",
    ] {
        p.note(s);
    }
    p.buttons(&[(Bt::OpenLog, "Open Log"), (Bt::ClearLog, "Clear Log"), (Bt::ShowFolder, "Show Settings Folder")]);
}

// ---------------------------------------------------------------- paint

struct Paint<'a> {
    view: &'a View,
    th: &'a Theme,
    section: usize,
    scroll: f64,
    hover: Option<&'a Hot>,
    recording: Option<Action>,
}

/// Lay out and (with a target) draw the window at `s` (pixels per DIP),
/// `w` x `h` pixels. Returns the interactive rects (client DIPs) and the
/// page's height (DIPs).
unsafe fn render(target: Option<(HDC, &mut [u8])>, fonts: &Fonts, s: f64, w: i32, h: i32, st: &Paint) -> (Vec<(Rct, Hot)>, f64) {
    let th = st.th;
    let (cw, ch) = (w as f64 / s, h as f64 / s);
    let measure_dc = CreateCompatibleDC(None);
    let page_x = NAV + PAD;
    let page_w = (cw - page_x - PAD).clamp(200.0, PAGE_MAX);
    let mut p = Page {
        dc: measure_dc,
        fonts,
        s,
        th,
        hover: st.hover,
        x: page_x,
        w: page_w,
        y: 0.0,
        els: Vec::new(),
        hits: Vec::new(),
    };
    match st.section {
        0 => general(&mut p, st.view, st.recording),
        1 => apps(&mut p, st.view),
        2 => models(&mut p, st.view),
        3 => marks(&mut p, st.view),
        4 => rules(&mut p, st.view),
        _ => privacy(&mut p),
    }
    let page_h = p.y + PAD;
    let _ = DeleteDC(measure_dc);
    let view_h = (ch - TITLE_H).max(0.0);
    let scroll = st.scroll.clamp(0.0, (page_h - view_h).max(0.0));
    // Page content sits below the title and moves with the scroll.
    let dy = TITLE_H - scroll;
    let viewport = Rct::new(NAV, TITLE_H, cw - NAV, view_h);
    let mut hits: Vec<(Rct, Hot)> = p
        .hits
        .drain(..)
        .filter_map(|(r, hot)| {
            let r = r.down(dy);
            // Only the visible part of the page clicks.
            (r.y + r.h > viewport.y && r.y < viewport.y + viewport.h).then_some((r, hot))
        })
        .collect();
    let page_els = std::mem::take(&mut p.els);

    // Fixed parts: the sections and the page's title.
    let mut fixed: Vec<El> = Vec::new();
    let nav_x = 8.0;
    let mut y = 64.0;
    for (i, (title, glyph)) in SECTIONS.iter().enumerate() {
        let r = Rct::new(nav_x, y, NAV - 2.0 * nav_x, 36.0);
        let hot = Hot::Nav(i);
        let sel = i == st.section;
        if sel {
            fixed.push(El::Fill { r, rad: 4.0, c: th.nav_sel });
            fixed.push(El::Fill { r: Rct::new(r.x, r.y + 10.0, 3.0, 16.0), rad: 1.5, c: th.accent });
        } else if st.hover == Some(&hot) {
            fixed.push(El::Fill { r, rad: 4.0, c: th.nav_hover });
        }
        fixed.push(El::Text { r: Rct::new(r.x + 16.0, r.y, 20.0, r.h), s: glyph.to_string(), f: F::Icon, c: th.text, flags: DT_SINGLELINE | DT_VCENTER | DT_CENTER });
        fixed.push(El::Text { r: Rct::new(r.x + 52.0, r.y, r.w - 60.0, r.h), s: title.to_string(), f: F::Body, c: th.text, flags: DT_SINGLELINE | DT_VCENTER });
        hits.push((r, hot));
        y += 40.0;
    }
    fixed.push(El::Text { r: Rct::new(nav_x + 16.0, 14.0, NAV - 32.0, 36.0), s: "Tells".into(), f: F::Head, c: th.text, flags: DT_SINGLELINE | DT_VCENTER });
    let (title, _) = SECTIONS[st.section.min(SECTIONS.len() - 1)];
    fixed.push(El::Text { r: Rct::new(page_x, 18.0, page_w, 44.0), s: title.into(), f: F::Title, c: th.text, flags: DT_SINGLELINE | DT_VCENTER });

    // The scroll bar, when the page is taller than the window.
    let mut bar: Vec<El> = Vec::new();
    if page_h > view_h + 0.5 && view_h > 40.0 {
        let track = Rct::new(cw - 12.0, TITLE_H + 4.0, 8.0, view_h - 8.0);
        let thumb_h = (track.h * view_h / page_h).max(32.0);
        let ty = track.y + (track.h - thumb_h) * scroll / (page_h - view_h);
        let wide = st.hover == Some(&Hot::Scroll);
        let bw = if wide { 6.0 } else { 3.0 };
        bar.push(El::Fill { r: Rct::new(track.x + 8.0 - bw - 1.0, ty, bw, thumb_h), rad: bw / 2.0, c: th.off });
        hits.insert(0, (track, Hot::Scroll));
    }

    if let Some((dc, px)) = target {
        let mut cv = Canvas { px, w, h, clip: (0, 0, w, h) };
        cv.fill(0, 0, w, h, th.bg);
        let vclip = (
            (viewport.x * s) as i32,
            (viewport.y * s) as i32,
            ((viewport.x + viewport.w) * s).ceil() as i32,
            ((viewport.y + viewport.h) * s).ceil() as i32,
        );
        cv.clip = vclip;
        draw_shapes(&mut cv, &page_els, s, dy);
        cv.clip = (0, 0, w, h);
        draw_shapes(&mut cv, &fixed, s, 0.0);
        let _ = GdiFlush();
        SetBkMode(dc, TRANSPARENT);
        let _ = IntersectClipRect(dc, vclip.0, vclip.1, vclip.2, vclip.3);
        draw_texts(dc, fonts, &page_els, s, dy);
        let _ = SelectClipRgn(dc, None);
        draw_texts(dc, fonts, &fixed, s, 0.0);
        let _ = GdiFlush();
        let mut cv = Canvas { px: cv.px, w, h, clip: (0, 0, w, h) };
        draw_shapes(&mut cv, &bar, s, 0.0);
    }
    (hits, page_h)
}

unsafe fn draw_texts(dc: HDC, fonts: &Fonts, els: &[El], s: f64, dy: f64) {
    for e in els {
        if let El::Text { r, s: t, f, c, flags } = e {
            let mut v: Vec<u16> = t.encode_utf16().collect();
            let mut rc = RECT {
                left: (r.x * s).round() as i32,
                top: ((r.y + dy) * s).round() as i32,
                right: ((r.x + r.w) * s).round() as i32,
                bottom: ((r.y + dy + r.h) * s).round() as i32,
            };
            let old = SelectObject(dc, fonts.get(*f).into());
            SetTextColor(dc, COLORREF(c.0 as u32 | (c.1 as u32) << 8 | (c.2 as u32) << 16));
            DrawTextW(dc, &mut v, &mut rc, *flags | DT_NOPREFIX | DT_LEFT);
            SelectObject(dc, old);
        }
    }
}

fn draw_shapes(cv: &mut Canvas, els: &[El], s: f64, dy: f64) {
    for e in els {
        match e {
            El::Fill { r, rad, c } => cv.rrect(r.x * s, (r.y + dy) * s, r.w * s, r.h * s, rad * s, None, *c),
            El::Ring { r, rad, t, c } => cv.rrect(r.x * s, (r.y + dy) * s, r.w * s, r.h * s, rad * s, Some(t * s), *c),
            El::Text { .. } => {}
        }
    }
}

/// A 32-bit top-down bitmap, BGRA.
struct Canvas<'a> {
    px: &'a mut [u8],
    w: i32,
    h: i32,
    /// x0, y0, x1, y1 (pixels).
    clip: (i32, i32, i32, i32),
}

impl Canvas<'_> {
    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Rgb) {
        for y in y0.max(0)..y1.min(self.h) {
            for x in x0.max(0)..x1.min(self.w) {
                let i = ((y * self.w + x) * 4) as usize;
                self.px[i..i + 4].copy_from_slice(&[c.2, c.1, c.0, 255]);
            }
        }
    }

    /// A rounded rect, filled or (with `ring`) a ring that wide inside it,
    /// anti-aliased.
    #[allow(clippy::too_many_arguments)]
    fn rrect(&mut self, x: f64, y: f64, w: f64, h: f64, rad: f64, ring: Option<f64>, c: Rgb) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let rad = rad.min(w / 2.0).min(h / 2.0).max(0.0);
        let (cx, cy, hx, hy) = (x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0);
        let (x0, y0) = ((x.floor() as i32).max(self.clip.0), (y.floor() as i32).max(self.clip.1));
        let (x1, y1) = (((x + w).ceil() as i32).min(self.clip.2).min(self.w), ((y + h).ceil() as i32).min(self.clip.3).min(self.h));
        for py in y0.max(0)..y1 {
            for px_ in x0.max(0)..x1 {
                // Signed distance from the pixel's center to the shape's edge.
                let qx = ((px_ as f64 + 0.5) - cx).abs() - (hx - rad);
                let qy = ((py as f64 + 0.5) - cy).abs() - (hy - rad);
                let d = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - rad;
                let mut a = (0.5 - d).clamp(0.0, 1.0);
                if let Some(t) = ring {
                    a -= (0.5 - (d + t)).clamp(0.0, 1.0);
                }
                if a <= 0.0 {
                    continue;
                }
                let i = ((py * self.w + px_) * 4) as usize;
                let mix = |d: u8, s: u8| (d as f64 + (s as f64 - d as f64) * a).round() as u8;
                self.px[i] = mix(self.px[i], c.2);
                self.px[i + 1] = mix(self.px[i + 1], c.1);
                self.px[i + 2] = mix(self.px[i + 2], c.0);
                self.px[i + 3] = 255;
            }
        }
    }
}

unsafe fn dib(dc: HDC, w: i32, h: i32) -> Option<(HBITMAP, *mut u8)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    (!bits.is_null()).then_some((bmp, bits as *mut u8))
}

unsafe fn paint(h: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let wdc = BeginPaint(h, &mut ps);
    let mut rc = RECT::default();
    let _ = GetClientRect(h, &mut rc);
    let (w, hh) = (rc.right.max(1), rc.bottom.max(1));
    let s = GetDpiForWindow(h).max(96) as f64 / 96.0;
    let th = Theme::now();
    let fonts = Fonts::new(s);
    let dc = CreateCompatibleDC(Some(wdc));
    if let Some((bmp, bits)) = dib(dc, w, hh) {
        let old: HGDIOBJ = SelectObject(dc, bmp.into());
        let px = std::slice::from_raw_parts_mut(bits, (w * hh * 4) as usize);
        let out = WIN.with(|cell| {
            let g = cell.borrow();
            let win = g.as_ref()?;
            let st = Paint {
                view: &win.view,
                th: &th,
                section: win.section,
                scroll: win.scroll,
                hover: win.drag.as_ref().map(|d| &d.0).or(win.hover.as_ref()),
                recording: win.recording,
            };
            Some(render(Some((dc, px)), &fonts, s, w, hh, &st))
        });
        if let Some((hits, page_h)) = out {
            with_win(|win| {
                win.hits = hits;
                win.page_h = page_h;
                let view_h = (hh as f64 / s - TITLE_H).max(0.0);
                win.scroll = win.scroll.clamp(0.0, (page_h - view_h).max(0.0));
            });
        }
        let _ = BitBlt(wdc, 0, 0, w, hh, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
    }
    let _ = DeleteDC(dc);
    let _ = EndPaint(h, &ps);
}

// ---------------------------------------------------------------- input

fn scale(h: HWND) -> f64 {
    unsafe { GetDpiForWindow(h).max(96) as f64 / 96.0 }
}

/// The client point (DIPs) of a mouse message.
fn point(h: HWND, lp: LPARAM) -> (f64, f64) {
    let s = scale(h);
    let x = (lp.0 & 0xFFFF) as i16 as f64;
    let y = ((lp.0 >> 16) & 0xFFFF) as i16 as f64;
    (x / s, y / s)
}

fn hit_at(x: f64, y: f64) -> Option<Hot> {
    with_win(|w| w.hits.iter().find(|(r, _)| r.contains(x, y)).map(|(_, h)| h.clone())).flatten()
}

fn view_h(h: HWND) -> f64 {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(h, &mut rc);
    }
    (rc.bottom as f64 / scale(h) - TITLE_H).max(0.0)
}

fn scroll_by(h: HWND, d: f64) {
    let vh = view_h(h);
    with_win(|w| {
        let max = (w.page_h - vh).max(0.0);
        w.scroll = (w.scroll + d).clamp(0.0, max);
    });
    repaint();
}

/// The thickness for a slider position.
fn slider_value(x: f64) -> Option<f64> {
    let r = with_win(|w| w.hits.iter().find(|(_, h)| *h == Hot::Slider).map(|(r, _)| *r)).flatten()?;
    let t = ((x - r.x - 10.0) / (r.w - 20.0)).clamp(0.0, 1.0);
    Some(((1.0 + t * 3.0) * 2.0).round() / 2.0)
}

fn set_thickness(v: f64) {
    let same = with_win(|w| (w.view.prefs.thickness - v).abs() < 0.01).unwrap_or(true);
    if same {
        return;
    }
    with_win(|w| w.view.prefs.thickness = v);
    ui::with_state(|u| {
        let p = ui::prefs_of(u);
        ui::set_mark_style(u, v, p.colors, p.bars)
    });
    repaint();
}

/// Stop recording a shortcut, keeping the old one.
fn stop_recording() {
    if with_win(|w| w.recording.take()).flatten().is_some() {
        ui::with_state(|u| ui::hold_shortcuts(u, false));
        repaint();
    }
}

fn finish_recording(a: Action, sc: Option<Shortcut>) {
    with_win(|w| w.recording = None);
    ui::with_state(|u| ui::set_shortcut(u, a, sc));
    reload();
}

/// A key while a shortcut is being recorded. True: handled.
fn record_key(vk: u32) -> bool {
    let Some(a) = with_win(|w| w.recording).flatten() else { return false };
    let down = |k: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    match vk {
        v if v == VK_ESCAPE.0 as u32 => stop_recording(),
        v if v == VK_BACK.0 as u32 || v == VK_DELETE.0 as u32 => finish_recording(a, None),
        // Modifiers alone: wait for the key.
        0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5 => {}
        _ => {
            let sc = shortcuts::from_vk(vk).map(|key| Shortcut {
                ctrl: down(VK_CONTROL),
                alt: down(VK_MENU),
                shift: down(VK_SHIFT),
                cmd: down(VK_LWIN) || down(VK_RWIN),
                key,
            });
            match sc.filter(|s| s.usable()) {
                Some(s) => finish_recording(a, Some(s)),
                // Not a key shortcuts can use: keep listening.
                None => {}
            }
        }
    }
    true
}

/// A click on `hot`.
fn click(h: HWND, hot: Hot, x: f64) {
    if !matches!(hot, Hot::Keys(_)) {
        stop_recording();
    }
    match hot {
        Hot::Nav(i) => {
            with_win(|w| {
                if w.section != i {
                    w.section = i;
                    w.scroll = 0.0;
                }
            });
            reload();
        }
        Hot::Toggle(t) => {
            let Some(v) = with_win(|w| match t {
                Tog::Paused => w.view.paused,
                Tog::Calls => w.view.prefs.pause_in_calls,
                Tog::Robot => w.view.prefs.robot_color,
                Tog::Bars => w.view.prefs.bars,
                Tog::Drafts => w.view.prefs.drafts,
                Tog::DraftClean => w.view.prefs.draft_show_clean,
                Tog::Hover => w.view.prefs.hover_cards,
            }) else {
                return;
            };
            let on = !v;
            ui::with_state(|u| match t {
                Tog::Paused => ui::set_paused(u, on),
                Tog::Calls => ui::set_pause_in_calls(u, on),
                Tog::Robot => ui::set_robot_color(u, on),
                Tog::Drafts => ui::set_drafts(u, on),
                Tog::DraftClean => {
                    let min = ui::prefs_of(u).draft_min_words;
                    ui::set_draft_options(u, min, on)
                }
                Tog::Hover => ui::set_hover_cards(u, on),
                Tog::Bars => {
                    let p = ui::prefs_of(u);
                    ui::set_mark_style(u, p.thickness, p.colors, on)
                }
            });
            reload();
        }
        Hot::Drop(d) => drop_down(h, d),
        Hot::Btn(b) => button(h, b),
        Hot::Check(c) => {
            match c {
                Ck::AppPaused(id) => {
                    let on = with_win(|w| w.view.apps.iter().find(|a| a.id == id).is_some_and(|a| a.paused)).unwrap_or(false);
                    ui::with_state(|u| ui::set_app_hidden(u, id.clone(), !on));
                    // The worker saves it; show it now.
                    with_win(|w| {
                        if let Some(a) = w.view.apps.iter_mut().find(|a| a.id == id) {
                            a.paused = !on;
                        }
                    });
                    repaint();
                }
                Ck::Rule(id) => {
                    let on = with_win(|w| {
                        w.view.rules.iter().flat_map(|(_, r)| r.iter()).find(|r| r.id == id).is_some_and(|r| r.enabled)
                    })
                    .unwrap_or(true);
                    if let Err(e) = rules_file::set_rule_enabled(&id, !on) {
                        tlog!("rule {id}: {e}");
                    }
                    ui::rules_changed();
                    reload();
                }
            }
        }
        Hot::Keys(a) => {
            let was = with_win(|w| w.recording).flatten();
            if was == Some(a) {
                stop_recording();
                return;
            }
            if was.is_none() {
                ui::with_state(|u| ui::hold_shortcuts(u, true));
            }
            with_win(|w| w.recording = Some(a));
            unsafe {
                let _ = SetFocus(Some(h));
            }
            repaint();
        }
        Hot::Slider => {
            if let Some(v) = slider_value(x) {
                set_thickness(v);
            }
        }
        Hot::Swatch => pick_color(h),
        Hot::Preset(i) => {
            if let Some((_, c)) = slop_platform::MARK_PRESETS.get(i) {
                let rgb = slop_platform::preset_rgb(*c);
                ui::with_state(|u| {
                    let p = ui::prefs_of(u);
                    let mut colors = p.colors;
                    colors[..3].fill(rgb);
                    ui::set_mark_style(u, p.thickness, colors, p.bars)
                });
                reload();
            }
        }
        Hot::Scroll => {}
    }
}

/// A menu of choices under a drop-down; the picked one is applied.
fn drop_down(h: HWND, d: Dd) {
    let Some((items, sel)) = with_win(|w| {
        let v = &w.view;
        match &d {
            Dd::Sensitivity => {
                let i = match v.prefs.sensitivity() {
                    Sensitivity::Low => 0,
                    Sensitivity::Normal => 1,
                    Sensitivity::High => 2,
                };
                (vec!["Low".to_string(), "Normal".into(), "High".into()], i)
            }
            Dd::DraftWords => {
                let i = DRAFT_WORDS.iter().position(|&w| w >= v.prefs.draft_min_words).unwrap_or(1);
                (DRAFT_WORDS.iter().map(|w| format!("{w} words")).collect(), i)
            }
            Dd::MarkStyle => {
                let i = usize::from(v.prefs.look().style == slop_platform::MarkStyle::LeftBar);
                (vec!["Underline".to_string(), "Bar on the left".into()], i)
            }
            Dd::Slide => {
                let m = v.models.as_ref();
                let mut items: Vec<String> = m.map(|m| m.slides.iter().map(|s| s.1.clone()).collect()).unwrap_or_default();
                items.push("None".into());
                (items, m.map_or(0, |m| m.slide))
            }
            Dd::Other => {
                let m = v.models.as_ref();
                let mut items: Vec<String> = m.map(|m| m.others.iter().map(|s| s.1.clone()).collect()).unwrap_or_default();
                items.push("Same as slides".into());
                items.push("None".into());
                (items, m.map_or(0, |m| m.other))
            }
            Dd::AppMode(id) => {
                let i = match v.apps.iter().find(|a| &a.id == id).and_then(|a| a.mode) {
                    None => 0,
                    Some(false) => 1,
                    Some(true) => 2,
                };
                (vec!["Automatic".to_string(), "UI Automation".into(), "Screenshot".into()], i)
            }
        }
    }) else {
        return;
    };
    let Some(r) = with_win(|w| w.hits.iter().find(|(_, x)| *x == Hot::Drop(d.clone())).map(|(r, _)| *r)).flatten() else {
        return;
    };
    let s = scale(h);
    let picked = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, it) in items.iter().enumerate() {
            let flags = if i == sel { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(it.as_str()));
        }
        let mut pt = POINT { x: (r.x * s) as i32, y: ((r.y + r.h + 2.0) * s) as i32 };
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(h, &mut pt);
        let id = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN).0, pt.x, pt.y, h, None);
        let _ = DestroyMenu(menu);
        id.0 as usize
    };
    if picked == 0 {
        return;
    }
    let i = picked - 1;
    match d {
        Dd::Sensitivity => {
            let s = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High][i.min(2)];
            ui::with_state(|u| ui::set_sensitivity(u, s));
        }
        Dd::DraftWords => {
            let min = DRAFT_WORDS[i.min(DRAFT_WORDS.len() - 1)];
            ui::with_state(|u| {
                let clean = ui::prefs_of(u).draft_show_clean;
                ui::set_draft_options(u, min, clean)
            });
        }
        Dd::MarkStyle => {
            let s = if i == 1 { slop_platform::MarkStyle::LeftBar } else { slop_platform::MarkStyle::Underline };
            ui::with_state(|u| ui::set_mark_kind(u, s));
        }
        Dd::Slide => {
            let name = with_win(|w| w.view.models.as_ref().and_then(|m| m.slides.get(i).map(|s| s.0.clone()))).flatten();
            ui::with_state(|u| ui::pick_model(u, ModelChoice::Slide(name)));
        }
        Dd::Other => {
            let pick = with_win(|w| {
                let m = w.view.models.as_ref()?;
                Some(match m.others.get(i) {
                    Some(s) => Pick::Model(s.0.clone()),
                    None if i == m.others.len() => Pick::UseSlide,
                    None => Pick::Off,
                })
            })
            .flatten();
            if let Some(p) = pick {
                ui::with_state(|u| ui::pick_model(u, ModelChoice::Other(p)));
            }
        }
        Dd::AppMode(id) => {
            let m = [None, Some(false), Some(true)][i.min(2)];
            ui::set_app_mode(id.clone(), m);
            with_win(|w| {
                if let Some(a) = w.view.apps.iter_mut().find(|a| a.id == id) {
                    a.mode = m;
                }
            });
        }
    }
    reload();
}

fn button(h: HWND, b: Bt) {
    match b {
        Bt::RestoreKeys => {
            ui::with_state(|u| {
                ui::set_shortcut(u, Action::PauseAll, Shortcut::parse(shortcuts::DEFAULT_PAUSE_ALL));
                ui::set_shortcut(u, Action::PauseApp, Shortcut::parse(shortcuts::DEFAULT_PAUSE_APP));
            });
        }
        Bt::Chrome => ui::setup_chrome(),
        Bt::ShowModels => {
            if let Some(root) = registry::root() {
                let dir = registry::models_dir(&root);
                let _ = std::fs::create_dir_all(&dir);
                ui::open_with("explorer.exe", &dir);
            }
        }
        Bt::RefreshModels => ui::with_state(ui::refresh_models),
        Bt::ResetColor => {
            ui::with_state(|u| {
                let p = ui::prefs_of(u);
                ui::set_mark_style(u, p.thickness, prefs::DEFAULT_COLORS, p.bars)
            });
        }
        Bt::OpenRules => {
            if let Some(p) = rules_file::ensure() {
                ui::open_with("notepad.exe", &p);
            }
        }
        Bt::ResetRules => {
            let ok = unsafe {
                MessageBoxW(
                    Some(h),
                    w!("Your edits to the rules file will be lost. This can't be undone.\n\nChoose OK to replace it."),
                    w!("Replace your rules file with the bundled rules?"),
                    MB_OKCANCEL | MB_ICONWARNING,
                )
            } == IDOK;
            if ok {
                if let Err(e) = rules_file::reset_rules() {
                    tlog!("rules reset failed: {e}");
                }
                ui::rules_changed();
            }
        }
        Bt::OpenLog => {
            if let Some(p) = crate::log::path() {
                ui::open_with("notepad.exe", &p);
            }
        }
        Bt::ClearLog => crate::log::clear(),
        Bt::ShowFolder => {
            if let Some(root) = registry::root() {
                ui::open_with("explorer.exe", &root);
            }
        }
        Bt::AppReset(id) => {
            ui::set_app_mode(id.clone(), None);
            ui::with_state(|u| ui::set_app_hidden(u, id.clone(), false));
            with_win(|w| {
                if let Some(a) = w.view.apps.iter_mut().find(|a| a.id == id) {
                    a.mode = None;
                    a.paused = false;
                }
            });
        }
    }
    reload();
}

/// The Windows color picker for the phrase color.
fn pick_color(h: HWND) {
    let Some(c) = with_win(|w| w.view.prefs.colors[2]) else { return };
    let b = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u32;
    let init = COLORREF(b(c[0]) | b(c[1]) << 8 | b(c[2]) << 16);
    let picked = CUSTOM.with(|custom| {
        let mut custom = custom.borrow_mut();
        let mut cc = CHOOSECOLORW {
            lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: h,
            rgbResult: init,
            lpCustColors: custom.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN,
            ..Default::default()
        };
        unsafe { ChooseColorW(&mut cc).as_bool() }.then_some(cc.rgbResult)
    });
    let Some(col) = picked else { return };
    let f = |s: u32| ((col.0 >> s) & 0xFF) as f64 / 255.0;
    // Three places, as the defaults are (they survive settings.json exactly).
    let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
    let rgb = [r3(f(0)), r3(f(8)), r3(f(16))];
    ui::with_state(|u| {
        let p = ui::prefs_of(u);
        let mut colors = p.colors;
        colors[..3].fill(rgb);
        ui::set_mark_style(u, p.thickness, colors, p.bars)
    });
    reload();
}

fn set_hover(hot: Option<Hot>) {
    let changed = with_win(|w| {
        if w.hover != hot {
            w.hover = hot;
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if changed {
        repaint();
    }
}

/// Ask for a WM_MOUSELEAVE once the pointer leaves (only while it's over
/// the window: asked from outside, it comes at once).
fn track_leave(h: HWND) {
    let track = with_win(|w| !std::mem::replace(&mut w.tracking, true)).unwrap_or(false);
    if track {
        let mut t = TRACKMOUSEEVENT {
            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: h,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut t);
        }
    }
}

fn scroll_drag(h: HWND, y: f64) {
    let vh = view_h(h);
    with_win(|w| {
        let Some((Hot::Scroll, y0, s0)) = &w.drag else { return };
        let track = vh - 8.0;
        let thumb = (track * vh / w.page_h).max(32.0);
        let max = (w.page_h - vh).max(0.0);
        if track - thumb > 0.0 {
            w.scroll = (s0 + (y - y0) * max / (track - thumb)).clamp(0.0, max);
        }
    });
    repaint();
}

unsafe extern "system" fn proc_(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_PAINT => {
            paint(h);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            repaint();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = GetDpiForWindow(h).max(96) as f64 / 96.0;
            mm.ptMinTrackSize = POINT { x: (MIN_W * s) as i32, y: (MIN_H * s) as i32 };
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            repaint();
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(h, lp);
            let drag = with_win(|w| w.drag.clone()).flatten();
            match drag {
                Some((Hot::Slider, _, _)) => {
                    if let Some(v) = slider_value(x) {
                        set_thickness(v);
                    }
                }
                Some((Hot::Scroll, _, _)) => scroll_drag(h, y),
                _ => {
                    track_leave(h);
                    set_hover(hit_at(x, y));
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_win(|w| w.tracking = false);
            if with_win(|w| w.drag.is_none()).unwrap_or(true) {
                set_hover(None);
            }
            LRESULT(0)
        }
        // Light or dark mode, or the accent color, changed.
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            theme_changed();
            DefWindowProcW(h, m, wp, lp)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = point(h, lp);
            let hot = hit_at(x, y);
            match &hot {
                Some(Hot::Slider) | Some(Hot::Scroll) => {
                    let s0 = with_win(|w| w.scroll).unwrap_or(0.0);
                    with_win(|w| w.drag = Some((hot.clone().unwrap(), y, s0)));
                    let _ = SetCapture(h);
                    if hot == Some(Hot::Slider) {
                        click(h, Hot::Slider, x);
                    }
                }
                Some(_) => with_win(|w| w.pressed = hot.clone()).unwrap_or(()),
                None => stop_recording(),
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = point(h, lp);
            if with_win(|w| w.drag.take()).flatten().is_some() {
                let _ = ReleaseCapture();
                set_hover(hit_at(x, y));
                repaint();
                return LRESULT(0);
            }
            let pressed = with_win(|w| w.pressed.take()).flatten();
            let hot = hit_at(x, y);
            if let (Some(p), Some(hh)) = (pressed, hot) {
                if p == hh {
                    click(h, hh, x);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xFFFF) as i16 as f64;
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(h, &mut pt);
            scroll_by(h, -delta / 120.0 * 72.0);
            let s = scale(h);
            set_hover(hit_at(pt.x as f64 / s, pt.y as f64 / s));
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if record_key(wp.0 as u32) {
                return LRESULT(0);
            }
            if m == WM_KEYDOWN {
                let vh = view_h(h);
                match wp.0 as u16 {
                    k if k == VK_DOWN.0 => scroll_by(h, 48.0),
                    k if k == VK_UP.0 => scroll_by(h, -48.0),
                    k if k == VK_NEXT.0 => scroll_by(h, vh - 48.0),
                    k if k == VK_PRIOR.0 => scroll_by(h, -(vh - 48.0)),
                    k if k == VK_HOME.0 => scroll_by(h, -1e9),
                    k if k == VK_END.0 => scroll_by(h, 1e9),
                    _ => {}
                }
                return LRESULT(0);
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_CHAR | WM_SYSCHAR if with_win(|w| w.recording.is_some()).unwrap_or(false) => LRESULT(0),
        WM_KILLFOCUS => {
            stop_recording();
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if wp.0 & 0xFFFF == 0 {
                stop_recording();
            }
            DefWindowProcW(h, m, wp, lp)
        }
        WM_DESTROY => {
            stop_recording();
            WIN.with(|w| *w.borrow_mut() = None);
            LRESULT(0)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::date(0), "1970-01-01");
        assert_eq!(super::date(1_795_881_075), "2026-11-28");
    }

    #[test]
    fn rates() {
        assert_eq!(super::rate(0.01), "1 in 100");
        assert_eq!(super::rate(0.0), "none");
    }

    #[test]
    fn halves() {
        assert_eq!(super::fmt_half(2.0), "2");
        assert_eq!(super::fmt_half(1.5), "1.5");
    }
}
