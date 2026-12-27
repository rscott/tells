//! Main-thread side: menu bar, Accessibility onboarding, overlay, hover
//! tooltips and the system event hooks that drive rescans.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSImage, NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy,
    NSApplicationDidChangeScreenParametersNotification, NSEvent, NSEventMask, NSRunningApplication,
    NSWorkspace, NSWorkspaceApplicationKey, NSWorkspaceDidActivateApplicationNotification,
};
use objc2_foundation::{
    NSArray, NSData, NSPoint, NSRect, NSSize, NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSString, NSURL,
};
use slop_engine::Sensitivity;
use slop_model::registry;
use slop_platform::macos::{ax, observer, AxEvent, DraftChip, MacOverlay, Tooltip, WhyPanel};
use slop_platform::{Overlay, Rect};
use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::worker::{self, Cmd, Out, EPOCH};
use crate::shortcuts::{self, Action, Shortcut};
use crate::{icon, log, prefs, rules_file, setup, tlog};

const HOVER_DELAY: Duration = Duration::from_millis(300);
const SCROLL_QUIET: Duration = Duration::from_millis(400);
const REFLOW_QUIET: Duration = Duration::from_millis(250);
/// Changes closer together than this belong to one burst.
const BURST_GAP: Duration = Duration::from_millis(500);
const STORM_AFTER: Duration = Duration::from_secs(2);
static REFLOW_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCROLL_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
const TRUST_POLL: Duration = Duration::from_secs(2);
const SCREEN_PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
const PRIVACY_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

static TX: OnceLock<Sender<Cmd>> = OnceLock::new();
/// TELLS_DEBUG_SCROLL=1: log AX events, shows and hides.
static DEBUG_SCROLL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn send(c: Cmd) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(c);
    }
}

pub(crate) struct Menus {
    /// "Settings…" (Cmd-,): the settings window.
    settings: MenuItem,
    menu: Menu,
    /// Disabled first line: "Chrome: Likely AI, score 72. 2 of 15 paragraphs flagged".
    status: MenuItem,
    pause: MenuItem,
    sens: [CheckMenuItem; 3],
    /// "Check My Drafts": the chip on the text box being typed in.
    drafts: CheckMenuItem,
    /// "Pause in <App>": checked while Tells is paused in the front app
    /// (remembered per app).
    hide_app: CheckMenuItem,
    grant: MenuItem,
    screen: MenuItem,
    quit: MenuItem,
}

