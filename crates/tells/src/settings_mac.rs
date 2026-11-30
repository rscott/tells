//! The settings window (Mac): plain AppKit from Rust. Tabs for General,
//! Apps, Models, Marks, Rules and Privacy. Every control goes through the
//! same functions as the menu bar (`ui::set_*`), so the two stay in step
//! and every choice is saved.

use std::cell::RefCell;
use std::collections::HashMap;

use objc2::rc::Retained;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSButton, NSColor, NSColorWell, NSControl,
    NSControlStateValueOff, NSControlStateValueOn, NSFont, NSFontWeightSemibold, NSPopUpButton,
    NSScrollView, NSSlider, NSTextField, NSView, NSWindow,
    NSWindowStyleMask,
};
use objc2_foundation::{NSObject, NSPoint, NSRect, NSSize, NSString};
use slop_engine::Sensitivity;
use slop_model::registry::{self, Pick};

use crate::shortcuts::{self, Action as Key, Shortcut};
use crate::ui::{self, ModelChoice};
use crate::{prefs, rules_file, tlog};

const W: f64 = 820.0;
const H: f64 = 580.0;
/// Sidebar width; panes fill the rest.
const SIDEBAR: f64 = 210.0;
const CW: f64 = W - SIDEBAR;
/// Room taken by the window's title bar (content runs under it).
const TOP: f64 = 52.0;
const PAD: f64 = 28.0;
const LABEL_W: f64 = 170.0;

/// The sidebar: (title, SF Symbol).
const SECTIONS: [(&str, &str); 6] = [
    ("General", "gearshape"),
    ("Apps", "square.grid.2x2"),
    ("Models", "cpu"),
    ("Marks", "paintbrush"),
    ("Rules", "list.bullet.rectangle"),
    ("Privacy", "hand.raised"),
];

type Action = Box<dyn Fn(&NSControl)>;

thread_local! {
    static WINDOW: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
    static ACTIONS: RefCell<HashMap<isize, Action>> = RefCell::new(HashMap::new());
    static NEXT_TAG: std::cell::Cell<isize> = const { std::cell::Cell::new(1) };
    /// The section shown.
    static SELECTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The shortcut being recorded, and the key monitor doing it.
    static RECORDING: RefCell<Option<(Key, Retained<objc2::runtime::AnyObject>)>> = const { RefCell::new(None) };
}

define_class!(
    /// Receives every control's action and runs the closure registered
    /// under the control's tag.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TellsSettingsTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(act:))]
        fn act(&self, sender: &NSControl) {
            let tag = sender.tag();
            // Take the closure out while it runs: it may rebuild the window.
            let f = ACTIONS.with(|a| a.borrow_mut().remove(&tag));
            if let Some(f) = f {
                f(sender);
                ACTIONS.with(|a| {
                    a.borrow_mut().entry(tag).or_insert(f);
                });
            }
        }
    }
);

define_class!(
    /// A view laid out top-down.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TellsFlippedView"]
    struct Flipped;

    impl Flipped {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn target(mtm: MainThreadMarker) -> Retained<Target> {
    TARGET.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| unsafe { msg_send![Target::alloc(mtm), init] })
            .clone()
    })
}

/// Hook a control up to `f`.
fn on(control: &NSControl, f: impl Fn(&NSControl) + 'static) {
    let tag = NEXT_TAG.with(|n| {
        let t = n.get();
        n.set(t + 1);
        t
    });
    control.setTag(tag);
    let t = target(control.mtm());
    unsafe {
        control.setTarget(Some(&t));
        control.setAction(Some(sel!(act:)));
    }
    ACTIONS.with(|a| a.borrow_mut().insert(tag, Box::new(f)));
}

fn label(mtm: MainThreadMarker, s: &str, secondary: bool) -> Retained<NSTextField> {
    let f = NSTextField::labelWithString(&ns(s), mtm);
    if secondary {
        f.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    f
}

fn wrapping(mtm: MainThreadMarker, s: &str, width: f64) -> (Retained<NSTextField>, f64) {
    let f = NSTextField::wrappingLabelWithString(&ns(s), mtm);
    f.setTextColor(Some(&NSColor::secondaryLabelColor()));
    f.setFont(Some(&NSFont::systemFontOfSize(12.0)));
    f.setPreferredMaxLayoutWidth(width);
    let h = f
        .cell()
        .map_or(16.0, |c| c.cellSizeForBounds(rect(0.0, 0.0, width, 4000.0)).height);
    (f, h.ceil())
}

fn checkbox(mtm: MainThreadMarker, title: &str, on_: bool, f: impl Fn(bool) + 'static) -> Retained<NSButton> {
    let b = unsafe { NSButton::checkboxWithTitle_target_action(&ns(title), None, None, mtm) };
    b.setState(if on_ { NSControlStateValueOn } else { NSControlStateValueOff });
    on(&b, move |c| {
        let b: &NSButton = unsafe { &*(c as *const NSControl as *const NSButton) };
        f(b.state() == NSControlStateValueOn)
    });
    b
}

fn button(mtm: MainThreadMarker, title: &str, f: impl Fn() + 'static) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), None, None, mtm) };
    on(&b, move |_| f());
    b
}

fn popup(mtm: MainThreadMarker, items: &[String], selected: usize, f: impl Fn(usize) + 'static) -> Retained<NSPopUpButton> {
    let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm), rect(0.0, 0.0, 200.0, 26.0), false);
    for i in items {
        p.addItemWithTitle(&ns(i));
    }
    p.selectItemAtIndex(selected.min(items.len().saturating_sub(1)) as isize);
    on(&p, move |c| {
        let p: &NSPopUpButton = unsafe { &*(c as *const NSControl as *const NSPopUpButton) };
        f(p.indexOfSelectedItem().max(0) as usize)
    });
    p
}

