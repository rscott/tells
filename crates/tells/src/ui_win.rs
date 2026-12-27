//! Main-thread side on Windows: tray icon and menu, overlay, hover tooltip,
//! and the system hooks that drive rescans (WinEvents for focus, window and
//! content changes; low-level mouse and keyboard hooks for scrolling,
//! typing and hover). The hooks look at event kinds, window handles and
//! key codes only; nothing typed is read or logged.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use slop_engine::Sensitivity;
use slop_model::registry;
use slop_platform::windows::chip::{self, ChipEvent};
use slop_platform::windows::{app_info, DraftChip, Tooltip, WinOverlay};
use slop_platform::{Overlay, Rect};
use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, GetCurrentThread, SetPriorityClass, SetThreadPriority,
    BELOW_NORMAL_PRIORITY_CLASS, THREAD_PRIORITY_HIGHEST,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetSystemMetricsForDpi, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow,
    GetMessageW, GetWindowThreadProcessId, KillTimer, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetTimer, SetWindowsHookExW, TranslateMessage, EVENT_OBJECT_CONTENTSCROLLED,
    EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_FOCUS, EVENT_OBJECT_HIDE,
    EVENT_OBJECT_LIVEREGIONCHANGED, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_NAMECHANGE,
    EVENT_OBJECT_REORDER, EVENT_OBJECT_SHOW, EVENT_OBJECT_VALUECHANGE, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND,
    EVENT_SYSTEM_MOVESIZESTART, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MSG,
    MSLLHOOKSTRUCT, OBJID_CURSOR, OBJID_HSCROLL, OBJID_VSCROLL, OBJID_WINDOW, SM_CXSMICON,
    WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_DISPLAYCHANGE,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_SETTINGCHANGE,
    WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::worker::{self, Cmd, Out, EPOCH};
use crate::shortcuts::{self, Action, Shortcut};
use crate::{icon, log, prefs, rules_file, setup, tlog};

const HOVER_DELAY: Duration = Duration::from_millis(300);
const SCROLL_QUIET: Duration = Duration::from_millis(400);
const REFLOW_QUIET: Duration = Duration::from_millis(250);
/// Changes closer together than this belong to one burst.
const BURST_GAP: Duration = Duration::from_millis(500);
const STORM_AFTER: Duration = Duration::from_secs(2);
const FADE_TIMER: usize = 1;
const FADE_TICK_MS: u32 = 16;
/// Posted to the hidden window: run the queued main-thread closures.
const WM_RUN: u32 = WM_APP + 1;

static REFLOW_TOKEN: AtomicU64 = AtomicU64::new(0);
static SCROLL_TOKEN: AtomicU64 = AtomicU64::new(0);
static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
/// TELLS_DEBUG_SCROLL=1: log hook events, shows and hides.
static DEBUG_SCROLL: AtomicBool = AtomicBool::new(false);
/// Hidden window that runs closures posted from other threads.
static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
/// Process id of the foreground app being read (0: none).
static FRONT_PID: AtomicU32 = AtomicU32::new(0);
type Job = Box<dyn FnOnce() + Send>;
static QUEUE: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static TIMERS: OnceLock<Sender<(Instant, Job)>> = OnceLock::new();

fn send(c: Cmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

/// Run `f` on the main thread, from any thread.
fn on_main(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut q) = QUEUE.lock() {
        q.push_back(Box::new(f));
    }
    let h = HWND(HWND_MAIN.load(Ordering::SeqCst) as *mut _);
    unsafe {
        let _ = PostMessageW(Some(h), WM_RUN, WPARAM(0), LPARAM(0));
    }
}

/// Run `f` on the main thread after `d`. One timer thread serves all.
fn on_main_after(d: Duration, f: impl FnOnce() + Send + 'static) {
    let tx = TIMERS.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(Instant, Job)>();
        let _ = std::thread::Builder::new()
            .name("tells-timers".into())
            .spawn(move || {
                let mut due: Vec<(Instant, Job)> = Vec::new();
                loop {
                    let wait = due
                        .iter()
                        .map(|(t, _)| t.saturating_duration_since(Instant::now()))
                        .min()
                        .unwrap_or(Duration::from_secs(3600));
                    match rx.recv_timeout(wait) {
                        Ok(job) => due.push(job),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    let now = Instant::now();
                    let mut i = 0;
                    while i < due.len() {
                        if due[i].0 <= now {
                            let (_, f) = due.swap_remove(i);
                            on_main(f);
                        } else {
                            i += 1;
                        }
                    }
                }
            });
        tx
    });
    let _ = tx.send((Instant::now() + d, Box::new(f)));
}

struct Menus {
    menu: Menu,
    /// Disabled first line: "Google Chrome: Likely AI, score 72. 2 of 15 paragraphs flagged".
    status: MenuItem,
    pause: MenuItem,
    /// "Pause in <App>": checked while Tells is paused in the front app
    /// (remembered per app).
    pause_app: CheckMenuItem,
    /// "Check My Drafts": the chip on the text box being typed in.
    drafts: CheckMenuItem,
    /// "Settings…": the settings window.
    settings: MenuItem,
    sens: [CheckMenuItem; 3],
    show_log: MenuItem,
    quit: MenuItem,
}

pub(crate) struct Ui {
    overlay: WinOverlay,
    tooltip: Tooltip,
    menus: Menus,
    tray: Option<TrayIcon>,
    /// Tray icons for nothing flagged / some tells / likely AI / paused,
    /// for the current theme.
    icons: [Option<Icon>; 4],
    /// Which of `icons` the tray shows.
    icon_shown: Option<usize>,
    paused: bool,
    /// A call is on: the microphone was in use when last polled (and
    /// "pause during calls" is on).
    in_call: bool,
    /// Tells paused itself when this call started, and nobody has
    /// paused or resumed since. It resumes when the call ends; a
    /// manual Pause or Resume during the call holds instead.
    call_paused: bool,
    /// Tells is paused in the front app.
    app_paused: bool,
    /// Choices saved in settings.json.
    prefs: prefs::Prefs,
    /// The pause shortcuts registered with the system.
    shortcuts: shortcuts::Registered,
    /// Shortcuts that couldn't be registered, and why (for Settings).
    shortcut_errors: Vec<(Action, String)>,
    /// When each shortcut's action last ran (one press can arrive twice).
    last_toggle: [Option<Instant>; 2],
    covered: bool,
    screenshot: bool,
    sensitivity: Sensitivity,
    app_name: String,
    counts: (usize, crate::why::Tally),
    hover: Option<Rect>,
    hover_token: u64,
    shown_status: Option<String>,
    fading: bool,
    /// "Check my drafts" chip and its card.
    chip: DraftChip,
    /// Where the chip was dragged to, per app id.
    chip_spots: std::collections::BTreeMap<String, slop_platform::ChipSpot>,
    /// The chip's typing check is scheduled.
    chip_ticking: bool,
    pub(crate) drafts_on: bool,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// (start, last event) of the current burst of text/layout changes.
    static BURST: Cell<Option<(Instant, Instant)>> = const { Cell::new(None) };
    /// Left mouse button is down (a drag scrolls or selects).
    static DRAGGING: Cell<bool> = const { Cell::new(false) };
}

