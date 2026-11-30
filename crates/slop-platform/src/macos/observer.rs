//! AXObserver for the frontmost app. Its run loop source lives on the main
//! run loop (callbacks are tiny: they forward an event), while creating and
//! registering happens on whatever thread calls [`AppObserver::attach`].

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::OnceLock;

use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{kCFRunLoopCommonModes, CFRetained, CFRunLoop, CFString};

use super::ax::{notif, Element};

/// What changed in the observed app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxEvent {
    FocusChanged,
    ValueChanged,
    WindowMovedOrResized,
    /// The watched text element moved within its window (scrolling).
    ElementMoved,
    /// Content was reflowed (web pages, streaming text).
    LayoutChanged,
    /// Elements were created or destroyed, or selection moved (e.g. a new
    /// slide or text box): the set of text elements may differ.
    Structure,
}

type Handler = Box<dyn Fn(AxEvent) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Set the one process-wide handler. It runs on the main thread.
pub fn set_handler(f: impl Fn(AxEvent) + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(f));
}

unsafe extern "C-unwind" fn callback(
    _observer: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    _refcon: *mut c_void,
) {
    let name = unsafe { name.as_ref() }.to_string();
    let ev = match name.as_str() {
        notif::FOCUSED_UI_ELEMENT_CHANGED | notif::FOCUSED_WINDOW_CHANGED => AxEvent::FocusChanged,
        notif::VALUE_CHANGED => {
            // A scroll bar's value changing means its view scrolled.
            let el = unsafe { element.as_ref() };
            let role = {
                let e = Element(unsafe {
                    objc2_core_foundation::CFRetained::retain(NonNull::from(el))
                });
                e.set_timeout(0.1);
                e.string_attr(super::ax::attr::ROLE)
            };
            match role.as_deref() {
                Some("AXScrollBar") | Some("AXValueIndicator") => AxEvent::ElementMoved,
                // Text changed: hide and rescan.
                Some("AXTextArea") | Some("AXTextField") | Some("AXStaticText")
                | Some("AXWebArea") | Some("AXComboBox") | None => AxEvent::ValueChanged,
                // Sliders, checkboxes, slide thumbnails, inspector controls:
                // nothing we underline moved. (Keynote posts these
                // constantly, which kept hiding its underlines.)
                _ => return,
            }
        }
        notif::WINDOW_MOVED | notif::WINDOW_RESIZED => AxEvent::WindowMovedOrResized,
        // The watched text element moving inside its window is scrolling.
        notif::MOVED | notif::RESIZED => AxEvent::ElementMoved,
        notif::LAYOUT_CHANGED | notif::LOAD_COMPLETE | notif::LIVE_REGION_CHANGED => {
            AxEvent::LayoutChanged
        }
        notif::CREATED | notif::ELEMENT_DESTROYED | notif::SELECTED_CHILDREN_CHANGED => {
            AxEvent::Structure
        }
        _ => return,
    };
    if let Some(h) = HANDLER.get() {
        h(ev);
    }
}

const APP_NOTIFICATIONS: &[&str] = &[
    notif::FOCUSED_UI_ELEMENT_CHANGED,
    notif::FOCUSED_WINDOW_CHANGED,
    notif::VALUE_CHANGED,
    notif::WINDOW_MOVED,
    notif::WINDOW_RESIZED,
    notif::LAYOUT_CHANGED,
    notif::LOAD_COMPLETE,
    notif::LIVE_REGION_CHANGED,
    notif::CREATED,
    notif::ELEMENT_DESTROYED,
    notif::SELECTED_CHILDREN_CHANGED,
];

/// Observes one app. Dropping it detaches from the main run loop.
pub struct AppObserver {
    pub pid: i32,
    observer: CFRetained<AXObserver>,
    app: Element,
    /// Element we registered value-changed on directly, for apps that
    /// don't forward it to the application element.
    focused: Option<Element>,
    /// Attribute we set to wake up a web accessibility tree; cleared on drop.
    web_ax: Option<&'static str>,
    /// AX error codes from the attempts that failed (diagnostics).
    pub web_ax_errors: Vec<i32>,
}

/// Electron's switch.
const MANUAL_AX: &str = "AXManualAccessibility";
/// VoiceOver's switch; Chromium browsers need it for web content.
const ENHANCED_UI: &str = "AXEnhancedUserInterface";