/// A pane laid out top-down inside a scroll view.
struct Pane {
    mtm: MainThreadMarker,
    doc: Retained<Flipped>,
    y: f64,
    /// Top of the open group box (a rounded panel behind a section's rows).
    group: Option<f64>,
}

impl Pane {
    fn new(mtm: MainThreadMarker) -> Self {
        let doc: Retained<Flipped> =
            unsafe { msg_send![Flipped::alloc(mtm), initWithFrame: rect(0.0, 0.0, CW, 100.0)] };
        Self { mtm, doc, y: 8.0, group: None }
    }

    fn add(&self, v: &NSView, r: NSRect) {
        v.setFrame(r);
        self.doc.addSubview(v);
    }

    fn heading(&mut self, s: &str) {
        self.close_group();
        if self.y > 8.0 {
            self.y += 14.0;
        }
        let l = label(self.mtm, s, false);
        l.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe { NSFontWeightSemibold })));
        self.add(&l, rect(PAD - 8.0, self.y, CW - 2.0 * PAD, 18.0));
        self.y += 24.0;
        self.group = Some(self.y);
        self.y += 12.0;
    }

    /// Draw the rounded panel behind the rows since the last heading.
    fn close_group(&mut self) {
        let Some(top) = self.group.take() else { return };
        self.y += 2.0;
        let bx = NSView::new(self.mtm);
        bx.setFrame(rect(PAD - 12.0, top, CW - 2.0 * PAD + 24.0 - 16.0, self.y - top));
        bx.setWantsLayer(true);
        if let Some(l) = bx.layer() {
            l.setBackgroundColor(Some(&NSColor::controlBackgroundColor().CGColor()));
            l.setCornerRadius(10.0);
            l.setBorderWidth(0.5);
            l.setBorderColor(Some(&NSColor::separatorColor().CGColor()));
        }
        self.doc
            .addSubview_positioned_relativeTo(&bx, objc2_app_kit::NSWindowOrderingMode::Below, None);
        self.y += 6.0;
    }

    /// A label on the left, a control on the right.
    fn row(&mut self, name: &str, control: &NSView, width: f64) {
        let l = label(self.mtm, name, true);
        l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        self.add(&l, rect(PAD, self.y + 4.0, LABEL_W - 10.0, 18.0));
        self.add(control, rect(PAD + LABEL_W, self.y, width, 26.0));
        self.y += 32.0;
    }

    /// A control under the right-hand column, no label.
    fn indent(&mut self, control: &NSView, width: f64) {
        self.add(control, rect(PAD + LABEL_W, self.y, width, 24.0));
        self.y += 28.0;
    }

    fn note(&mut self, s: &str) {
        self.note_at(PAD, s);
    }

    /// A note under the right-hand column.
    fn note_right(&mut self, s: &str) {
        self.note_at(PAD + LABEL_W, s);
    }

    fn note_at(&mut self, x: f64, s: &str) {
        let w = CW - x - PAD - 16.0;
        let (l, h) = wrapping(self.mtm, s, w);
        self.add(&l, rect(x, self.y, w, h));
        self.y += h + 10.0;
    }

    /// Controls side by side on one line, starting at `x`.
    fn line(&mut self, x: f64, items: &[(&NSView, f64)]) {
        let mut x = x;
        for (v, w) in items {
            self.add(v, rect(x, self.y, *w, 24.0));
            x += w + 8.0;
        }
        self.y += 30.0;
    }

    fn finish(mut self) -> Retained<NSScrollView> {
        self.close_group();
        self.doc.setFrame(rect(0.0, 0.0, CW - 16.0, self.y + PAD));
        let sv = NSScrollView::new(self.mtm);
        sv.setHasVerticalScroller(true);
        sv.setDrawsBackground(false);
        sv.setDocumentView(Some(&self.doc));
        sv
    }
}