fn with_ui(f: impl FnOnce(&mut Ui)) {
    UI.with(|u| {
        if let Ok(mut g) = u.try_borrow_mut() {
            if let Some(ui) = g.as_mut() {
                f(ui);
            }
        }
    });
}

fn with_ui_ret<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|u| u.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

unsafe extern "system" fn main_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_RUN => {
            loop {
                let job = QUEUE.lock().ok().and_then(|mut q| q.pop_front());
                match job {
                    Some(f) => f(),
                    None => break,
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == FADE_TIMER => {
            let more = with_ui_ret(|ui| ui.overlay.tick()).unwrap_or(false);
            if !more {
                let _ = KillTimer(Some(h), FADE_TIMER);
                with_ui(|ui| ui.fading = false);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            EPOCH.fetch_add(1, Ordering::SeqCst);
            with_ui(|ui| {
                hide_all(ui);
                ui.overlay.screens_changed();
            });
            send(Cmd::Dirty { rewalk: true });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            // Light/dark theme switch: redraw the tray icon and menu to match.
            slop_platform::windows::win::set_menu_theme(slop_platform::windows::win::apps_dark());
            with_ui(|ui| {
                ui.icons = tray_icons();
                ui.icon_shown = None;
                refresh_status(ui);
            });
            crate::settings_win::theme_changed();
            DefWindowProcW(h, m, wp, lp)
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// Keep stepping the overlay's fade until it settles.
fn kick_fade(ui: &mut Ui) {
    if ui.fading || !ui.overlay.animating() {
        return;
    }
    ui.fading = true;
    let h = HWND(HWND_MAIN.load(Ordering::SeqCst) as *mut _);
    unsafe {
        SetTimer(Some(h), FADE_TIMER, FADE_TICK_MS, None);
    }
}

fn make_main_window() -> HWND {
    unsafe {
        let inst =
            windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: inst.into(),
            lpszClassName: w!("TellsMain"),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // A real (never shown) top-level window, so display and theme
        // broadcasts reach it.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("TellsMain"),
            w!("Tells"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .unwrap_or_default()
    }
}

/// Light taskbar: dark robot, else white. While something on screen is
/// flagged, the visor, ears and lens take the verdict's purple, as the marks
/// do (full for Likely AI, softer for Possibly AI).
fn tray_icons() -> [Option<Icon>; 4] {
    let light = unsafe {
        let mut v = 0u32;
        let mut n = 4u32;
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut u32 as *mut _),
            Some(&mut n),
        ) == ERROR_SUCCESS
            && v != 0
    };
    let ink = if light { [24, 24, 24] } else { [245, 245, 245] };
    // Draw at the small-icon size for the system DPI so Windows doesn't rescale it.
    let px = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem()) };
    let px = if (16..=64).contains(&px) {
        px as u32
    } else {
        32
    };
    let make =
        |visor: Option<[u8; 3]>| Icon::from_rgba(icon::rgba_colored(px, ink, visor), px, px).ok();
    let dark = !light;
    [
        make(None),
        make(Some(icon::verdict_color(slop_platform::Verdict::Tells, dark))),
        make(Some(icon::verdict_color(slop_platform::Verdict::Ai, dark))),
        Icon::from_rgba(icon::rgba_paused(px, ink), px, px).ok(),
    ]
}

fn message_box(title: &str, text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            &HSTRING::from(title),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Start a program without a console window.
fn spawn(exe: &str, args: &[&std::ffi::OsStr]) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

pub fn run() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // One Tells per session.
        let _m = CreateMutexW(None, true, w!("Local\\TellsTrayApp"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        // Scans and the model run below normal priority so they never get
        // in the way of what the user is doing (or a training job); the UI
        // thread stays responsive at the equivalent of normal priority.
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    // Laptop-sized CPU use: the model's matrix maths uses a few threads,
    // not every core.
    if std::env::var_os("RAYON_NUM_THREADS").is_none() {
        let n = std::thread::available_parallelism().map_or(2, |n| n.get());
        std::env::set_var("RAYON_NUM_THREADS", (n / 2).clamp(1, 4).to_string());
    }
    log::init();
    DEBUG_SCROLL.store(
        std::env::var_os("TELLS_DEBUG_SCROLL").is_some(),
        Ordering::Relaxed,
    );
    let main = make_main_window();
    HWND_MAIN.store(main.0 as isize, Ordering::SeqCst);
    let prefs = prefs::Prefs::load();
    rules_file::write_state(prefs.sensitivity(), false, prefs.drafts);
    tlog!("start: windows");

    let (tx, rx) = mpsc::channel();
    let worker_tx = tx.clone();
    let _ = TX.set(tx);
    std::thread::Builder::new()
        .name("tells-worker".into())
        .spawn(move || worker::run(rx, worker_tx, true, post_from_worker))
        .expect("spawn worker");
    let _ = std::thread::Builder::new()
        .name("tells-setup".into())
        .spawn(run_setup);

    let menus = build_menu(&prefs);
    let icons = tray_icons();
    let mut overlay = WinOverlay::new();
    overlay.set_style(prefs.thickness, prefs.colors);
    slop_platform::set_look(prefs.look());
    let drafts_on = prefs.drafts;
    let ui = Ui {
        overlay,
        tooltip: Tooltip::new(),
        menus,
        tray: None,
        icons,
        icon_shown: None,
        paused: false,
        in_call: false,
        call_paused: false,
        app_paused: false,
        sensitivity: prefs.sensitivity(),
        prefs,
        shortcuts: shortcuts::Registered::new(),
        shortcut_errors: Vec::new(),
        last_toggle: [None, None],
        covered: false,
        screenshot: false,
        app_name: String::new(),
        counts: (0, Default::default()),
        hover: None,
        hover_token: 0,
        shown_status: None,
        fading: false,
        chip: DraftChip::new(),
        chip_spots: prefs::chip_spots(),
        chip_ticking: false,
        drafts_on,
    };
    chip::on_event(on_chip_event);
    UI.with(|u| *u.borrow_mut() = Some(ui));
    with_ui(register_shortcuts);
    shortcuts::on_pressed(|id| on_main(move || on_shortcut(id)));

    MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| {
        let id = e.id.clone();
        on_main(move || on_menu(id));
    })));

    with_ui(|ui| {
        let mut b = TrayIconBuilder::new()
            .with_menu(Box::new(ui.menus.menu.clone()))
            .with_tooltip("Tells");
        if let Some(i) = ui.icons[0].clone() {
            b = b.with_icon(i);
        }
        match b.build() {
            Ok(t) => {
                ui.tray = Some(t);
                ui.icon_shown = Some(0);
                refresh_status(ui);
            }
            Err(e) => tlog!("tray: {e}"),
        }
    });
    install_hooks();
    poll_calls();
    poll_ext_settings();
    // Text under the marks moved (any key, the wheel, the app): as a scroll.
    crate::motion_win::start(|| {
        on_main(|| {
            tlog!("text under the marks moved");
            scrolled();
        })
    });
    slop_platform::windows::win::set_menu_theme(slop_platform::windows::win::apps_dark());
    // The app in front when Tells starts.
    let fg = unsafe { GetForegroundWindow() };
    if !fg.0.is_null() {
        activated(fg);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    tlog!("quit");
}

fn run_setup() {
    match setup::run() {
        setup::Setup::Skipped | setup::Setup::NotInstalled(_) => {}
        setup::Setup::Done(r) => {
            if !r.models_copied.is_empty() {
                tlog!("setup: models copied: {}", r.models_copied.join(", "));
            }
            if r.selection_created {
                tlog!("setup: default model choice installed");
            }
            if r.selection_upgraded {
                tlog!("setup: model choice moved to this release's default");
            }
            if r.extension_updated {
                tlog!("setup: chrome extension folder updated");
            }
            if let Some(p) = &r.host_registered {
                tlog!("setup: chrome host registered: {}", p.display());
            }
            for e in &r.errors {
                tlog!("setup error: {e}");
            }
            if r.models_changed() {
                on_main(crate::settings_win::changed);
                send(Cmd::ReloadModels);
                send(Cmd::Dirty { rewalk: true });
            }
        }
    }
}

/// "Set Up Chrome Extension…": show the extension folder in Explorer, open
/// Chrome's extensions page and say what to click.
fn chrome_setup() {
    let Some(home) = setup::home() else { return };
    let dir = setup::extension_dir(&home);
    if !dir.join("manifest.json").is_file() {
        let _ = setup::run();
    }
    if !dir.join("manifest.json").is_file() {
        message_box(
            "No Chrome extension in this copy of Tells",
            "This build doesn't include the extension. In the Tells source it is \
             the extensions\\chrome folder.",
        );
        return;
    }
    let select = format!("/select,{}", dir.display());
    spawn("explorer.exe", &[std::ffi::OsStr::new(&select)]);
    spawn(
        "cmd.exe",
        &[
            "/c".as_ref(),
            "start".as_ref(),
            "".as_ref(),
            "chrome".as_ref(),
            "chrome://extensions".as_ref(),
        ],
    );
    message_box(
        "Add Tells to Chrome",
        &format!(
            "On the Extensions page in Chrome:\n\n\
             1. Turn on Developer mode (top right).\n\
             2. Click Load unpacked.\n\
             3. Choose the chrome-extension folder (selected in Explorer). In the \
             folder picker, paste this into the address bar:\n{}\n\n\
             A company-managed Chrome may not allow this; Tells then underlines \
             Chrome pages itself.",
            dir.display()
        ),
    );
}

fn post_from_worker(o: Out) {
    on_main(move || {
        with_ui(|ui| match o {
            Out::Show {
                epoch, marks, slow, ..
            } => {
                if ui.paused || (epoch != EPOCH.load(Ordering::SeqCst) && !slow) {
                    return;
                }
                if DEBUG_SCROLL.load(Ordering::Relaxed) {
                    tlog!("show {} marks", marks.len());
                }
                // "Whole paragraphs" off: phrases only.
                let marks: Vec<_> = if ui.prefs.bars {
                    marks
                } else {
                    marks.into_iter().filter(|m| m.kind == slop_platform::MarkKind::Underline).collect()
                };
                let (x, y) = cursor();
                let before = ui.overlay.mark_at(x, y).map(|(_, pl)| pl.mark.clone());
                ui.overlay.show(&marks);
                keep_hover(ui, x, y, before);
                crate::motion_win::watch(marks.iter().map(|m| m.rect));
                kick_fade(ui);
            }
            Out::Hide => hide_all(ui),
            Out::Fade => fade_all(ui),
            Out::Status {
                paragraphs,
                tally,
                covered,
                screenshot,
            } => {
                ui.counts = (paragraphs, tally);
                ui.covered = covered;
                ui.screenshot = screenshot;
                refresh_status(ui);
            }
            // Screen capture needs no permission on Windows.
            Out::NeedsScreenCapture => {}
            Out::Draft(view) => match view {
                Some(v) if !ui.paused && ui.drafts_on => {
                    ui.chip.set_spot(ui.chip_spots.get(&v.app).copied());
                    ui.chip.show(v);
                    if !ui.chip_ticking {
                        ui.chip_ticking = true;
                        on_main_after(CHIP_TICK, chip_tick);
                    }
                }
                _ => ui.chip.hide(),
            },
            Out::AppHidden(h) => {
                if ui.app_paused != h {
                    ui.app_paused = h;
                    ui.menus.pause_app.set_checked(h);
                    refresh_status(ui);
                    crate::settings_win::changed();
                }
            }
        })
    });
}

/// Tray tooltip and first menu line: counts and the app's name only.
fn refresh_status(ui: &mut Ui) {
    let (paragraphs, tally) = ui.counts;
    let line = if ui.paused {
        "Paused".to_string()
    } else if ui.app_paused {
        let app = if ui.app_name.is_empty() { "this app" } else { ui.app_name.as_str() };
        format!("Paused in {app}")
    } else {
        let app = if ui.app_name.is_empty() {
            "Front window"
        } else {
            ui.app_name.as_str()
        };
        if ui.covered {
            format!("{app}: underlined by the Tells extension")
        } else if paragraphs == 0 && tally.flagged == 0 {
            format!("{app}: no readable text")
        } else {
            crate::why::status_line(app, paragraphs, ui.screenshot, &tally)
        }
    };
    let app = if ui.app_name.is_empty() {
        "This App".to_string()
    } else {
        ui.app_name.clone()
    };
    ui.menus.pause_app.set_text(format!("Pause in {app}"));
    if ui.shown_status.as_deref() != Some(line.as_str()) {
        ui.menus.status.set_text(&line);
        if let Some(t) = &ui.tray {
            // Tray tooltips hold at most 127 characters.
            let tip: String = format!("Tells\n{line}").chars().take(120).collect();
            let _ = t.set_tooltip(Some(tip));
        }
    }
    ui.shown_status = Some(line);
    let which = if ui.paused || ui.app_paused {
        3
    } else if tally.flagged == 0 || ui.covered || !ui.prefs.robot_color {
        0
    } else if tally.verdict == slop_platform::Verdict::Ai {
        2
    } else {
        1
    };
    if ui.icon_shown != Some(which) {
        if let Some(t) = &ui.tray {
            let _ = t.set_icon(ui.icons[which].clone());
            ui.icon_shown = Some(which);
        }
    }
}

/// The front window is moving or resizing: take the chip down until the
/// next scan places it on the box again.
fn hide_chip(ui: &mut Ui) {
    if ui.chip.is_shown() {
        ui.chip.hide();
        send(Cmd::DraftHidden);
    }
}

/// How often the draft chip checks whether keys are going, and how long
/// after the last key it stays faded (as on the Mac).
const CHIP_TICK: Duration = Duration::from_millis(250);
const CHIP_TYPING: Duration = Duration::from_secs(1);

/// Fade the chip while the person types (the time since the last key
/// press only; no key is read), until it's hidden.
fn chip_tick() {
    with_ui(|ui| {
        if !ui.chip.is_shown() {
            ui.chip_ticking = false;
            return;
        }
        ui.chip.set_faded(crate::platform::typed_within(CHIP_TYPING));
        on_main_after(CHIP_TICK, chip_tick);
    });
}

/// The pointer on the chip (its own window, which never takes focus). A
/// press starts a drag; it's a click (the card) if the pointer barely
/// moved by the time it's released, else the chip lands where dropped and
/// that spot is remembered for the app.
fn on_chip_event(e: ChipEvent) {
    with_ui(|ui| match e {
        ChipEvent::Press(x, y) => ui.chip.drag_begin(x, y),
        ChipEvent::Move(x, y) => ui.chip.drag_move(x, y),
        ChipEvent::Hover(h) => ui.chip.set_hover(h),
        ChipEvent::Release => match ui.chip.drag_end() {
            None => ui.chip.toggle_card(),
            Some(spot) => {
                let app = ui.chip.app().unwrap_or_default().to_string();
                match spot {
                    Some(s) => ui.chip_spots.insert(app.clone(), s),
                    None => ui.chip_spots.remove(&app),
                };
                prefs::set_chip_spot(&app, spot);
            }
        },
    });
}

fn fade_all(ui: &mut Ui) {
    crate::motion_win::clear();
    ui.overlay.fade_out();
    kick_fade(ui);
    ui.tooltip.hide();
    ui.hover = None;
    ui.hover_token += 1;
}

#[track_caller]
fn hide_all(ui: &mut Ui) {
    if DEBUG_SCROLL.load(Ordering::Relaxed) && ui.overlay.is_visible() {
        tlog!(
            "hide_all from line {}",
            std::panic::Location::caller().line()
        );
    }
    crate::motion_win::clear();
    ui.overlay.hide();
    ui.tooltip.hide();
    ui.chip.hide();
    ui.hover = None;
    ui.hover_token += 1;
}

/// A new window is in front.
fn activated(h: HWND) {
    // An invisible window taking the foreground (WSL's hidden Remote
    // Desktop client does, each time it restarts) is not what the user is
    // looking at: keep reading the app they are.
    if !slop_platform::windows::win::is_shown(h) {
        return;
    }
    let Some(app) = app_info(h) else { return };
    if app.pid == std::process::id() as i32 {
        return;
    }
    // The taskbar or tray (clicking the Tells icon puts it in front), or
    // Start/Search: keep the app the user was in, so the tray menu's
    // "Pause in This App" and the status line name that app.
    if slop_platform::windows::win::is_shell_surface(
        &slop_platform::windows::win::class_name(h),
        &app.id,
    ) {
        return;
    }
    let same = FRONT_PID.swap(app.pid as u32, Ordering::SeqCst) == app.pid as u32;
    EPOCH.fetch_add(1, Ordering::SeqCst);
    with_ui(|ui| {
        hide_all(ui);
        if !same {
            crate::prefs::note_app(&app.id, &app.name);
            ui.app_name = app.name.clone();
            ui.counts = (0, Default::default());
        }
        refresh_status(ui);
    });
    if same {
        // Another window of the same app.
        send(Cmd::Dirty { rewalk: true });
    } else {
        send(Cmd::Activated {
            pid: app.pid,
            bundle_id: app.id,
        });
    }
}

fn build_menu(prefs: &prefs::Prefs) -> Menus {
    let menu = Menu::new();
    let status = MenuItem::new("Starting…", false, None);
    let (all_sc, app_sc) = prefs.shortcuts();
    let pause = MenuItem::new("Pause", true, all_sc.map(|s| s.accelerator()));
    let pause_app = CheckMenuItem::new("Pause in This App", true, false, app_sc.map(|s| s.accelerator()));
    let drafts = CheckMenuItem::new("Check My Drafts", true, prefs.drafts, None);
    let settings = MenuItem::new("Settings…", true, None);
    let sens_i = match prefs.sensitivity() {
        Sensitivity::Low => 0,
        Sensitivity::Normal => 1,
        Sensitivity::High => 2,
    };
    let sens = [
        CheckMenuItem::new("Low", true, sens_i == 0, None),
        CheckMenuItem::new("Normal", true, sens_i == 1, None),
        CheckMenuItem::new("High", true, sens_i == 2, None),
    ];
    let sub =
        Submenu::with_items("Sensitivity", true, &[&sens[0], &sens[1], &sens[2]]).expect("submenu");
    let show_log = MenuItem::new("Show Log Folder", true, None);
    let quit = MenuItem::new("Quit Tells", true, None);
    let _ = menu.append_items(&[
        &status,
        &PredefinedMenuItem::separator(),
        &pause,
        &pause_app,
        &drafts,
        &sub,
        &show_log,
        &PredefinedMenuItem::separator(),
        &settings,
        &quit,
    ]);
    Menus {
        menu,
        status,
        pause,
        pause_app,
        drafts,
        settings,
        sens,
        show_log,
        quit,
    }
}

/// A model pick in Settings > Models: the version that judges
/// everything (decks with its slide head, the rest with its message
/// head), or none.
#[derive(Clone)]
pub(crate) struct ModelChoice(pub Option<String>);

fn on_menu(id: MenuId) {
    let mut later: Option<fn()> = None;
    with_ui(|ui| {
        let m = &ui.menus;
        if id == *m.quit.id() {
            hide_all(ui);
            unsafe { PostQuitMessage(0) };
        } else if id == *m.pause.id() {
            run_action(ui, Action::PauseAll);
        } else if id == *m.pause_app.id() {
            // The menu has already flipped its check mark: the toggle sets it.
            let h = m.pause_app.is_checked();
            m.pause_app.set_checked(!h);
            run_action(ui, Action::PauseApp);
        } else if id == *m.settings.id() {
            // Creates a window: outside this UI borrow.
            later = Some(crate::settings_win::open);
        } else if id == *m.drafts.id() {
            let on = m.drafts.is_checked();
            set_drafts(ui, on);
        } else if id == *m.show_log.id() {
            if let Some(root) = registry::root() {
                spawn("explorer.exe", &[root.join("Logs").as_os_str()]);
            }
        } else if let Some(i) = m.sens.iter().position(|s| *s.id() == id) {
            let s = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High][i];
            set_sensitivity(ui, s);
        }
    });
    if let Some(f) = later {
        f();
    }
}

/// A pause shortcut, or its menu item: toggle. One press can arrive both
/// as the menu's accelerator and as the system shortcut; the second within
/// 300 ms is the same press.
fn run_action(ui: &mut Ui, a: Action) {
    let i = a as usize;
    if ui.last_toggle[i].is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
        return;
    }
    ui.last_toggle[i] = Some(Instant::now());
    match a {
        Action::PauseAll => {
            let p = !ui.paused;
            set_paused(ui, p);
        }
        Action::PauseApp => {
            let h = !ui.app_paused;
            ui.app_paused = h;
            ui.menus.pause_app.set_checked(h);
            send(Cmd::HideApp(h));
            if h {
                EPOCH.fetch_add(1, Ordering::SeqCst);
                hide_all(ui);
            }
            refresh_status(ui);
            send(Cmd::Dirty { rewalk: true });
            crate::settings_win::changed();
        }
    }
}