const ENHANCED_UI_BROWSERS: &[&str] = &[
    "com.google.Chrome",
    "com.google.Chrome.beta",
    "com.google.Chrome.canary",
    "org.chromium.Chromium",
    "com.microsoft.edgemac",
    "com.brave.Browser",
    "com.vivaldi.Vivaldi",
    "company.thebrowser.Browser",
    "com.operasoftware.Opera",
    // Safari keeps web content behind an opaque group until asked too.
    "com.apple.Safari",
    "com.apple.SafariTechnologyPreview",
];

unsafe impl Send for AppObserver {}

impl AppObserver {
    pub fn attach(pid: i32, bundle_id: &str) -> Option<Self> {
        let mut raw: *mut AXObserver = ptr::null_mut();
        let err = unsafe { AXObserver::create(pid, Some(callback), NonNull::from(&mut raw)) };
        if err != AXError::Success || raw.is_null() {
            return None;
        }
        let observer = unsafe { CFRetained::from_raw(NonNull::new_unchecked(raw)) };
        let app = Element::application(pid);
        let mut any = false;
        for n in APP_NOTIFICATIONS {
            let name = CFString::from_static_str(n);
            let e = unsafe { observer.add_notification(&app.0, &name, ptr::null_mut()) };
            any |= e == AXError::Success || e == AXError::NotificationAlreadyRegistered;
        }
        if !any {
            return None;
        }
        let source = unsafe { observer.run_loop_source() };
        CFRunLoop::main()?.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        // Chromium and Electron build their web accessibility tree only
        // when asked. Other apps reject the attribute, which is harmless.
        // Chromium browsers and Safari expose page content only for
        // AXEnhancedUserInterface (what VoiceOver sets). Setting it reports
        // kAXErrorNotImplemented yet takes effect, so read it back. It can
        // upset window managers, so only those browsers get it, and only
        // while frontmost. Electron apps take AXManualAccessibility.
        let mut errs = Vec::new();
        let mut web_ax = None;
        let attrs: &[&'static str] = if ENHANCED_UI_BROWSERS.contains(&bundle_id) {
            &[ENHANCED_UI]
        } else {
            &[MANUAL_AX]
        };
        for &a in attrs {
            match app.set_bool_attr(a, true) {
                Ok(()) => web_ax = Some(a),
                Err(e) => {
                    errs.push(e);
                    if app
                        .attr(a)
                        .and_then(|v| v.downcast::<objc2_core_foundation::CFBoolean>().ok())
                        .is_some_and(|b| b.as_bool())
                    {
                        web_ax = Some(a);
                    }
                }
            }
        }
        Some(Self {
            pid,
            observer,
            app,
            focused: None,
            web_ax,
            web_ax_errors: errs,
        })
    }

    /// Also watch the focused element itself for value and frame changes.
    pub fn watch_focused(&mut self, el: &Element) {
        if self.focused.as_ref() == Some(el) {
            return;
        }
        self.unwatch_focused();
        for n in [notif::VALUE_CHANGED, notif::MOVED, notif::RESIZED] {
            let name = CFString::from_static_str(n);
            unsafe {
                self.observer
                    .add_notification(&el.0, &name, ptr::null_mut())
            };
        }
        self.focused = Some(el.clone());
    }

    fn unwatch_focused(&mut self) {
        if let Some(el) = self.focused.take() {
            for n in [notif::VALUE_CHANGED, notif::MOVED, notif::RESIZED] {
                let name = CFString::from_static_str(n);
                unsafe { self.observer.remove_notification(&el.0, &name) };
            }
        }
    }

    pub fn app(&self) -> &Element {
        &self.app
    }

    pub fn web_ax(&self) -> Option<&'static str> {
        self.web_ax
    }

    /// Stop watching and give a browser back its normal mode (VoiceOver's
    /// switch can upset window managers). For when Tells stops reading this
    /// app (paused, or the app hidden from Tells), not for a plain switch
    /// away. Electron apps keep theirs: it costs them nothing.
    pub fn switch_off(self) {
        if let Some(a) = self.web_ax.filter(|&a| a == ENHANCED_UI) {
            let _ = self.app.set_bool_attr(a, false);
        }
    }
}

impl Drop for AppObserver {
    fn drop(&mut self) {
        self.unwatch_focused();
        // The web switch stays on when the user merely leaves the app:
        // switching it off makes browsers and Electron apps drop their whole
        // web tree, and rebuilding it takes about 2 s after the user comes
        // back (Slack, Chrome), during which nothing can be read or marked.
        // Window managers move the frontmost window, which had the switch
        // on anyway. Pausing Tells or hiding the app calls `switch_off`.
        let source = unsafe { self.observer.run_loop_source() };
        if let Some(rl) = CFRunLoop::main() {
            rl.remove_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        }
    }
}