/// Open the settings window (or bring it forward).
pub fn open() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let win = WINDOW.with(|w| {
        w.borrow_mut()
            .get_or_insert_with(|| {
                let style = NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::FullSizeContentView;
                let win = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        NSWindow::alloc(mtm),
                        rect(0.0, 0.0, W, H),
                        style,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                unsafe { win.setReleasedWhenClosed(false) };
                win.setTitle(&ns("Tells Settings"));
                win.setTitlebarAppearsTransparent(true);
                win.setTitleVisibility(objc2_app_kit::NSWindowTitleVisibility::Hidden);
                win.center();
                win
            })
            .clone()
    });
    build(mtm, &win, SELECTED.with(|s| s.get()));
    let app = NSApplication::sharedApplication(mtm);
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    win.makeKeyAndOrderFront(None);
}

/// Dev aid (`TELLS_SETTINGS_SNAPSHOT=dir`): draw each tab offscreen to
/// `dir/settings-<n>.png`, whole pane height, without showing the window.
pub fn snapshot(dir: &std::path::Path) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let win = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, W, H),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { win.setReleasedWhenClosed(false) };
    // Light, so the transparent PNG reads on any viewer.
    let app = NSApplication::sharedApplication(mtm);
    if let Some(a) = objc2_app_kit::NSAppearance::appearanceNamed(unsafe { objc2_app_kit::NSAppearanceNameAqua }) {
        objc2_app_kit::NSAppearanceCustomization::setAppearance(&*win, Some(&a));
        // Layer colors resolve against the current drawing appearance.
        objc2_app_kit::NSAppearanceCustomization::setAppearance(&*app, Some(&a));
        #[allow(deprecated)]
        unsafe {
            objc2_app_kit::NSAppearance::setCurrentAppearance(Some(&a))
        };
    }
    for i in 0..SECTIONS.len() {
        build(mtm, &win, i);
        let Some(view) = win.contentView() else { continue };
        let b = view.bounds();
        let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(b) else { continue };
        view.cacheDisplayInRect_toBitmapImageRep(b, &rep);
        let props = objc2_foundation::NSDictionary::new();
        if let Some(data) = unsafe {
            rep.representationUsingType_properties(objc2_app_kit::NSBitmapImageFileType::PNG, &props)
        } {
            let _ = std::fs::write(dir.join(format!("settings-{i}.png")), data.to_vec());
        }
    }
    objc2_app_kit::NSAppearanceCustomization::setAppearance(&*app, None);
    #[allow(deprecated)]
    unsafe {
        objc2_app_kit::NSAppearance::setCurrentAppearance(None)
    };
}

/// A setting changed elsewhere (a browser extension's popup): show it, if
/// the window is open.
pub(crate) fn refresh() {
    rebuild();
}

/// Rebuild the window's contents (after a change other panes show),
/// keeping the selected section.
fn rebuild() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(win) = WINDOW.with(|w| w.borrow().clone()) else { return };
    build(mtm, &win, SELECTED.with(|s| s.get()));
}

fn build(mtm: MainThreadMarker, win: &NSWindow, selected: usize) {
    if selected != 0 {
        // Left the General pane mid-recording.
        if RECORDING.with(|r| r.borrow().is_some()) {
            stop_recording();
            ui::with_state(|u| ui::hold_shortcuts(u, false));
        }
    }
    ACTIONS.with(|a| a.borrow_mut().clear());
    SELECTED.with(|s| s.set(selected));
    let content: Retained<NSView> = NSView::new(mtm);
    content.setFrame(rect(0.0, 0.0, W, H));
    content.setWantsLayer(true);
    if let Some(l) = content.layer() {
        l.setBackgroundColor(Some(&NSColor::windowBackgroundColor().CGColor()));
    }

    // Sidebar, under the title bar like System Settings.
    let side = objc2_app_kit::NSVisualEffectView::new(mtm);
    side.setFrame(rect(0.0, 0.0, SIDEBAR, H));
    side.setMaterial(objc2_app_kit::NSVisualEffectMaterial::Sidebar);
    side.setBlendingMode(objc2_app_kit::NSVisualEffectBlendingMode::BehindWindow);
    content.addSubview(&side);
    for (i, (title, symbol)) in SECTIONS.iter().enumerate() {
        let y = H - TOP - 8.0 - 30.0 * (i as f64 + 1.0);
        if i == selected {
            let hl = NSView::new(mtm);
            hl.setFrame(rect(10.0, y, SIDEBAR - 20.0, 28.0));
            hl.setWantsLayer(true);
            if let Some(l) = hl.layer() {
                let c = NSColor::controlAccentColor().colorWithAlphaComponent(0.22);
                l.setBackgroundColor(Some(&c.CGColor()));
                l.setCornerRadius(6.0);
            }
            side.addSubview(&hl);
        }
        let b = button(mtm, title, move || {
            SELECTED.with(|s| s.set(i));
            ui::on_main_later(rebuild);
        });
        b.setBordered(false);
        b.setAlignment(objc2_app_kit::NSTextAlignment::Left);
        b.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        if let Some(img) =
            objc2_app_kit::NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(symbol), None)
        {
            b.setImage(Some(&img));
            b.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
        }
        if i == selected {
            b.setContentTintColor(Some(&NSColor::controlAccentColor()));
        }
        b.setFrame(rect(18.0, y + 2.0, SIDEBAR - 36.0, 24.0));
        side.addSubview(&b);
    }

    // The section: its title, then its pane.
    let (title, _) = SECTIONS[selected.min(SECTIONS.len() - 1)];
    let head = label(mtm, title, false);
    head.setFont(Some(&NSFont::systemFontOfSize_weight(20.0, unsafe { objc2_app_kit::NSFontWeightBold })));
    head.setFrame(rect(SIDEBAR + PAD - 8.0, H - TOP + 8.0, CW - 2.0 * PAD, 26.0));
    content.addSubview(&head);
    let pane = match selected {
        0 => general(mtm),
        1 => apps(mtm),
        2 => models(mtm),
        3 => marks(mtm),
        4 => rules(mtm),
        _ => privacy(mtm),
    };
    pane.setFrame(rect(SIDEBAR, 0.0, CW, H - TOP - 4.0));
    content.addSubview(&pane);
    win.setContentView(Some(&content));
}