pub(crate) struct Ui {
    pub(crate) mtm: MainThreadMarker,
    overlay: MacOverlay,
    tooltip: Tooltip,
    /// "Check my drafts" chip and its card.
    chip: DraftChip,
    /// Where the chip was dragged to, per app id.
    chip_spots: std::collections::BTreeMap<String, slop_platform::ChipSpot>,
    /// The chip's typing check is scheduled.
    chip_ticking: bool,
    pub(crate) drafts_on: bool,
    /// The hover "why" card.
    why: WhyPanel,
    /// Tells is paused in the front app (its choice is remembered).
    pub(crate) app_hidden: bool,
    menus: Menus,
    _tray: Option<TrayIcon>,
    pub(crate) paused: bool,
    /// A call is on: the microphone was in use when last polled (and
    /// "pause during calls" is on).
    in_call: bool,
    /// Tells paused itself when this call started, and nobody has
    /// paused or resumed since. It resumes when the call ends; a
    /// manual Pause or Resume during the call holds instead.
    call_paused: bool,
    pub(crate) trusted: bool,
    /// "Grant Screen Recording…" is in the menu.
    screen_item_shown: bool,
    /// The browser extension handles the front window.
    covered: bool,
    /// The front window is read by screenshot + OCR.
    screenshot: bool,
    pub(crate) sensitivity: Sensitivity,
    /// Choices made in the menu or the settings window (saved).
    pub(crate) prefs: prefs::Prefs,
    /// Front app's name and the last scan's counts, for the menu bar.
    pub(crate) app_name: String,
    counts: (usize, crate::why::Tally),
    /// Hit rect of the mark under the cursor, and a token so a stale hover
    /// timer can tell it was superseded.
    hover: Option<Rect>,
    hover_token: u64,
    /// The app (pid) and window the marks on screen belong to: windows in
    /// front of it hide the marks under them.
    front: Option<(i32, Option<Rect>)>,
    /// What the menu bar title and status lines last showed: each scan
    /// posts its counts, and resetting unchanged menu items makes an open
    /// menu re-lay itself out and stutter.
    shown_status: Option<(String, String)>,
    /// What the menu bar robot last showed.
    shown_icon: Option<Robot>,
    /// The pause shortcuts registered with the system.
    shortcuts: shortcuts::Registered,
    /// Shortcuts that couldn't be registered, and why (for Settings).
    pub(crate) shortcut_errors: Vec<(Action, String)>,
    /// When each shortcut's action last ran: the menu's own key equivalent
    /// and the system shortcut can both fire for one press.
    last_toggle: [Option<Instant>; 2],
    /// Keeps notification observers and event monitors alive.
    _tokens: Vec<Retained<AnyObject>>,
    _observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// (start, last event) of the current burst of text/layout changes.
    static BURST: std::cell::Cell<Option<(Instant, Instant)>> = const { std::cell::Cell::new(None) };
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

fn on_main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

fn on_main_after(d: Duration, f: impl FnOnce() + Send + 'static) {
    let when = DispatchTime::NOW.time(d.as_nanos() as i64);
    let _ = DispatchQueue::main().after(when, f);
}

pub fn run() {
    log::init();
    DEBUG_SCROLL.store(
        std::env::var_os("TELLS_DEBUG_SCROLL").is_some(),
        Ordering::Relaxed,
    );
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let trusted = ax::is_trusted(true);
    let prefs = prefs::Prefs::load();
    let drafts_on = prefs.drafts;
    rules_file::write_state(prefs.sensitivity(), false, drafts_on);
    tlog!("start: trusted={trusted}");

    let (tx, rx) = mpsc::channel();
    let worker_tx = tx.clone();
    let _ = TX.set(tx);
    std::thread::Builder::new()
        .name("tells-worker".into())
        .spawn(move || worker::run(rx, worker_tx, trusted, post_from_worker))
        .expect("spawn worker");

    // Copy bundled models and the Chrome extension out of the app and
    // register the Chrome host, off the main thread so the menu bar icon
    // isn't held up.
    let _ = std::thread::Builder::new()
        .name("tells-setup".into())
        .spawn(run_setup);

    let menus = build_menu(trusted, &prefs);
    let mut overlay = MacOverlay::new(mtm);
    overlay.set_style(prefs.thickness, prefs.colors);
    slop_platform::set_look(prefs.look());
    let ui = Ui {
        mtm,
        overlay,
        tooltip: Tooltip::new(mtm),
        chip: DraftChip::new(mtm),
        chip_spots: prefs::chip_spots(),
        chip_ticking: false,
        drafts_on,
        why: WhyPanel::new(mtm),
        app_hidden: false,
        menus,
        _tray: None,
        paused: false,
        in_call: false,
        call_paused: false,
        trusted,
        screen_item_shown: false,
        covered: false,
        screenshot: false,
        sensitivity: prefs.sensitivity(),
        prefs,
        app_name: String::new(),
        counts: (0, Default::default()),
        hover: None,
        hover_token: 0,
        front: None,
        shown_status: None,
        shown_icon: None,
        shortcuts: shortcuts::Registered::new(),
        shortcut_errors: Vec::new(),
        last_toggle: [None, None],
        _tokens: Vec::new(),
        _observers: Vec::new(),
    };
    UI.with(|u| *u.borrow_mut() = Some(ui));
    with_ui(register_shortcuts);
    shortcuts::on_pressed(|id| on_main(move || on_shortcut(id)));

    // AX callbacks arrive on the main run loop.
    observer::set_handler(|ev| {
        if DEBUG_SCROLL.load(Ordering::Relaxed) {
            tlog!("ax event {ev:?}");
        }
        on_ax_event(ev)
    });

    fn on_ax_event(ev: AxEvent) { match ev {
        AxEvent::WindowMovedOrResized => {
            EPOCH.fetch_add(1, Ordering::SeqCst);
            with_ui(|ui| {
                fade_all(ui);
                ui.chip.hide();
            });
            send(Cmd::Dirty { rewalk: true });
        }
        AxEvent::FocusChanged | AxEvent::Structure => send(Cmd::Dirty { rewalk: true }),
        AxEvent::ElementMoved => scrolled(),
        AxEvent::ValueChanged => reflowed(false),
        AxEvent::LayoutChanged => reflowed(true),
    } }

    MenuEvent::set_event_handler(Some(std::sync::Arc::new(|e: MenuEvent| {
        let id = e.id.clone();
        on_main(move || on_menu(id));
    })));

    install_hooks(mtm);
    // Text under the marks moved (any key, the wheel, the app): gone at
    // once, then as a scroll.
    crate::motion_mac::start(|| {
        on_main(|| {
            tlog!("text under the marks moved");
            EPOCH.fetch_add(1, Ordering::SeqCst);
            with_ui(|ui| ui.overlay.clear_now());
            scrolled();
        })
    });
    poll_calls();
    poll_covers();
    poll_ext_settings();
    crate::safari_host::start();
    if let Some(dir) = std::env::var_os("TELLS_SETTINGS_SNAPSHOT") {
        on_main(move || crate::settings_mac::snapshot(std::path::Path::new(&dir)));
    }

    // The status item needs a running app; create it on the first loop turn.
    on_main(move || {
        with_ui(|ui| {
            let icon = Icon::from_rgba_with_scale(icon::rgba(), icon::SIZE, icon::SIZE, 2.0).ok();
            let mut b = TrayIconBuilder::new()
                .with_menu(Box::new(ui.menus.menu.clone()))
                .with_tooltip("Tells");
            if let Some(i) = icon {
                b = b.with_icon_templated(i);
            }
            match b.build() {
                Ok(t) => {
                    ui._tray = Some(t);
                    ui.shown_status = None;
                    ui.shown_icon = Some(Robot::Plain);
                    refresh_status(ui);
                }
                Err(e) => tlog!("tray: {e}"),
            }
        });
        if trusted {
            start_capture();
        } else {
            poll_trust();
        }
    });

    app.run();
}

fn run_setup() {
    match setup::run() {
        setup::Setup::Skipped => {}
        setup::Setup::NotInstalled(app) => {
            tlog!("setup: running from {}, not installed", app.display());
            on_main(|| {
                let Some(mtm) = MainThreadMarker::new() else { return };
                let quit = alert(
                    mtm,
                    "Move Tells to your Applications folder",
                    "Tells is running from the disk image (or a temporary copy macOS made \
                     of it). Drag Tells to Applications, then open it from there.",
                    &["Quit", "Keep Running"],
                );
                if quit == 0 {
                    NSApplication::sharedApplication(mtm).terminate(None);
                }
            });
        }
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
                send(Cmd::ReloadModels);
                send(Cmd::Dirty { rewalk: true });
            }
        }
    }
}