fn on_shortcut(id: u32) {
    with_ui(|ui| {
        if let Some(a) = ui.shortcuts.action(id) {
            tlog!("shortcut {a:?}");
            run_action(ui, a);
        }
    });
}

/// Register the saved shortcuts with the system and show them in the menu.
fn register_shortcuts(ui: &mut Ui) {
    let (all, app) = ui.prefs.shortcuts();
    ui.shortcut_errors = ui.shortcuts.set(all, app);
    let _ = ui.menus.pause.set_accelerator(all.map(|s| s.accelerator()));
    let _ = ui.menus.pause_app.set_accelerator(app.map(|s| s.accelerator()));
}

/// How often a change asked for in the Chrome extension's popup is looked
/// for (one stat of a file that is usually missing).
const EXT_SETTINGS_POLL: Duration = Duration::from_millis(500);

/// Apply settings changed in the Chrome extension's toolbar popup, as if
/// picked in the menu or the settings window.
fn poll_ext_settings() {
    on_main_after(EXT_SETTINGS_POLL, || {
        if let Some(c) = crate::ext_settings::take() {
            tlog!("settings from a browser extension: {c:?}");
            with_ui(|ui| apply_ext_settings(ui, &c));
        }
        poll_ext_settings();
    });
}

fn apply_ext_settings(ui: &mut Ui, c: &crate::ext_settings::Change) {
    if let Some(s) = c.sensitivity.as_deref() {
        let s = match s {
            "low" => Sensitivity::Low,
            "high" => Sensitivity::High,
            _ => Sensitivity::Normal,
        };
        if s != ui.sensitivity {
            set_sensitivity(ui, s);
        }
    }
    if let Some(d) = c.drafts.filter(|d| *d != ui.drafts_on) {
        tlog!("drafts={d}");
        set_drafts(ui, d);
        crate::settings_win::changed();
    }
    if let Some(f) = c.family.filter(|f| *f != ui.prefs.family_names) {
        set_family_names(ui, f);
    }
    if let Some(h) = c.look.as_ref().and_then(|l| l.hover).filter(|h| *h != ui.prefs.hover_cards) {
        set_hover_cards(ui, h);
    }
    if let (Some(rgb), Some(look)) = (c.color_rgb(), c.look.as_ref()) {
        let mut colors = ui.prefs.colors;
        colors[..3].fill(rgb.unwrap_or(prefs::DEFAULT_COLORS[2]));
        let style = if look.style == "underline" { "underline" } else { "bar" };
        if style != ui.prefs.mark_style {
            // Picked in a browser's toolbar sheet.
            ui.prefs.mark_style = style.into();
            ui.prefs.mark_style_picked = true;
        }
        let (t, bars) = (ui.prefs.thickness, ui.prefs.bars);
        set_mark_style(ui, t, colors, bars);
    }
}