/// Read the UI state.
fn state<T>(f: impl FnOnce(&mut ui::Ui) -> T) -> Option<T> {
    let mut out = None;
    ui::with_state(|u| out = Some(f(u)));
    out
}

fn general(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    let Some((paused, sens, prefs, trusted)) =
        state(|u| (u.paused, u.sensitivity, u.prefs.clone(), u.trusted))
    else {
        return p.finish().into_super();
    };
    p.heading("Tells");
    let c = checkbox(mtm, "Pause Tells", paused, |v| ui::with_state(|u| ui::set_paused(u, v)));
    p.row("Marks", &c, 300.0);
    let c = checkbox(mtm, "Pause while the microphone is in use (calls)", prefs.pause_in_calls, |v| {
        ui::with_state(|u| ui::set_pause_in_calls(u, v))
    });
    p.indent(&c, 360.0);
    let c = checkbox(mtm, "Color the robot by verdict", prefs.robot_color, |v| {
        ui::with_state(|u| ui::set_robot_color(u, v))
    });
    p.row("Menu bar", &c, 300.0);
    p.note_right("Purple while something reads as AI-written. Off: the robot stays plain.");
    let items: Vec<String> = ["Low", "Normal", "High"].iter().map(|s| s.to_string()).collect();
    let i = match sens {
        Sensitivity::Low => 0,
        Sensitivity::Normal => 1,
        Sensitivity::High => 2,
    };
    let pop = popup(mtm, &items, i, |i| {
        let s = [Sensitivity::Low, Sensitivity::Normal, Sensitivity::High][i.min(2)];
        ui::with_state(|u| ui::set_sensitivity(u, s));
    });
    p.row("Sensitivity", &pop, 140.0);
    p.note_right("Low flags only the clearest cases; High also flags milder ones.");

    shortcut_rows(mtm, &mut p, &prefs);

    p.heading("Check my drafts");
    let c = checkbox(mtm, "Show the chip on the text box you're typing in", prefs.drafts, |v| {
        ui::with_state(|u| ui::set_drafts(u, v))
    });
    p.row("Draft chip", &c, 380.0);
    let words = [5usize, 8, 12, 15, 20, 30];
    let items: Vec<String> = words.iter().map(|w| format!("{w} words")).collect();
    let i = words.iter().position(|&w| w >= prefs.draft_min_words).unwrap_or(1);
    let pop = popup(mtm, &items, i, move |i| {
        ui::with_state(|u| {
            let clean = u.prefs.draft_show_clean;
            ui::set_draft_options(u, words[i.min(words.len() - 1)], clean)
        })
    });
    p.row("Show from", &pop, 140.0);
    let c = checkbox(mtm, "Also show it when the draft reads clean (\u{201c}Reads as yours\u{201d})", prefs.draft_show_clean, |v| {
        ui::with_state(|u| {
            let min = u.prefs.draft_min_words;
            ui::set_draft_options(u, min, v)
        })
    });
    p.indent(&c, 400.0);

    p.heading("Permissions");
    let status = |ok: bool, yes: &str, no: &str| label(mtm, if ok { yes } else { no }, false);
    for (name, ok, yes, no, b) in [
        ("Accessibility", trusted, "Granted", "Not granted", button(mtm, "Open Settings", || ui::open_privacy(false))),
        (
            "Screen Recording",
            crate::platform::screen_capture_allowed(),
            "Granted",
            "Not granted (needed for Google Docs and previews)",
            button(mtm, "Open Settings", || ui::open_privacy(true)),
        ),
        ("Chrome extension", rules_file::extension_alive(), "Connected", "Not connected", button(mtm, "Set Up\u{2026}", ui::setup_chrome)),
        (
            "Safari extension",
            rules_file::safari_extension_alive(),
            "Connected",
            "Not turned on",
            button(mtm, "Set Up\u{2026}", ui::setup_safari),
        ),
    ] {
        let l = label(mtm, name, true);
        l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
        p.add(&l, rect(PAD, p.y + 4.0, LABEL_W - 10.0, 18.0));
        let st = status(ok, yes, no);
        p.line(PAD + LABEL_W, &[(&st, 230.0), (&b, 130.0)]);
    }
    p.finish().into_super()
}