/// Modal alert in front of other apps. Returns the index of the button
/// clicked. Don't call it while holding the UI borrow.
fn alert(mtm: MainThreadMarker, title: &str, text: &str, buttons: &[&str]) -> isize {
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(title));
    a.setInformativeText(&NSString::from_str(text));
    for b in buttons {
        a.addButtonWithTitle(&NSString::from_str(b));
    }
    a.runModal() - NSAlertFirstButtonReturn
}

/// "Set Up Chrome Extension…": show the extension folder in Finder, open
/// Chrome's extensions page and say what to click.
fn chrome_setup() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(home) = setup::home() else { return };
    let dir = setup::extension_dir(&home);
    if !dir.join("manifest.json").is_file() {
        // Not copied yet (or deleted): try again now.
        let _ = setup::run();
    }
    if !dir.join("manifest.json").is_file() {
        alert(
            mtm,
            "No Chrome extension in this copy of Tells",
            "This build doesn't include the extension. In the Tells source it is \
             the extensions/chrome folder.",
            &["OK"],
        );
        return;
    }
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(&dir).status();
    let _ = std::process::Command::new("/usr/bin/open")
        .args(["-a", "Google Chrome", "chrome://extensions"])
        .status();
    alert(
        mtm,
        "Add Tells to Chrome",
        &format!(
            "On the Extensions page in Chrome:\n\n\
             1. Turn on Developer mode (top right).\n\
             2. Click Load unpacked.\n\
             3. Choose the chrome-extension folder (selected in Finder). In the \
             folder picker, press Cmd-Shift-G and paste:\n{}\n\n\
             A company-managed Chrome may not allow this; Tells then underlines \
             Chrome pages itself.",
            dir.display()
        ),
        &["OK"],
    );
}

/// The Safari extension's bundle id (Contents/PlugIns/TellsSafari.appex).
const SAFARI_EXTENSION_ID: &str = "com.rscott.tells.safari";

/// Open Safari's Extensions settings on Tells (SafariServices, loaded
/// here: nothing else in the app needs it). False when that isn't there.
fn show_safari_extension_settings() -> bool {
    extern "C" {
        fn dlopen(path: *const std::ffi::c_char, mode: i32) -> *mut std::ffi::c_void;
    }
    const RTLD_LAZY: i32 = 1;
    unsafe { dlopen(c"/System/Library/Frameworks/SafariServices.framework/SafariServices".as_ptr(), RTLD_LAZY) };
    let Some(cls) = objc2::runtime::AnyClass::get(c"SFSafariApplication") else {
        return false;
    };
    let id = NSString::from_str(SAFARI_EXTENSION_ID);
    let done = RcBlock::new(|_err: *mut AnyObject| {});
    unsafe {
        let _: () = objc2::msg_send![cls, showPreferencesForExtensionWithIdentifier: &*id, completionHandler: &*done];
    }
    true
}

/// "Set Up Safari Extension…": the extension comes inside Tells; Safari
/// only needs it turned on and allowed on websites.
fn safari_setup() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if !show_safari_extension_settings() {
        let _ = std::process::Command::new("/usr/bin/open").args(["-b", "com.apple.Safari"]).status();
    }
    alert(
        mtm,
        "Turn on Tells in Safari",
        "In Safari Settings, under Extensions:\n\n\
         1. Check the box next to Tells.\n\
         2. Click Edit Websites (or Always Allow on Every Website when Safari \
         asks) and allow Tells on all websites.\n\n\
         Then reload the page. Tells marks the page from inside Safari, and the \
         robot in Safari's toolbar shows what it found and the same settings as \
         this app.",
        &["OK"],
    );
}

fn post_from_worker(o: Out) {
    on_main(move || {
        with_ui(|ui| match o {
            Out::Show {
                epoch,
                marks,
                slow,
                front,
                typing_box,
            } => {
                if ui.paused || (epoch != EPOCH.load(Ordering::SeqCst) && !slow) {
                    return;
                }
                ui.front = front;
                update_covers(ui);
                if DEBUG_SCROLL.load(Ordering::Relaxed) {
                    tlog!("show {} marks", marks.len());
                }
                let marks: Vec<_> = if ui.prefs.bars {
                    marks
                } else {
                    marks.into_iter().filter(|m| m.kind == slop_platform::MarkKind::Underline).collect()
                };
                let p = NSEvent::mouseLocation();
                let before = ui.overlay.mark_at(p.x, p.y).map(|(_, pl)| pl.mark.clone());
                ui.overlay.show(&marks);
                keep_hover(ui, p, before);
                crate::motion_mac::watch(
                    marks
                        .iter()
                        .filter(|m| m.kind != slop_platform::MarkKind::Bar)
                        .map(|m| m.rect),
                    typing_box,
                    &ui.overlay.panel_windows(),
                );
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
                if ui.app_hidden != h {
                    ui.app_hidden = h;
                    ui.menus.hide_app.set_checked(h);
                    refresh_status(ui);
                }
            }
            Out::NeedsScreenCapture => {
                if !ui.screen_item_shown {
                    ui.screen_item_shown = true;
                    let _ = ui.menus.menu.insert(&ui.menus.screen, 2);
                }
            }
        })
    });
}

/// What the menu bar robot shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Robot {
    Plain,
    /// Dimmed, with pause bars for an eye: paused everywhere, for a call,
    /// or in the app in front.
    Paused,
    /// Visor, ears and lens in the verdict's purple.
    Verdict(slop_platform::Verdict),
}