/// Every 2 s: pause marks while a microphone is in use (a call or a
/// meeting, in any app), and bring them back when it's free.
const CALL_POLL: Duration = Duration::from_secs(2);

fn poll_calls() {
    on_main_after(CALL_POLL, || {
        let mic = crate::platform::microphone_in_use();
        with_ui(|ui| {
            let call = ui.prefs.pause_in_calls && mic;
            if call == ui.in_call {
                return;
            }
            ui.in_call = call;
            tlog!("call {}", if call { "started" } else { "ended" });
            if call && !ui.paused {
                // Pause once, as the call starts; Resume overrides it.
                pause_to(ui, true);
                ui.call_paused = true;
            } else if !call && ui.call_paused {
                ui.call_paused = false;
                pause_to(ui, false);
            }
        });
        poll_calls();
    });
}

/// Tell the worker and the screen about the pause.
fn apply_pause(ui: &mut Ui) {
    let p = ui.paused;
    refresh_status(ui);
    send(Cmd::Paused(p));
    if p {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        hide_all(ui);
    } else {
        send(Cmd::Dirty { rewalk: true });
    }
    crate::settings_win::changed();
}

// Shared by the tray menu and the settings window: each keeps the other,
// the worker and the saved settings in step.

/// Run `f` with the UI state (main thread, outside any other use of it).
pub(crate) fn with_state(f: impl FnOnce(&mut Ui)) {
    with_ui(f)
}