/// "Keyboard shortcuts": a button per shortcut showing its keys; click it
/// and press new ones.
fn shortcut_rows(mtm: MainThreadMarker, p: &mut Pane, prefs: &prefs::Prefs) {
    p.heading("Keyboard shortcuts");
    let errors = state(|u| u.shortcut_errors.clone()).unwrap_or_default();
    let recording = RECORDING.with(|r| r.borrow().as_ref().map(|(a, _)| *a));
    let (all, app) = prefs.shortcuts();
    for (name, action, sc) in [
        ("Pause everywhere", Key::PauseAll, all),
        ("Pause in front app", Key::PauseApp, app),
    ] {
        let title = if recording == Some(action) {
            "Type the new shortcut\u{2026}".to_string()
        } else {
            sc.map_or("None".to_string(), |s| s.label())
        };
        let b = button(mtm, &title, move || record(action));
        p.row(name, &b, 200.0);
        if let Some((_, e)) = errors.iter().find(|(a, _)| *a == action) {
            p.note_right(e);
        }
    }
    p.note_right(
        "Click a shortcut, then press the new keys: Control, Option or Command with a letter, \
         digit or F-key. Delete turns it off; Esc keeps the old one. Pausing in the front app is \
         remembered for that app.",
    );
    let b = button(mtm, "Restore Defaults", || {
        ui::with_state(|u| {
            ui::set_shortcut(u, Key::PauseAll, Shortcut::parse(shortcuts::DEFAULT_PAUSE_ALL));
            ui::set_shortcut(u, Key::PauseApp, Shortcut::parse(shortcuts::DEFAULT_PAUSE_APP));
        });
        ui::on_main_later(rebuild);
    });
    p.indent(&b, 150.0);
}

/// Record the next key press in the settings window as `action`'s shortcut.
fn record(action: Key) {
    stop_recording();
    ui::with_state(|u| ui::hold_shortcuts(u, true));
    let block = block2::RcBlock::new(move |e: std::ptr::NonNull<objc2_app_kit::NSEvent>| -> *mut objc2_app_kit::NSEvent {
        let ev = unsafe { e.as_ref() };
        let code = ev.keyCode();
        let flags = ev.modifierFlags();
        use objc2_app_kit::NSEventModifierFlags as F;
        let sc = shortcuts::from_mac_keycode(code).map(|key| Shortcut {
            ctrl: flags.contains(F::Control),
            alt: flags.contains(F::Option),
            shift: flags.contains(F::Shift),
            cmd: flags.contains(F::Command),
            key,
        });
        match code {
            // Esc: keep the old one.
            0x35 => finish_recording(action, None),
            // Delete / forward delete: none.
            0x33 | 0x75 => finish_recording(action, Some(None)),
            _ => match sc.filter(|s| s.usable()) {
                Some(s) => finish_recording(action, Some(Some(s))),
                None => objc2_app_kit::NSBeep(),
            },
        }
        std::ptr::null_mut()
    });
    let monitor = unsafe {
        objc2_app_kit::NSEvent::addLocalMonitorForEventsMatchingMask_handler(
            objc2_app_kit::NSEventMask::KeyDown,
            &block,
        )
    };
    if let Some(m) = monitor {
        let token = Retained::as_ptr(&m) as usize;
        RECORDING.with(|r| *r.borrow_mut() = Some((action, m)));
        // Not finished in 20 s (the window was closed, or forgotten): keep
        // the old shortcut, so the shortcuts don't stay off.
        let when = dispatch2::DispatchTime::NOW.time(20_000_000_000);
        let _ = dispatch2::DispatchQueue::main().after(when, move || {
            let same = RECORDING.with(|r| {
                r.borrow().as_ref().is_some_and(|(_, m)| Retained::as_ptr(m) as usize == token)
            });
            if same {
                finish_recording(action, None);
            }
        });
    }
    ui::on_main_later(rebuild);
}