/// Shows the plain or paused template robot, or the robot with its visor,
/// ears and lens in the verdict's purple (full for Likely, softer for
/// Possibly). A colored icon can't be a template image, so its ink is
/// drawn black or white to match the menu bar's appearance each time it
/// draws (the menu bar can be light in dark mode, by wallpaper).
fn set_robot(t: &TrayIcon, look: Robot) {
    let v = match look {
        Robot::Plain | Robot::Paused => {
            let px = if look == Robot::Paused { icon::rgba_paused_template() } else { icon::rgba() };
            let icon = Icon::from_rgba_with_scale(px, icon::SIZE, icon::SIZE, 2.0).ok();
            let _ = t.set_icon_templated(icon);
            return;
        }
        Robot::Verdict(v) => v,
    };
    let (Some(mtm), Some(item)) = (MainThreadMarker::new(), t.ns_status_item()) else {
        return;
    };
    let Some(button) = item.button(mtm) else { return };
    let pt = icon::SIZE as f64 / 2.0;
    let make = |ink: [u8; 3], dark: bool| -> Option<Retained<NSImage>> {
        let color = icon::verdict_color(v, dark);
        let png = encode_png(&icon::rgba_colored(icon::SIZE, ink, Some(color)), icon::SIZE)?;
        let img = NSImage::initWithData(NSImage::alloc(), &NSData::from_vec(png))?;
        img.setSize(NSSize::new(pt, pt));
        Some(img)
    };
    let (Some(on_light), Some(on_dark)) = (make([0, 0, 0], false), make([255, 255, 255], true)) else {
        return;
    };
    let draw = RcBlock::new(move |rect: NSRect| -> Bool {
        let dark = unsafe {
            let names = NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]);
            NSAppearance::currentDrawingAppearance()
                .bestMatchFromAppearancesWithNames(&names)
                .is_some_and(|n| n.isEqualToString(NSAppearanceNameDarkAqua))
        };
        let img = if dark { &on_dark } else { &on_light };
        img.drawInRect(rect);
        Bool::YES
    });
    let img = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(pt, pt), false, &draw);
    img.setTemplate(false);
    button.setImage(Some(&img));
}

fn encode_png(rgba: &[u8], px: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, px, px);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().ok()?.write_image_data(rgba).ok()?;
    Some(out)
}

/// Menu bar robot, title and first menu line. Counts and the app's name
/// only. The robot takes the verdict color while something in view is
/// flagged, as on the iPhone (no score in the menu bar), and dims with
/// pause bars for an eye while paused. Title: "!" while Accessibility is
/// missing, else empty.
fn refresh_status(ui: &mut Ui) {
    let (paragraphs, tally) = ui.counts;
    let (title, line) = if !ui.trusted {
        (
            "!".to_string(),
            "Needs Accessibility permission".to_string(),
        )
    } else if ui.paused {
        (String::new(), "Paused".to_string())
    } else if ui.app_hidden {
        let app = if ui.app_name.is_empty() { "this app" } else { ui.app_name.as_str() };
        (String::new(), format!("Paused in {app}"))
    } else {
        let app = if ui.app_name.is_empty() {
            "Front window"
        } else {
            ui.app_name.as_str()
        };
        let line = if ui.covered {
            format!("{app}: underlined by the Tells extension")
        } else if paragraphs == 0 && tally.flagged == 0 {
            format!("{app}: no readable text")
        } else {
            crate::why::status_line(app, paragraphs, ui.screenshot, &tally)
        };
        (String::new(), line)
    };
    let look = if ui.trusted && (ui.paused || ui.app_hidden) {
        Robot::Paused
    } else if ui.prefs.robot_color && ui.trusted && !ui.covered && tally.flagged > 0 {
        Robot::Verdict(tally.verdict)
    } else {
        Robot::Plain
    };
    if ui.shown_icon != Some(look) {
        if let Some(t) = &ui._tray {
            set_robot(t, look);
            ui.shown_icon = Some(look);
        }
    }
    let app = if ui.app_name.is_empty() { "This App".to_string() } else { ui.app_name.clone() };
    ui.menus.hide_app.set_text(format!("Pause in {app}"));
    let old = ui.shown_status.clone().unwrap_or_default();
    if ui.shown_status.is_none() || old.0 != title {
        if let Some(t) = &ui._tray {
            t.set_title(if title.is_empty() { None } else { Some(title.clone()) });
        }
    }
    if ui.shown_status.is_none() || old.1 != line {
        ui.menus.status.set_text(&line);
    }
    ui.shown_status = Some((title, line));
}

/// Fade the underlines out until fresh positions come in (scroll, reflow,
/// window move). Results computed before this are stale: bump EPOCH first.
fn fade_all(ui: &mut Ui) {
    crate::motion_mac::clear();
    ui.overlay.fade_out();
    ui.tooltip.hide();
    ui.why.hide();
    ui.hover = None;
    ui.hover_token += 1;
}

#[track_caller]
fn hide_all(ui: &mut Ui) {
    crate::motion_mac::clear();
    if DEBUG_SCROLL.load(Ordering::Relaxed) && ui.overlay.is_visible() {
        tlog!(
            "hide_all from line {}",
            std::panic::Location::caller().line()
        );
    }
    ui.overlay.hide();
    ui.tooltip.hide();
    ui.chip.hide();
    ui.why.hide();
    ui.hover = None;
    ui.hover_token += 1;
}

fn start_capture() {
    send(Cmd::Trusted);
    let ws = NSWorkspace::sharedWorkspace();
    if let Some(app) = ws.frontmostApplication() {
        activated(&app);
    }
}

fn activated(app: &NSRunningApplication) {
    let pid = app.processIdentifier();
    if pid == std::process::id() as i32 {
        return;
    }
    let bundle_id = app
        .bundleIdentifier()
        .map(|s| s.to_string())
        .unwrap_or_default();
    let name = app
        .localizedName()
        .map(|s| s.to_string())
        .unwrap_or_default();
    prefs::note_app(&bundle_id, &name);
    EPOCH.fetch_add(1, Ordering::SeqCst);
    with_ui(|ui| {
        hide_all(ui);
        ui.app_name = name;
        ui.counts = (0, Default::default());
        refresh_status(ui);
    });
    send(Cmd::Activated { pid, bundle_id });
}