/// What the settings window shows that only the UI knows.
pub(crate) struct Shown {
    pub paused: bool,
    pub prefs: prefs::Prefs,
    pub shortcut_errors: Vec<(Action, String)>,
}

/// A copy of the saved choices.
pub(crate) fn prefs_of(u: &mut Ui) -> prefs::Prefs {
    u.prefs.clone()
}

pub(crate) fn shown() -> Option<Shown> {
    with_ui_ret(|ui| Shown {
        paused: ui.paused,
        prefs: ui.prefs.clone(),
        shortcut_errors: ui.shortcut_errors.clone(),
    })
}

/// Pause or Resume by the user (menu, shortcut or Settings). During a
/// call it holds until the next call starts.
pub(crate) fn set_paused(ui: &mut Ui, p: bool) {
    ui.call_paused = false;
    pause_to(ui, p);
}

/// Pause or resume, the same way for the user and for a call.
fn pause_to(ui: &mut Ui, p: bool) {
    ui.paused = p;
    ui.menus.pause.set_text(if p { "Resume" } else { "Pause" });
    tlog!("paused={p}");
    rules_file::write_state(ui.sensitivity, ui.paused, ui.drafts_on);
    apply_pause(ui);
}

/// Experimental: name the AI family on flagged texts' why cards.
pub(crate) fn set_family_names(ui: &mut Ui, on: bool) {
    ui.prefs.family_names = on;
    ui.prefs.save();
    send(Cmd::FamilyNames(on));
    // Rebuild the cards now rather than on the next change.
    send(Cmd::Dirty { rewalk: false });
}