/// `new`: None keeps the old shortcut; Some(None) turns it off.
fn finish_recording(action: Key, new: Option<Option<Shortcut>>) {
    stop_recording();
    ui::with_state(|u| match new {
        Some(sc) => ui::set_shortcut(u, action, sc),
        None => ui::hold_shortcuts(u, false),
    });
    ui::on_main_later(rebuild);
}

fn stop_recording() {
    if let Some((_, m)) = RECORDING.with(|r| r.borrow_mut().take()) {
        unsafe { objc2_app_kit::NSEvent::removeMonitor(&m) };
    }
}

fn apps(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    p.note("How Tells reads each app, and whether it's paused there. Automatic reads through accessibility, or by screenshot when an app answers too slowly. Choices apply to the whole app.");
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
    // Column heads.
    let h1 = label(mtm, "App", true);
    let h2 = label(mtm, "Read by", true);
    let h3 = label(mtm, "Tells", true);
    p.heading("Apps Tells has seen");
    p.line(PAD, &[(&h1, 200.0), (&h2, 150.0), (&h3, 120.0)]);
    let reads: Vec<String> = ["Automatic", "Accessibility", "Screenshot"].iter().map(|s| s.to_string()).collect();
    for id in ids {
        let n = label(mtm, &name(&id), false);
        n.setToolTip(Some(&ns(&id)));
        let mode = modes.get(&id).copied();
        let i = match mode {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        };
        let idc = id.clone();
        let pop = popup(mtm, &reads, i, move |i| {
            let m = [None, Some(false), Some(true)][i.min(2)];
            ui::set_app_mode(idc.clone(), m);
        });
        let idc = id.clone();
        let hide = checkbox(mtm, "Paused", hidden.contains(&id), move |v| {
            ui::with_state(|u| ui::set_app_hidden(u, idc.clone(), v))
        });
        let idc = id.clone();
        let reset = button(mtm, "Reset", move || {
            ui::set_app_mode(idc.clone(), None);
            ui::with_state(|u| ui::set_app_hidden(u, idc.clone(), false));
            ui::on_main_later(rebuild);
        });
        p.line(PAD, &[(&n, 200.0), (&pop, 150.0), (&hide, 84.0), (&reset, 70.0)]);
    }
    p.finish().into_super()
}

fn models(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    let Some(root) = registry::root() else { return p.finish().into_super() };
    let entries = registry::list(&root);
    let sel = registry::selection(&root, &entries);
    p.heading("In use");
    // Slides.
    let slides: Vec<&registry::Entry> = entries.iter().filter(|e| e.serves("slide")).collect();
    let mut items: Vec<String> = slides.iter().map(|e| e.title()).collect();
    items.push("None".into());
    let i = sel
        .slide
        .as_ref()
        .and_then(|n| slides.iter().position(|e| &e.name == n))
        .unwrap_or(slides.len());
    let names: Vec<String> = slides.iter().map(|e| e.name.clone()).collect();
    let pop = popup(mtm, &items, i, move |i| {
        let c = ModelChoice::Slide(names.get(i).cloned());
        ui::with_state(|u| ui::pick_model(u, c));
    });
    p.row("Slides", &pop, 300.0);
    // Other apps.
    let others: Vec<&registry::Entry> = entries.iter().filter(|e| e.serves("message")).collect();
    let mut items: Vec<String> = others.iter().map(|e| e.title()).collect();
    items.push("Same as slides".into());
    items.push("None".into());
    let n = others.len();
    let i = match &sel.message {
        Pick::Model(m) => others.iter().position(|e| &e.name == m).unwrap_or(n),
        Pick::UseSlide => n,
        Pick::Off => n + 1,
    };
    let names: Vec<String> = others.iter().map(|e| e.name.clone()).collect();
    let pop = popup(mtm, &items, i, move |i| {
        let pick = match names.get(i) {
            Some(m) => Pick::Model(m.clone()),
            None if i == names.len() => Pick::UseSlide,
            None => Pick::Off,
        };
        ui::with_state(|u| ui::pick_model(u, ModelChoice::Other(pick)));
    });
    p.row("Other apps", &pop, 300.0);
    let show = button(mtm, "Show Models Folder", || {
        if let Some(root) = registry::root() {
            let dir = registry::models_dir(&root);
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("/usr/bin/open").arg(dir).spawn();
        }
    });
    let refresh = button(mtm, "Refresh", || {
        ui::with_state(ui::refresh_models);
        ui::on_main_later(rebuild);
    });
    p.line(PAD + LABEL_W, &[(&show, 170.0), (&refresh, 100.0)]);

    p.heading("Installed versions");
    p.note("New versions are added as new folders; older ones stay selectable. False alarms: the share of held-out human writing each version flags at Low, Normal and High sensitivity.");
    let mut sorted: Vec<&registry::Entry> = entries.iter().collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.modified));
    for e in sorted {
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
        let mut line = format!(
            "{} \u{2014} {} model, {when}, {} MB",
            e.title(),
            e.kind,
            size / 1_000_000
        );
        if let Some([l, n, h]) = meta.false_alarms {
            line.push_str(&format!(
                ". False alarms: {} / {} / {}",
                rate(l),
                rate(n),
                rate(h)
            ));
        }
        if !meta.sources.is_empty() {
            line.push_str(&format!(". Trained on: {}", meta.sources.join(", ")));
        }
        p.note(&line);
    }
    p.finish().into_super()
}