/// While untrusted, re-check every 2 s. Stops once granted.
fn poll_trust() {
    on_main_after(TRUST_POLL, || {
        if ax::is_trusted(false) {
            tlog!("accessibility granted");
            with_ui(|ui| {
                ui.trusted = true;
                let _ = ui.menus.menu.remove(&ui.menus.grant);
                refresh_status(ui);
            });
            start_capture();
        } else {
            poll_trust();
        }
    });
}

fn build_menu(trusted: bool, prefs: &prefs::Prefs) -> Menus {
    let drafts_on = prefs.drafts;
    let sens_i = match prefs.sensitivity() {
        Sensitivity::Low => 0,
        Sensitivity::Normal => 1,
        Sensitivity::High => 2,
    };
    let menu = Menu::new();
    let status = MenuItem::new(
        if trusted {
            "Starting…"
        } else {
            "Needs Accessibility permission"
        },
        false,
        None,
    );
    let grant = MenuItem::new("Grant Accessibility…", true, None);
    let screen = MenuItem::new("Grant Screen Recording (for Google Docs)…", true, None);
    let sens = [
        CheckMenuItem::new("Low", true, sens_i == 0, None),
        CheckMenuItem::new("Normal", true, sens_i == 1, None),
        CheckMenuItem::new("High", true, sens_i == 2, None),
    ];
    let sub =
        Submenu::with_items("Sensitivity", true, &[&sens[0], &sens[1], &sens[2]]).expect("submenu");
    let settings = MenuItem::new(
        "Settings…",
        true,
        Some(tray_icon::menu::accelerator::Accelerator::new(
            tray_icon::menu::accelerator::Modifiers::META,
            tray_icon::menu::accelerator::Code::Comma,
        )),
    );
    let drafts = CheckMenuItem::new("Check My Drafts", true, drafts_on, None);
    let (all_sc, app_sc) = prefs.shortcuts();
    let pause = MenuItem::new("Pause", true, all_sc.map(|s| s.accelerator()));
    let hide_app = CheckMenuItem::new("Pause in This App", true, false, app_sc.map(|s| s.accelerator()));
    let quit = MenuItem::new("Quit Tells", true, None);
    let _ = menu.append_items(&[&status, &PredefinedMenuItem::separator()]);
    if !trusted {
        let _ = menu.append(&grant);
    }
    let _ = menu.append_items(&[
        &pause,
        &hide_app,
        &drafts,
        &sub,
        &PredefinedMenuItem::separator(),
        &settings,
        &quit,
    ]);
    Menus {
        settings,
        menu,
        status,
        pause,
        sens,
        drafts,
        hide_app,
        grant,
        screen,
        quit,
    }
}

/// A model pick in Settings > Models: the version that judges
/// everything (decks with its slide head, the rest with its message
/// head), or none.
#[derive(Clone)]
pub(crate) struct ModelChoice(pub Option<String>);

fn on_menu(id: MenuId) {
    with_ui(|ui| {
        let m = &ui.menus;
        if id == *m.quit.id() {
            NSApplication::sharedApplication(ui.mtm).terminate(None);
        } else if id == *m.settings.id() {
            on_main(crate::settings_mac::open);
        } else if id == *m.pause.id() {
            run_action(ui, Action::PauseAll);
        } else if id == *m.drafts.id() {
            let on = m.drafts.is_checked();
            set_drafts(ui, on);
        } else if id == *m.hide_app.id() {
            // The menu has already flipped its check mark: undo that, the
            // toggle sets it.
            let h = m.hide_app.is_checked();
            m.hide_app.set_checked(!h);
            run_action(ui, Action::PauseApp);
        } else if id == *m.grant.id() {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(PRIVACY_URL)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        } else if id == *m.screen.id() {
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(SCREEN_PRIVACY_URL)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        } else if let Some(i) = m.sens.iter().position(|s| *s.id() == id) {
            let s = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High][i];
            set_sensitivity(ui, s);
        }
    });
}

/// A pause shortcut, or its menu item: toggle. One press can arrive both
/// as the menu's key equivalent and as the system shortcut; the second
/// within 300 ms is the same press.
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
        Action::PauseApp => toggle_app_pause(ui),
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

/// Pause or resume Tells in the app in front, and remember it for that app.
fn toggle_app_pause(ui: &mut Ui) {
    let h = !ui.app_hidden;
    ui.app_hidden = h;
    ui.menus.hide_app.set_checked(h);
    send(Cmd::HideApp(h));
    if h {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        hide_all(ui);
    }
    refresh_status(ui);
    send(Cmd::Dirty { rewalk: true });
}

/// Register the saved shortcuts with the system and show them in the menu.
fn register_shortcuts(ui: &mut Ui) {
    let (all, app) = ui.prefs.shortcuts();
    ui.shortcut_errors = ui.shortcuts.set(all, app);
    let _ = ui.menus.pause.set_accelerator(all.map(|s| s.accelerator()));
    let _ = ui.menus.hide_app.set_accelerator(app.map(|s| s.accelerator()));
}