pub(crate) fn set_drafts(ui: &mut Ui, on: bool) {
    ui.drafts_on = on;
    ui.menus.drafts.set_checked(on);
    ui.prefs.drafts = on;
    ui.prefs.save();
    rules_file::write_state(ui.sensitivity, ui.paused, ui.drafts_on);
    send(Cmd::Drafts(on));
    if !on {
        ui.chip.hide();
    }
    send(Cmd::Dirty { rewalk: false });
}

pub(crate) fn set_draft_options(ui: &mut Ui, min_words: usize, show_clean: bool) {
    ui.prefs.draft_min_words = min_words;
    ui.prefs.draft_show_clean = show_clean;
    ui.prefs.save();
    send(Cmd::DraftOptions { min_words, show_clean });
    send(Cmd::Dirty { rewalk: false });
}

pub(crate) fn set_sensitivity(ui: &mut Ui, s: Sensitivity) {
    let i = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High]
        .iter()
        .position(|x| *x == s)
        .unwrap_or(1);
    for (j, it) in ui.menus.sens.iter().enumerate() {
        it.set_checked(j == i);
    }
    tlog!("sensitivity={s:?}");
    ui.sensitivity = s;
    ui.prefs.set_sensitivity(s);
    ui.prefs.save();
    rules_file::write_state(s, ui.paused, ui.drafts_on);
    send(Cmd::Sensitivity(s));
    send(Cmd::Dirty { rewalk: true });
    crate::settings_win::changed();
}


/// Mark thickness, colors and whether paragraph lines are drawn.
pub(crate) fn set_mark_style(ui: &mut Ui, thickness: f64, colors: [[f64; 3]; 4], bars: bool) {
    ui.prefs.thickness = thickness;
    ui.prefs.colors = colors;
    ui.prefs.bars = bars;
    ui.prefs.save();
    ui.overlay.set_style(thickness, colors);
    slop_platform::set_look(ui.prefs.look());
    EPOCH.fetch_add(1, Ordering::SeqCst);
    send(Cmd::Dirty { rewalk: true });
    crate::settings_win::changed();
}

/// How the model's flag is drawn: a line under the text, or a bar left of
/// the paragraph. The Chrome extension follows it through `settings.json`.
pub(crate) fn set_mark_kind(ui: &mut Ui, style: slop_platform::MarkStyle) {
    ui.prefs.mark_style = style.key().into();
    ui.prefs.mark_style_picked = true;
    let (t, c, b) = (ui.prefs.thickness, ui.prefs.colors, ui.prefs.bars);
    set_mark_style(ui, t, c, b);
}

/// Per-app choices from the settings window.
pub(crate) fn set_app_mode(bundle_id: String, mode: Option<bool>) {
    send(Cmd::SetAppMode { bundle_id, mode });
    send(Cmd::Dirty { rewalk: true });
    crate::settings_win::changed();
}

pub(crate) fn set_app_hidden(ui: &mut Ui, bundle_id: String, hidden: bool) {
    send(Cmd::SetAppHidden { bundle_id, hidden });
    EPOCH.fetch_add(1, Ordering::SeqCst);
    hide_all(ui);
    send(Cmd::Dirty { rewalk: true });
    crate::settings_win::changed();
}

/// Pick the model version (for slides and other apps alike).
pub(crate) fn pick_model(ui: &mut Ui, c: ModelChoice) {
    if let Some(root) = registry::root() {
        let entries = registry::list(&root);
        let sel = registry::select_one(c.0.as_ref().and_then(|n| entries.iter().find(|e| &e.name == n)));
        tlog!("models picked: slide={:?} other={:?}", sel.slide, sel.message);
        let _ = registry::save(&root, &sel);
    }
    refresh_models(ui);
}

pub(crate) fn refresh_models(_ui: &mut Ui) {
    send(Cmd::ReloadModels);
    send(Cmd::Dirty { rewalk: true });
    crate::settings_win::changed();
}

/// The rules file changed (a rule turned on or off): rescan.
pub(crate) fn rules_changed() {
    send(Cmd::Dirty { rewalk: false });
    crate::settings_win::changed();
}

/// "Set Up Chrome Extension…" (shows a message box: run it outside any
/// use of the UI state).
pub(crate) fn setup_chrome() {
    chrome_setup();
}

pub(crate) fn set_robot_color(ui: &mut Ui, on: bool) {
    ui.prefs.robot_color = on;
    ui.prefs.save();
    refresh_status(ui);
    crate::settings_win::changed();
}

/// Whether the "why" card opens on hover (off: only on a click).
pub(crate) fn set_hover_cards(ui: &mut Ui, on: bool) {
    ui.prefs.hover_cards = on;
    ui.prefs.save();
    ui.tooltip.hide();
    ui.hover = None;
    ui.hover_token += 1;
    crate::settings_win::changed();
}

pub(crate) fn set_pause_in_calls(ui: &mut Ui, on: bool) {
    ui.prefs.pause_in_calls = on;
    ui.prefs.save();
    if !on {
        ui.in_call = false;
        if ui.call_paused {
            ui.call_paused = false;
            pause_to(ui, false);
        }
    }
    crate::settings_win::changed();
}