/// "1 in 300" for a rate.
fn rate(r: f32) -> String {
    if r <= 0.0 {
        return "none".into();
    }
    let n = (1.0 / r as f64).round() as u64;
    format!("1 in {n}")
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

fn marks(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    let Some(prefs) = state(|u| u.prefs.clone()) else { return p.finish().into_super() };
    p.heading("Marks");
    // One color for every mark: the model's flags and the phrase lines.
    // Kept as the phrase colors in settings.json (the fourth, the old style
    // bar, is kept but no longer drawn: style signals are card reasons).
    {
        let well = NSColorWell::new(mtm);
        let look = prefs.look();
        let c = look.color.unwrap_or(slop_platform::MODEL_RGB);
        well.setColor(&NSColor::colorWithSRGBRed_green_blue_alpha(c.0, c.1, c.2, 1.0));
        on(&well, move |ctl| {
            let w: &NSColorWell = unsafe { &*(ctl as *const NSControl as *const NSColorWell) };
            let col = w.color();
            let Some(col) = col.colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace()) else {
                return;
            };
            // Three places, as the defaults are (they survive settings.json
            // exactly).
            let r3 = |v: f64| (v * 1000.0).round() / 1000.0;
            let rgb = [r3(col.redComponent()), r3(col.greenComponent()), r3(col.blueComponent())];
            ui::with_state(|u| {
                let mut colors = u.prefs.colors;
                colors[..3].fill(rgb);
                let (t, bars) = (u.prefs.thickness, u.prefs.bars);
                ui::set_mark_style(u, t, colors, bars)
            });
        });
        p.row("Color", &well, 60.0);
    }
    // The same presets as Windows, Chrome and the iPhone.
    {
        let picked = prefs.colors[2];
        let mut swatches: Vec<(Retained<NSView>, f64)> = Vec::new();
        for (name, c) in slop_platform::MARK_PRESETS {
            let rgb = slop_platform::preset_rgb(c);
            let on_ = picked.iter().zip(rgb).all(|(a, b)| (a - b).abs() < 0.005);
            let b = button(mtm, "", move || {
                ui::with_state(|u| {
                    let mut colors = u.prefs.colors;
                    colors[..3].fill(rgb);
                    let (t, bars) = (u.prefs.thickness, u.prefs.bars);
                    ui::set_mark_style(u, t, colors, bars)
                });
                ui::on_main_later(rebuild);
            });
            b.setBordered(false);
            b.setToolTip(Some(&ns(name)));
            b.setWantsLayer(true);
            if let Some(l) = b.layer() {
                let col = NSColor::colorWithSRGBRed_green_blue_alpha(rgb[0], rgb[1], rgb[2], 1.0);
                l.setBackgroundColor(Some(&col.CGColor()));
                l.setCornerRadius(11.0);
                l.setBorderWidth(if on_ { 2.5 } else { 0.0 });
                l.setBorderColor(Some(&NSColor::labelColor().CGColor()));
            }
            swatches.push((Retained::into_super(Retained::into_super(b)), 22.0));
        }
        let refs: Vec<(&NSView, f64)> = swatches.iter().map(|(v, w)| (&**v, *w)).collect();
        p.line(PAD + LABEL_W, &refs);
    }
    let reset = button(mtm, "Reset Color", || {
        ui::with_state(|u| {
            let (t, bars) = (u.prefs.thickness, u.prefs.bars);
            ui::set_mark_style(u, t, prefs::DEFAULT_COLORS, bars)
        });
        ui::on_main_later(rebuild);
    });
    p.indent(&reset, 140.0);
    let styles = ["Underline".to_string(), "Bar on the left".to_string()];
    let sel = usize::from(prefs.look().style == slop_platform::MarkStyle::LeftBar);
    let pop = popup(mtm, &styles, sel, |i| {
        let s = if i == 1 { slop_platform::MarkStyle::LeftBar } else { slop_platform::MarkStyle::Underline };
        ui::with_state(|u| ui::set_mark_kind(u, s));
    });
    p.row("Style", &pop, 200.0);
    p.note(
        "Underline: a solid line under text that\u{2019}s likely AI, dotted when possibly. Bar on the left: \
         the same flag as a bar beside the paragraph. Either way, strong phrases get a wavy underline and \
         medium ones a dotted one, in the same color. Google Chrome follows these too.",
    );
    p.heading("Why card");
    let c = checkbox(mtm, "Show the card when the pointer rests on a mark", prefs.hover_cards, |v| {
        ui::with_state(|u| ui::set_hover_cards(u, v))
    });
    p.row("Hover", &c, 380.0);
    p.note("Off: click a mark or its bar to see why it was flagged. The browser extensions follow this too.");
    p.heading("Underlines");
    let slider = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(prefs.thickness, 1.0, 4.0, None, None, mtm)
    };
    on(&slider, |c| {
        let v = (c.doubleValue() * 2.0).round() / 2.0;
        ui::with_state(|u| {
            let (colors, bars) = (u.prefs.colors, u.prefs.bars);
            ui::set_mark_style(u, v, colors, bars)
        });
    });
    p.row("Thickness", &slider, 200.0);
    p.note("Of the phrase underlines.");
    p.heading("Whole paragraphs");
    let c = checkbox(mtm, "Mark paragraphs and messages the model flags", prefs.bars, |v| {
        ui::with_state(|u| {
            let (t, colors) = (u.prefs.thickness, u.prefs.colors);
            ui::set_mark_style(u, t, colors, v)
        })
    });
    p.row("Paragraphs", &c, 400.0);
    p.note("Off: only phrases are marked.");
    p.finish().into_super()
}