/// A shortcut changed in Settings (None: turned off). Returns the errors
/// registering it gave, as `shortcut_errors`.
pub(crate) fn set_shortcut(ui: &mut Ui, a: Action, sc: Option<Shortcut>) {
    let text = sc.map(|s| s.canonical()).unwrap_or_default();
    tlog!("shortcut {a:?} = {text:?}");
    match a {
        Action::PauseAll => ui.prefs.shortcut_pause_all = text,
        Action::PauseApp => ui.prefs.shortcut_pause_app = text,
    }
    ui.prefs.save();
    register_shortcuts(ui);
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

// Shared by the menu and the settings window: each keeps the other, the
// worker and the saved settings in step.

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

pub(crate) fn set_sensitivity(ui: &mut Ui, s: Sensitivity) {
    for (j, it) in ui.menus.sens.iter().enumerate() {
        it.set_checked(j == [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High]
            .iter()
            .position(|x| *x == s)
            .unwrap_or(1));
    }
    tlog!("sensitivity={s:?}");
    ui.sensitivity = s;
    ui.prefs.set_sensitivity(s);
    ui.prefs.save();
    rules_file::write_state(s, ui.paused, ui.drafts_on);
    send(Cmd::Sensitivity(s));
    send(Cmd::Dirty { rewalk: true });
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


/// Mark thickness, colors and whether margin bars are drawn.
pub(crate) fn set_mark_style(ui: &mut Ui, thickness: f64, colors: [[f64; 3]; 4], bars: bool) {
    ui.prefs.thickness = thickness;
    ui.prefs.colors = colors;
    ui.prefs.bars = bars;
    ui.prefs.save();
    ui.overlay.set_style(thickness, colors);
    slop_platform::set_look(ui.prefs.look());
    EPOCH.fetch_add(1, Ordering::SeqCst);
    send(Cmd::Dirty { rewalk: true });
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
}

pub(crate) fn set_app_hidden(ui: &mut Ui, bundle_id: String, hidden: bool) {
    send(Cmd::SetAppHidden { bundle_id, hidden });
    EPOCH.fetch_add(1, Ordering::SeqCst);
    hide_all(ui);
    send(Cmd::Dirty { rewalk: true });
}

/// Pick the model version (for slides and other apps alike).
pub(crate) fn pick_model(_ui: &mut Ui, c: ModelChoice) {
    if let Some(root) = registry::root() {
        let entries = registry::list(&root);
        let sel = registry::select_one(c.0.as_ref().and_then(|n| entries.iter().find(|e| &e.name == n)));
        tlog!("models picked: slide={:?} other={:?}", sel.slide, sel.message);
        let _ = registry::save(&root, &sel);
    }
    send(Cmd::ReloadModels);
    send(Cmd::Dirty { rewalk: true });
}

/// The rules file changed (a rule turned on or off): rescan.
pub(crate) fn rules_changed() {
    send(Cmd::Dirty { rewalk: false });
}

pub(crate) fn open_privacy(screen: bool) {
    let url = if screen { SCREEN_PRIVACY_URL } else { PRIVACY_URL };
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

pub(crate) fn setup_safari() {
    on_main(safari_setup);
}

pub(crate) fn setup_chrome() {
    on_main(chrome_setup);
}

pub(crate) fn set_robot_color(ui: &mut Ui, on: bool) {
    ui.prefs.robot_color = on;
    ui.prefs.save();
    refresh_status(ui);
}

/// Whether the "why" card opens on hover (off: only on a click).
pub(crate) fn set_hover_cards(ui: &mut Ui, on: bool) {
    ui.prefs.hover_cards = on;
    ui.prefs.save();
    ui.tooltip.hide();
    ui.why.hide();
    ui.hover = None;
    ui.hover_token += 1;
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
}

pub(crate) fn refresh_models(_ui: &mut Ui) {
    send(Cmd::ReloadModels);
    send(Cmd::Dirty { rewalk: true });
}

/// Run `f` on the main thread after the current event.
pub(crate) fn on_main_later(f: fn()) {
    on_main(f);
}

/// How often windows in front of the marked one are looked up while marks
/// are showing (one window-server call, about a millisecond).
const COVER_POLL: Duration = Duration::from_millis(250);

/// Hide marks under any window that is in front of the window they're on:
/// dialogs, menus, other apps' windows. They come up without telling the
/// app being read, so look on a timer as well as at each new set of marks.
fn poll_covers() {
    on_main_after(COVER_POLL, || {
        with_ui(|ui| {
            if ui.overlay.is_visible() {
                update_covers(ui);
            }
        });
        poll_covers();
    });
}

fn update_covers(ui: &mut Ui) {
    let covers = match ui.front {
        Some((pid, win)) => slop_platform::macos::ocr::windows_above(
            pid,
            win,
            std::process::id() as i32,
        ),
        None => Vec::new(),
    };
    ui.overlay.set_covers(&covers);
    // A card open on a mark that just went under a window goes too.
    if let Some(h) = ui.hover {
        if ui.overlay.is_covered(&h) {
            ui.tooltip.hide();
            ui.why.hide();
            ui.hover = None;
            ui.hover_token += 1;
        }
    }
}

/// How often a change asked for in a browser extension's popup is looked
/// for (one stat of a file that is usually missing).
const EXT_SETTINGS_POLL: Duration = Duration::from_millis(500);

/// Apply settings changed in a browser extension's toolbar popup, as if
/// picked in the menu or the settings window.
fn poll_ext_settings() {
    on_main_after(EXT_SETTINGS_POLL, || {
        if let Some(c) = crate::ext_settings::take() {
            tlog!("settings from a browser extension: {c:?}");
            with_ui(|ui| apply_ext_settings(ui, &c));
            crate::settings_mac::refresh();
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
        set_drafts(ui, d);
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

/// Every 2 s: pause marks while the microphone is in use (a call or a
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
}

/// Run `f` with the UI state (main thread).
pub(crate) fn with_state(f: impl FnOnce(&mut Ui)) {
    with_ui(f)
}

fn install_hooks(mtm: MainThreadMarker) {
    let mut tokens: Vec<Retained<AnyObject>> = Vec::new();
    let mut observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> = Vec::new();
    let main_q = NSOperationQueue::mainQueue();

    // Frontmost app changed: re-target the AX observer.
    let ws_center = NSWorkspace::sharedWorkspace().notificationCenter();
    let block = RcBlock::new(|n: NonNull<NSNotification>| {
        let n = unsafe { n.as_ref() };
        let app = n
            .userInfo()
            .and_then(|i| i.objectForKey(unsafe { NSWorkspaceApplicationKey }))
            .and_then(|o| o.downcast::<NSRunningApplication>().ok());
        if let Some(app) = app {
            activated(&app);
        }
    });
    let t = unsafe {
        ws_center.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidActivateApplicationNotification),
            None,
            Some(&main_q),
            &block,
        )
    };
    observers.push(t);

    // Displays changed: rebuild the per-screen panels.
    let block = RcBlock::new(|_n: NonNull<NSNotification>| {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        with_ui(|ui| {
            hide_all(ui);
            ui.overlay.screens_changed();
        });
        send(Cmd::Dirty { rewalk: true });
    });
    let t = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            Some(&main_q),
            &block,
        )
    };
    observers.push(t);

    // Scrolling moves text without any AX notification: fade out, re-read
    // once it's quiet.
    let block = RcBlock::new(|_e: NonNull<NSEvent>| scrolled());
    if let Some(t) =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::ScrollWheel, &block)
    {
        tokens.push(t);
    }
    // Scrollbar drags and drag-selections move text too.
    let block = RcBlock::new(|_e: NonNull<NSEvent>| scrolled());
    if let Some(t) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDragged,
        &block,
    ) {
        tokens.push(t);
    }

    // Keyboard scrolling and typing are not watched (security tools treat
    // a global key monitor as keylogging): motion_mac notices the text
    // under the marks moving after any input, and the worker's thumbnail
    // check the window's content changing.

    // "Check my drafts": a click on the chip (our own non-activating
    // panel, so the app being typed in keeps focus) opens or closes its
    // card. Mouse clicks only; no key events are watched.
    // A press starts a drag; it's a click (the card) if the pointer barely
    // moved by the time it's released, else the chip lands where dropped
    // and that spot is remembered for the app.
    let block = RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        let n = unsafe { e.as_ref() }.windowNumber();
        with_ui(|ui| {
            if ui.chip.is_chip_window(n) {
                ui.chip.drag_begin(NSEvent::mouseLocation());
            }
        });
        e.as_ptr()
    });
    if let Some(t) = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &block)
    } {
        tokens.push(t);
    }
    let block = RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        with_ui(|ui| {
            if ui.chip.is_dragging() {
                ui.chip.drag_move(NSEvent::mouseLocation());
            }
        });
        e.as_ptr()
    });
    if let Some(t) = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDragged, &block)
    } {
        tokens.push(t);
    }
    let block = RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        with_ui(|ui| {
            if !ui.chip.is_dragging() {
                return;
            }
            match ui.chip.drag_end() {
                None => ui.chip.toggle_card(),
                Some(spot) => {
                    let app = ui.chip.app().unwrap_or_default().to_string();
                    match spot {
                        Some(s) => ui.chip_spots.insert(app.clone(), s),
                        None => ui.chip_spots.remove(&app),
                    };
                    prefs::set_chip_spot(&app, spot);
                }
            }
        });
        e.as_ptr()
    });
    if let Some(t) = unsafe {
        NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseUp, &block)
    } {
        tokens.push(t);
    }
    // A click anywhere else closes the card. With hover cards off, a click
    // on a mark opens its "why" card.
    let block = RcBlock::new(|_e: NonNull<NSEvent>| on_click());
    if let Some(t) =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::LeftMouseDown, &block)
    {
        tokens.push(t);
    }

    // Hover: hit-test our own rects (the overlay itself is click-through).
    let block = RcBlock::new(|_e: NonNull<NSEvent>| on_mouse_moved());
    if let Some(t) =
        NSEvent::addGlobalMonitorForEventsMatchingMask_handler(NSEventMask::MouseMoved, &block)
    {
        tokens.push(t);
    }

    let _ = mtm;
    with_ui(|ui| {
        ui._tokens = tokens;
        ui._observers = observers;
    });
}