/// A shortcut changed in Settings (None: turned off). Errors registering
/// it go to `shortcut_errors`.
pub(crate) fn set_shortcut(ui: &mut Ui, a: Action, sc: Option<Shortcut>) {
    let text = sc.map(|s| s.canonical()).unwrap_or_default();
    tlog!("shortcut {a:?} = {text:?}");
    match a {
        Action::PauseAll => ui.prefs.shortcut_pause_all = text,
        Action::PauseApp => ui.prefs.shortcut_pause_app = text,
    }
    ui.prefs.save();
    register_shortcuts(ui);
    crate::settings_win::changed();
}

/// Stop the shortcuts while Settings records a new one (so the keys reach
/// it), or start them again.
pub(crate) fn hold_shortcuts(ui: &mut Ui, hold: bool) {
    if hold {
        ui.shortcuts.clear();
    } else {
        register_shortcuts(ui);
    }
}

/// Run `f` on the main thread once the current message is handled.
pub(crate) fn later(f: impl FnOnce() + Send + 'static) {
    on_main(f);
}

/// Start a program without a console window (Explorer, Notepad).
pub(crate) fn open_with(exe: &str, arg: &std::path::Path) {
    spawn(exe, &[arg.as_os_str()]);
}

unsafe extern "system" fn win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        if !hwnd.0.is_null() {
            activated(hwnd);
        }
        return;
    }
    if hwnd.0.is_null() || id_object == OBJID_CURSOR.0 {
        return;
    }
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    // A window that came to the front still hidden (and was skipped by
    // `activated`) has now appeared.
    if event == EVENT_OBJECT_SHOW
        && id_object == OBJID_WINDOW.0
        && id_child == 0
        && pid != 0
        && pid != FRONT_PID.load(Ordering::Relaxed)
        && hwnd == GetForegroundWindow()
    {
        activated(hwnd);
        return;
    }
    // Only the app being read matters.
    if pid == 0 || pid != FRONT_PID.load(Ordering::Relaxed) {
        return;
    }
    let debug = DEBUG_SCROLL.load(Ordering::Relaxed);
    match event {
        EVENT_SYSTEM_MOVESIZESTART | EVENT_SYSTEM_MINIMIZESTART => {
            EPOCH.fetch_add(1, Ordering::SeqCst);
            with_ui(|ui| {
                fade_all(ui);
                hide_chip(ui);
            });
        }
        EVENT_SYSTEM_MOVESIZEEND | EVENT_SYSTEM_MINIMIZEEND => {
            EPOCH.fetch_add(1, Ordering::SeqCst);
            with_ui(fade_all);
            send(Cmd::Dirty { rewalk: true });
        }
        EVENT_OBJECT_LOCATIONCHANGE => {
            // The front window itself moved or resized (keyboard snapping,
            // maximize); location changes of carets and inner objects are
            // too frequent to follow.
            if id_object == OBJID_WINDOW.0 && id_child == 0 && hwnd == GetForegroundWindow() {
                if debug {
                    tlog!("event window moved");
                }
                EPOCH.fetch_add(1, Ordering::SeqCst);
                with_ui(|ui| {
                    fade_all(ui);
                    hide_chip(ui);
                });
                reflowed(true);
            }
        }
        EVENT_OBJECT_FOCUS => send(Cmd::Dirty { rewalk: true }),
        EVENT_OBJECT_CONTENTSCROLLED => scrolled(),
        // A scroll bar's position changed (keyboard scrolling, Page Down).
        EVENT_OBJECT_VALUECHANGE
            if id_object == OBJID_VSCROLL.0 || id_object == OBJID_HSCROLL.0 =>
        {
            scrolled()
        }
        EVENT_OBJECT_VALUECHANGE | EVENT_OBJECT_NAMECHANGE | EVENT_OBJECT_LIVEREGIONCHANGED => {
            reflowed(false)
        }
        EVENT_OBJECT_REORDER | EVENT_OBJECT_SHOW | EVENT_OBJECT_HIDE | EVENT_OBJECT_CREATE
        | EVENT_OBJECT_DESTROY => reflowed(true),
        _ => {}
    }
}

/// A scroll, and a pointer move, handed to the main thread and not yet run
/// there (later ones fold into it), and the latest pointer position.
static SCROLL_POSTED: AtomicBool = AtomicBool::new(false);
static MOVE_POSTED: AtomicBool = AtomicBool::new(false);
static MOVE_XY: AtomicU64 = AtomicU64::new(0);