fn rules(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    p.note("Phrase rules, from your rules file. Turning one off writes \u{201c}enabled = false\u{201d} to it; everything else in the file stays as you wrote it.");
    let open = button(mtm, "Open Rules File", || {
        if let Some(path) = rules_file::ensure() {
            let _ = std::process::Command::new("/usr/bin/open").arg("-t").arg(path).spawn();
        }
    });
    let reset = button(mtm, "Reset to Bundled\u{2026}", || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let a = objc2_app_kit::NSAlert::new(mtm);
        a.setMessageText(&ns("Replace your rules file with the bundled rules?"));
        a.setInformativeText(&ns("Your edits to the rules file will be lost. This can't be undone."));
        a.addButtonWithTitle(&ns("Replace"));
        a.addButtonWithTitle(&ns("Cancel"));
        if a.runModal() == objc2_app_kit::NSAlertFirstButtonReturn {
            if let Err(e) = rules_file::reset_rules() {
                tlog!("rules reset failed: {e}");
            }
            ui::rules_changed();
            ui::on_main_later(rebuild);
        }
    });
    p.line(PAD, &[(&open, 150.0), (&reset, 170.0)]);
    for (cat, rows) in rules_file::rule_rows() {
        p.heading(&cat);
        for r in rows {
            let id = r.id.clone();
            let c = checkbox(mtm, &format!("{}  ({})", r.name, r.severity), r.enabled, move |v| {
                if let Err(e) = rules_file::set_rule_enabled(&id, v) {
                    tlog!("rule {id}: {e}");
                }
                ui::rules_changed();
            });
            c.setToolTip(Some(&ns(&r.id)));
            p.add(&c, rect(PAD, p.y, CW - 2.0 * PAD - 30.0, 20.0));
            p.y += 24.0;
        }
    }
    p.finish().into_super()
}

fn privacy(mtm: MainThreadMarker) -> Retained<NSView> {
    let mut p = Pane::new(mtm);
    p.heading("What Tells reads and keeps");
    p.note("Tells reads the text of the front window through accessibility, or from one screenshot of that window when an app needs it. Everything runs on this Mac: no text is sent anywhere, and the Chrome and Safari extensions only talk to the Tells app on this Mac.");
    p.note("Text is held in memory for one scan and then dropped. The hover card and draft chip keep a few quoted words of what they show while they're on screen.");
    p.note("The log holds counts, rule ids, app ids and timings, never text. Settings keep your choices and the ids and names of apps you've used Tells with.");
    p.note("Password fields, secure input and search boxes are never read.");
    let open = button(mtm, "Open Log", || {
        if let Some(path) = crate::log::path() {
            let _ = std::process::Command::new("/usr/bin/open").arg("-t").arg(path).spawn();
        }
    });
    let clear = button(mtm, "Clear Log", crate::log::clear);
    let folder = button(mtm, "Show Settings Folder", || {
        if let Some(root) = registry::root() {
            let _ = std::process::Command::new("/usr/bin/open").arg(root).spawn();
        }
    });
    p.line(PAD, &[(&open, 110.0), (&clear, 110.0), (&folder, 180.0)]);
    p.finish().into_super()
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
}