/// Something scrolled. Fade out now; rescan only once scrolling has been
/// quiet for SCROLL_QUIET, since smooth scrolling and momentum keep moving
/// the page after the last event and Chrome reports positions late. The
/// worker's settle check then waits for two agreeing reads before the
/// underlines fade back in.
fn scrolled() {
    // Results computed before this scroll are stale.
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let token = SCROLL_TOKEN.fetch_add(1, Ordering::SeqCst) + 1;
    with_ui(fade_all);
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
        send(Cmd::Dirty { rewalk });
        return;
    }
    let token = REFLOW_TOKEN.fetch_add(1, Ordering::SeqCst) + 1;
    on_main_after(REFLOW_QUIET, move || {
        if REFLOW_TOKEN.load(Ordering::SeqCst) == token {
            send(Cmd::Changed { rewalk });
        }
    });
}

/// How long the card stays after the pointer leaves its mark, so it can
/// be moved onto.
const CARD_GRACE: Duration = Duration::from_millis(350);

/// How often the draft chip checks whether keys are going, and how long
/// after the last key it stays faded.
const CHIP_TICK: Duration = Duration::from_millis(250);
const CHIP_TYPING_SECS: f64 = 1.0;

/// Fade the chip while the person types (the time since the last key
/// press only; no key is read), until it's hidden.
fn chip_tick() {
    with_ui(|ui| {
        if !ui.chip.is_shown() {
            ui.chip_ticking = false;
            return;
        }
        ui.chip.set_faded(ax::seconds_since_key_press() < CHIP_TYPING_SECS);
        on_main_after(CHIP_TICK, chip_tick);
    });
}