/// Runs on its own thread (see `install_hooks`). Every mouse event in the
/// system waits for this to return, so it only notes what happened and
/// hands the work to the main thread, which may be busy drawing.
unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0 {
        let p = &*(lp.0 as *const MSLLHOOKSTRUCT);
        // So that input the hook doesn't see reads as typing (see
        // `platform::typed_within`).
        crate::platform::note_pointer(p.time);
        let m = wp.0 as u32;
        match m {
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => post_scroll(),
            // A press on the draft chip or its card is Tells' own (a
            // click or a drag of the chip), not a drag in the app; one
            // anywhere else closes the card.
            WM_LBUTTONDOWN => {
                if !chip::owns_point(p.pt.x, p.pt.y) {
                    DRAGGING.with(|d| d.set(true));
                    if chip::card_open() {
                        on_main(|| with_ui(|ui| ui.chip.close_card()));
                    }
                    let (x, y) = (p.pt.x as f64, p.pt.y as f64);
                    on_main(move || on_click(x, y));
                }
            }
            WM_LBUTTONUP => DRAGGING.with(|d| d.set(false)),
            WM_MOUSEMOVE => {
                if DRAGGING.with(|d| d.get()) {
                    // Scrollbar drags and drag-selections move text.
                    post_scroll();
                } else {
                    let xy = ((p.pt.x as u32 as u64) << 32) | p.pt.y as u32 as u64;
                    MOVE_XY.store(xy, Ordering::Relaxed);
                    if !MOVE_POSTED.swap(true, Ordering::AcqRel) {
                        on_main(|| {
                            MOVE_POSTED.store(false, Ordering::Release);
                            let xy = MOVE_XY.load(Ordering::Relaxed);
                            let (x, y) = ((xy >> 32) as u32 as i32, xy as u32 as i32);
                            on_mouse_moved(x as f64, y as f64);
                        });
                    }
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

fn post_scroll() {
    // Results read before this scroll are stale from now on.
    EPOCH.fetch_add(1, Ordering::SeqCst);
    if !SCROLL_POSTED.swap(true, Ordering::AcqRel) {
        on_main(|| {
            SCROLL_POSTED.store(false, Ordering::Release);
            scrolled();
        });
    }
}

fn install_hooks() {
    unsafe {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        for (a, b) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_LIVEREGIONCHANGED),
        ] {
            let h = SetWinEventHook(a, b, None, Some(win_event), 0, 0, flags);
            if h.is_invalid() {
                tlog!("hook: winevent {a:#x} failed");
            }
        }
    }
    // The mouse hook gets a thread of its own: Windows holds every mouse
    // event (a scroll wheel's too) until the hook's thread has run it, and
    // the main thread can be busy redrawing the underlines.
    let _ = std::thread::Builder::new()
        .name("tells-mouse".into())
        .spawn(|| unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            if SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0).is_err() {
                tlog!("hook: mouse failed");
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
}

/// Something scrolled. Fade out now; rescan once scrolling has been quiet
/// for SCROLL_QUIET (smooth scrolling keeps moving the page after the last
/// wheel event). The worker's settle check then waits for two agreeing
/// reads before the underlines fade back in.
fn scrolled() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let token = SCROLL_TOKEN.fetch_add(1, Ordering::SeqCst) + 1;
    // Gone at once: the text moves from the first wheel step, and lines
    // fading where it was look like they trail it.
    crate::motion_win::clear();
    with_ui(|ui| {
        ui.overlay.clear_now();
        ui.tooltip.hide();
        ui.hover = None;
        ui.hover_token += 1;
    });
    on_main_after(SCROLL_QUIET, move || {
        if SCROLL_TOKEN.load(Ordering::SeqCst) == token {
            send(Cmd::Dirty { rewalk: true });
        }
    });
}

/// Text changed or reflowed (typing, an edited field, a panel growing).
/// Rescan once it has been quiet for REFLOW_QUIET; nothing fades here: the
/// worker fades the underlines only if marked text outside the box being
/// typed in moved, so marks on other text stay visible while typing. When
/// changes keep coming for more than STORM_AFTER (streaming text, live
/// pages), the worker's regular passes (at most a second apart) refresh
/// the underlines in place.
fn reflowed(rewalk: bool) {
    let now = Instant::now();
    let start = BURST.with(|b| {
        let start = match b.get() {
            Some((start, last)) if now.duration_since(last) < BURST_GAP => start,
            _ => now,
        };
        b.set(Some((start, now)));
        start
    });
    if now.duration_since(start) > STORM_AFTER {
        send(if rewalk {
            Cmd::Restructured
        } else {
            Cmd::Dirty { rewalk }
        });
        return;
    }
    let token = REFLOW_TOKEN.fetch_add(1, Ordering::SeqCst) + 1;
    on_main_after(REFLOW_QUIET, move || {
        if REFLOW_TOKEN.load(Ordering::SeqCst) == token {
            send(Cmd::Changed { rewalk });
        }
    });
}

/// Show the "why" card (or, for a mark without one, its name and
/// explanation) for the mark at (`x`, `y`), if there is one there.
/// `click`: only the mark itself counts (in the bar style, the bar, not
/// the paragraph beside it).
fn open_card_at(ui: &mut Ui, x: f64, y: f64, click: bool) -> bool {
    let found = if click { ui.overlay.mark_clicked_at(x, y) } else { ui.overlay.mark_at(x, y) };
    let Some((hit, pl)) = found else {
        return false;
    };
    let card = pl.mark.card.clone();
    let (name, why) = (pl.mark.name.clone(), pl.mark.why.clone());
    ui.hover = Some(hit);
    // The "why" card, as on the Mac and in Chrome, when the mark has one;
    // else its name and explanation.
    match card {
        Some(card) => ui.tooltip.show_card(&card, x, y),
        None => ui.tooltip.show(&name, &why, x, y),
    }
    true
}

/// A left click anywhere. With hover cards off, a click on a mark (the
/// underlined words, or in the bar style the bar) opens its card, a second
/// click on it closes it, and any other click closes it. The click still
/// reaches the app underneath (the overlay and the card are
/// click-through). As in the browser extensions.
fn on_click(x: f64, y: f64) {
    with_ui(|ui| {
        if ui.prefs.hover_cards {
            return;
        }
        let again = ui.tooltip.is_shown()
            && ui.hover.is_some()
            && ui.overlay.mark_clicked_at(x, y).map(|(h, _)| h) == ui.hover;
        if again || !(ui.overlay.is_visible() && open_card_at(ui, x, y, true)) {
            ui.tooltip.hide();
            ui.hover = None;
        }
        ui.hover_token += 1;
    });
}

/// The pointer's screen position.
fn cursor() -> (f64, f64) {
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
    }
    (p.x as f64, p.y as f64)
}

/// The marks were drawn again (a fresh read, often several times a second,
/// mostly at the same places). A card that is open, or about to open,
/// stays as long as the pointer is still on the same mark: only the hit
/// rect follows the new position. Before, every redraw closed the card and
/// forgot the hovered mark, so a resting pointer lost its card or never
/// got one. As on the Mac and in the extensions.
fn keep_hover(ui: &mut Ui, x: f64, y: f64, before: Option<slop_platform::Mark>) {
    if ui.hover.is_none() {
        return;
    }
    let now = ui.overlay.mark_at(x, y).map(|(h, pl)| (h, pl.mark.clone()));
    match (now, before) {
        (Some((hit, m)), Some(b)) if m.same_card(&b) => ui.hover = Some(hit),
        // Click mode: the card stays until the next click.
        _ if !ui.prefs.hover_cards => {}
        _ => {
            ui.tooltip.hide();
            ui.hover = None;
            ui.hover_token += 1;
        }
    }
}

fn on_mouse_moved(x: f64, y: f64) {
    with_ui(|ui| {
        // Hover cards off: a click opens the card (`on_click`).
        if !ui.overlay.is_visible() || !ui.prefs.hover_cards {
            return;
        }
        let hit = ui.overlay.mark_at(x, y).map(|(h, _)| h);
        if hit == ui.hover {
            return;
        }
        ui.tooltip.hide();
        ui.hover = hit;
        ui.hover_token += 1;
        if hit.is_none() {
            return;
        }
        let token = ui.hover_token;
        on_main_after(HOVER_DELAY, move || {
            let (x, y) = cursor();
            with_ui(|ui| {
                if ui.hover_token != token {
                    return;
                }
                if ui.overlay.mark_at(x, y).map(|(h, _)| h) != ui.hover {
                    // Not on it any more without a move: the next move over
                    // a mark starts over.
                    ui.hover = None;
                    return;
                }
                open_card_at(ui, x, y, false);
            });
        });
    });
}