/// Whether the pointer is on the open "why" card (or just around it).
fn on_card(ui: &Ui, p: NSPoint) -> bool {
    ui.why
        .frame()
        .is_some_and(|f| Rect::new(f.x - 6.0, f.y - 6.0, f.w + 12.0, f.h + 12.0).contains(p.x, p.y))
}

/// Close the card after CARD_GRACE unless the pointer has reached it by
/// then or moved onto a mark again.
fn close_card_soon(ui: &Ui) {
    if !ui.why.is_visible() {
        return;
    }
    let token = ui.hover_token;
    on_main_after(CARD_GRACE, move || {
        with_ui(|ui| {
            if ui.hover_token == token && !on_card(ui, NSEvent::mouseLocation()) {
                ui.why.hide();
            }
        });
    });
}

/// The marks were drawn again (a fresh read, about twice a second while
/// the app is in front, mostly at the same places). A card that is open,
/// or about to open, stays as long as the pointer is still on the same
/// mark: only the hit rect follows the new position. Before, every redraw
/// forgot the hovered mark, so a card waiting out HOVER_DELAY never
/// opened while the pointer rested. As in the extensions, which keep the
/// card across redraws.
fn keep_hover(ui: &mut Ui, p: NSPoint, before: Option<slop_platform::Mark>) {
    if ui.hover.is_none() || on_card(ui, p) {
        return;
    }
    let now = ui.overlay.mark_at(p.x, p.y).map(|(h, pl)| (h, pl.mark.clone()));
    match (now, before) {
        (Some((hit, m)), Some(b)) if m.same_card(&b) => ui.hover = Some(hit),
        // Click mode: the card stays until the next click.
        _ if !ui.prefs.hover_cards => {}
        // The pointer is off the mark now (the text moved under it): as if
        // it had moved off.
        _ => {
            ui.tooltip.hide();
            ui.hover = None;
            ui.hover_token += 1;
            close_card_soon(ui);
        }
    }
}

fn on_mouse_moved() {
    with_ui(|ui| {
        // Over the draft chip: its full label, at full strength.
        if let Some(f) = ui.chip.frame() {
            let p = NSEvent::mouseLocation();
            ui.chip.set_hover(f.contains(p.x, p.y));
        }
        if !ui.overlay.is_visible() {
            return;
        }
        // Hover cards off: a click opens the card (`on_click`).
        if !ui.prefs.hover_cards {
            return;
        }
        let p = NSEvent::mouseLocation();
        // On the card: keep it.
        if on_card(ui, p) {
            return;
        }
        let hit = ui.overlay.mark_at(p.x, p.y).map(|(h, _)| h);
        if hit == ui.hover {
            return;
        }
        ui.tooltip.hide();
        ui.hover = hit;
        ui.hover_token += 1;
        let token = ui.hover_token;
        if hit.is_none() {
            // Leave the card up briefly so the pointer can reach it.
            close_card_soon(ui);
            return;
        }
        on_main_after(HOVER_DELAY, move || {
            with_ui(|ui| {
                if ui.hover_token != token {
                    return;
                }
                let p = NSEvent::mouseLocation();
                if ui.overlay.mark_at(p.x, p.y).map(|(h, _)| h) != ui.hover {
                    // Not on it any more without a move (faded, redrawn
                    // elsewhere): the next move over a mark starts over.
                    ui.hover = None;
                    return;
                }
                open_card_at(ui, p, false);
            });
        });
    });
}

/// Open the "why" card (or, for a mark without one, its name and
/// explanation) for the mark at `p`, if there is one there. `click`: only
/// the mark itself counts (in the bar style, the bar, not the paragraph).
fn open_card_at(ui: &mut Ui, p: NSPoint, click: bool) -> bool {
    let found = if click { ui.overlay.mark_clicked_at(p.x, p.y) } else { ui.overlay.mark_at(p.x, p.y) };
    let Some((hit, pl)) = found else {
        return false;
    };
    let screen = ui.overlay.screen_at(p.x, p.y).unwrap_or(hit);
    let card = pl.mark.card.clone();
    let (name, why) = (pl.mark.name.clone(), pl.mark.why.clone());
    ui.hover = Some(hit);
    match card {
        Some(card) => {
            if ui.why.showing() != Some(&*card) {
                ui.tooltip.hide();
                ui.why.show(&card, p, screen);
            }
        }
        None => {
            ui.why.hide();
            ui.tooltip.show(&name, &why, p, screen);
        }
    }
    true
}

/// A click outside Tells' own windows. With hover cards off, a click on a
/// mark (the underlined words, or in the bar style the bar) opens its
/// card, a second click on it closes it, and a click anywhere else closes
/// it. The click still reaches the app underneath (the overlay is
/// click-through). As in the browser extensions.
fn on_click() {
    with_ui(|ui| {
        ui.chip.close_card();
        if ui.prefs.hover_cards {
            return;
        }
        let p = NSEvent::mouseLocation();
        let open = ui.why.is_visible() || ui.tooltip.is_visible();
        let again = open
            && ui.hover.is_some()
            && ui.overlay.mark_clicked_at(p.x, p.y).map(|(h, _)| h) == ui.hover;
        if again || !(ui.overlay.is_visible() && open_card_at(ui, p, true)) {
            ui.tooltip.hide();
            ui.why.hide();
            ui.hover = None;
        }
        ui.hover_token += 1;
    });
}
