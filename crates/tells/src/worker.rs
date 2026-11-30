//! Capture and scan thread. Waits for change events, debounces them, reads
//! the focused field over AX, scans it, looks up rects for flagged spans
//! and hands the marks to the main thread. Captured text lives only inside
//! one `scan_once` call.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use slop_engine::passage::{self, Place};
use slop_engine::{Options, Sensitivity, Utf16Index};
use slop_engine::Severity;
use crate::platform::{AppObserver, Source};
use slop_platform::{DraftView, Mark, MarkKind, TextSource};

use crate::rules_file::Rules;
use crate::tlog;

pub const DEBOUNCE: Duration = Duration::from_millis(150);
/// How often to re-check underline positions in web apps (see
/// `State::watch_positions`). One AX round trip per paragraph.
const POSITION_CHECK: Duration = Duration::from_millis(700);
/// Pause between the two reads that must agree before drawing.
const SETTLE: Duration = Duration::from_millis(60);
/// Extra reads, at most, while text moves under a screenshot-checked read.
const MASK_SETTLE_ROUNDS: usize = 3;
/// Pages that never go quiet still get a scan this often.
const MAX_WAIT: Duration = Duration::from_millis(1000);
/// Share of a window thumbnail that must change to count as a redraw
/// (a blinking caret or a hovered row stays under it; a panel opening or
/// text shifting down goes well over).
const THUMB_CHANGED: f64 = 0.04;
/// Smallest share of changed cells that counts as an edit in an app read
/// by screenshot (a word typed changes a few cells; a caret is invisible
/// at thumbnail size). Re-read, without fading, once it holds still.
const THUMB_EDITED: f64 = 0.001;
/// Hit tests per pass for occlusion (3 per underline line).
const MAX_HIT_TESTS: usize = 150;
/// Most underlines we draw for one field.
const MAX_MARKS: usize = 300;

// Reads go through the app's accessibility interface, which the app answers
// on its UI thread: while a read is in a call, the app's key presses wait.
// A full read of a long chat in an Electron app holds that thread ~0.8 s.
/// A full read taking longer than this waits for a pause in typing, and is
/// never read twice to settle.
const SLOW_READ_MS: f64 = 120.0;
/// No key pressed for this long: a pause in typing.
const TYPING_QUIET: Duration = Duration::from_millis(700);
/// Longest a slow read is held back for typing.
const MAX_TYPING_HOLD: Duration = Duration::from_secs(8);
/// After a scan, the app gets at least as long as the scan took (up to this)
/// before the next one, so reads never keep its UI thread busy back to back.
const MAX_GAP: Duration = Duration::from_millis(1500);
/// After rescans that reused the last full read's visible ranges (edits),
/// read in full once things have been quiet this long, or at the latest
/// this long after the first such rescan; either way only once no key has
/// been pressed for REFRESH_IDLE (a short pause in typing would otherwise
/// meet the full read when typing resumes).
const REFRESH_QUIET: Duration = Duration::from_millis(1200);
const REFRESH_EVERY: Duration = Duration::from_secs(5);
const REFRESH_IDLE: Duration = Duration::from_secs(3);

/// Bumped by the main thread whenever what's on screen may have changed.
/// Results computed under an older epoch are dropped.
pub static EPOCH: AtomicU64 = AtomicU64::new(0);

pub enum Cmd {
    /// Something in the observed app changed; rescan after the debounce.
    /// `rewalk` when the set of text elements may have changed (focus,
    /// layout, scroll); otherwise only their text is re-read.
    Dirty {
        rewalk: bool,
    },
    /// Text changed in the observed app (typing, an edited field, a panel
    /// growing). Like `Dirty`, but nothing has been faded for it: the
    /// worker fades the underlines only if marked text outside the box
    /// being typed in moved, so marks on other text stay put while typing.
    Changed {
        rewalk: bool,
    },
    /// Elements keep coming and going (streaming text) with nothing
    /// scrolled: walk again but keep the visible ranges of text fields found
    /// again in the same place, where the platform can.
    Restructured,
    /// A new app is frontmost.
    Activated {
        pid: i32,
        bundle_id: String,
    },
    Paused(bool),
    Sensitivity(Sensitivity),
    /// Accessibility permission was granted.
    #[cfg_attr(windows, allow(dead_code))]
    Trusted,
    /// The model versions picked in the menu changed.
    ReloadModels,
    /// "Check my drafts": score the text box being typed in and show the
    /// chip on it. On by default.
    Drafts(bool),
    /// Experimental: name the AI family on flagged texts' cards.
    FamilyNames(bool),
    /// Hide (true) or show again the marks in the front app.
    HideApp(bool),
    /// Read an app by screenshot (`Some(true)`), through accessibility
    /// (`Some(false)`) or automatically (`None`), from the settings window.
    SetAppMode { bundle_id: String, mode: Option<bool> },
    /// Hide or show again the marks in an app, from the settings window.
    SetAppHidden { bundle_id: String, hidden: bool },
    /// Draft chip: words it needs, and whether it shows on a clean draft.
    DraftOptions { min_words: usize, show_clean: bool },
    /// The UI took the chip down on its own (the window moved): post the
    /// next one even if it's the same as the last.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    DraftHidden,
}

pub enum Out {
    Show {
        epoch: u64,
        marks: Vec<Mark>,
        /// The pass took long enough (slow apps) that something always
        /// changes meanwhile: draw it anyway; the next pass corrects it.
        slow: bool,
        /// The app (pid) and window (AX frame) the marks are on.
        front: Option<(i32, Option<slop_platform::Rect>)>,
        /// The box being typed in (AX frame): typing changes the line it's
        /// on, which alone is no reason to clear the marks (see `motion_mac`).
        typing_box: Option<slop_platform::Rect>,
    },
    Hide,
    /// Positions are about to change (window switch, content moved):
    /// fade the underlines out until the next Show.
    Fade,
    /// OCR is needed for the front window but Screen Recording is off.
    NeedsScreenCapture,
    /// The "Check my drafts" chip for the box being typed in, or `None`
    /// to take it down. Sent only when it changes.
    Draft(Option<DraftView>),
    /// Whether the user hid the marks in the front app.
    AppHidden(bool),
    /// Counts from the last scan, for the menu bar (never text).
    /// `covered`: the browser extension handles this window.
    /// `screenshot`: read by screenshot + OCR (slow app or canvas page).
    /// `tally`: flagged texts, top score and verdict.
    Status {
        paragraphs: usize,
        tally: crate::why::Tally,
        covered: bool,
        screenshot: bool,
    },
}

/// Apps whose documents are decks. Evidence from every text box the user
/// has had on screen in a deck adds up to one deck score, so a deck whose
/// slides are each only mildly suspect can be flagged as a whole. Google
/// Slides in a browser counts too, by its window title (`web_deck`).
// Keynote reports "com.apple.Keynote"; older builds used the iWork id.
const DECK_APPS: &[&str] = &[
    "com.apple.Keynote",
    "com.apple.iWork.Keynote",
    "com.microsoft.Powerpoint",
    // PowerPoint on Windows.
    "powerpnt.exe",
];

/// Most text boxes remembered per deck.
const DECK_BOXES: usize = 2000;

/// Per-deck evidence: rule hit counts per text box, never the text.
#[derive(Default)]
struct DeckMemo {
    /// App, window and (for a web deck) tab title the evidence belongs to.
    key: Option<(String, Option<u32>, Option<String>)>,
    /// Keyed by a hash of the box's opening characters, so edits to a box
    /// replace its evidence instead of adding to it.
    boxes: std::collections::HashMap<u64, slop_engine::Evidence>,
    flagged: bool,
    /// Keynote whole-deck read in flight (Apple Events, off this thread).
    read: Option<Receiver<Option<crate::keynote::Deck>>>,
    /// When the whole deck was last read, so edits are picked up.
    read_at: Option<Instant>,
}

/// Load the model versions picked in the menu (see `slop_model::registry`).
fn load_models() -> slop_model::registry::Loaded {
    let t = Instant::now();
    let Some(root) = slop_model::registry::root() else {
        return slop_model::registry::Loaded {
            slide: None,
            message: None,
            message_off: false,
            names: (String::new(), String::new()),
        };
    };
    let l = slop_model::registry::load(&root);
    tlog!(
        "models: slide={} ({}) other apps={} ({}) in {:.0}ms",
        l.names.0,
        if l.slide.is_some() { "loaded" } else { "none" },
        l.names.1,
        if l.message.is_some() {
            "loaded"
        } else {
            "none"
        },
        t.elapsed().as_secs_f64() * 1000.0
    );
    l
}

/// How often an open Keynote deck is read again in full.
const DECK_REREAD: Duration = Duration::from_secs(30);

/// A text box's key: a hash of its opening characters, so edits further in
/// replace its evidence instead of adding to it.
fn box_key(region: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let head: String = region.trim_start().chars().take(40).collect();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    head.hash(&mut h);
    h.finish()
}

struct State {
    deck: DeckMemo,
    /// Local slide model, if its files are installed (see `slide_model`).
    model: Option<slop_model::SlideModel>,
    /// Local message model, if installed: used outside deck apps.
    message_model: Option<slop_model::SlideModel>,
    /// The menu turned models off outside deck apps.
    message_off: bool,
    /// `models.json` time at the last load, so an edit made elsewhere
    /// (another tool, a script) is picked up too.
    models_mtime: Option<std::time::SystemTime>,
    /// Last slide the model scored: (hash of its text, probability).
    model_last: Option<(u64, f32)>,
    /// The slide on screen was flagged by the model in this scan.
    model_flag: Option<f32>,
    /// Lines behind the last slide flag: (hash of the slide text, result).
    model_explain: Option<(u64, slop_model::Explanation)>,
    /// Outside deck apps: lines behind each flagged paragraph, by hash.
    explain_cache: std::collections::HashMap<u64, slop_model::Explanation>,
    /// Outside deck apps: model log-odds of recent message chunks, by text hash.
    model_cache: std::collections::HashMap<u64, f32>,
    /// Outside deck apps: long messages stitched together across scrolling.
    passages: passage::Memory,
    /// Last logged (parts, words, level) per remembered passage, so the
    /// "passage" log line is written only when one of them changes.
    passage_log: std::collections::HashMap<u64, (usize, usize, i8)>,
    /// Last full verdict per remembered message, kept while newly seen
    /// parts of it wait to be scored, so a highlight doesn't drop out
    /// as the message scrolls.
    passage_verdict: std::collections::HashMap<u64, f32>,
    /// Last flag per (remembered message, chunk) and per message, for
    /// the hysteresis that keeps verdicts steady while scrolling.
    hot_memo: std::collections::HashMap<(u64, u64), bool>,
    whole_memo: std::collections::HashMap<u64, bool>,
    /// Names of the model versions in use (slides, other apps), for the
    /// hover card.
    model_names: (String, String),
    /// Leave-one-out scores for the hover card's shares.
    drops: crate::why::DropCache,
    /// Experimental family naming, and whether it's turned on.
    family: crate::why::FamilyNamer,
    family_on: bool,
    /// Apps whose marks the user hid from the hover card.
    hidden_apps: HashSet<String>,
    source: Source,
    observer: Option<AppObserver>,
    retarget: Option<i32>,
    bundle_id: String,
    rules: Rules,
    opts: Options,
    paused: bool,
    trusted: bool,
    /// TELLS_DEBUG_AX=1: log focused-element metadata (never text).
    debug_ax: bool,
    /// Underlines are on screen in an app whose web content changes
    /// without telling anyone (Chrome posts no AX notification when page
    /// text changes), so their positions are re-checked periodically.
    watch_positions: bool,
    /// Paragraphs read and phrases flagged by the last scan.
    last_counts: (usize, usize),
    /// Marks shown after the last pass (kept so an unfinished walk's
    /// next pass can add to them).
    last_marks: Vec<Mark>,
    /// Marks are drawn for the current app (cleared on app switch).
    marks_here: bool,
    /// Front app's pid, and its front window (screenshot mode).
    pid: Option<i32>,
    front_window: Option<u32>,
    /// Last thumbnail of the window, read by screenshot.
    thumb: Option<crate::platform::Thumb>,
    /// The window is changing; read again once it holds still.
    redrawing: bool,
    /// Re-reads the window thumbnail asked for in a row with nobody
    /// touching the computer (content that changes by itself: live numbers,
    /// a ticking clock). Each one waits twice as long as the last.
    auto_reads: u32,
    auto_last: Option<Instant>,
    /// A re-read the thumbnail asked for that is waiting out that gap
    /// (`Some(rewalk)`).
    auto_owed: Option<bool>,
    /// The next command is the re-read sent from here, not something new.
    auto_sent: bool,
    /// The window changed a little (typing); read again once it holds still.
    edited: bool,
    /// A `Cmd::Changed` came in since the last scan.
    changed: bool,
    /// Frame of the box being typed in at the last scan.
    box_frame: Option<slop_platform::Rect>,
    /// That box's frame while the draft chip is checking it (drafts on,
    /// typed in): the chip covers the box, so no marks are drawn inside it.
    chip_box: Option<slop_platform::Rect>,
    /// A rewalk was asked for since the last full read.
    full_due: bool,
    /// How long the last full read took (ms).
    full_ms: f64,
    /// When the last scan ended and how long it took.
    last_scan: Option<(Instant, Duration)>,
    /// Since when rescans have reused the last full read's visible ranges.
    owe_full: Option<Instant>,
    /// See [`Cmd::Drafts`].
    drafts_on: bool,
    /// See [`Cmd::DraftOptions`].
    draft_min_words: usize,
    draft_show_clean: bool,
    /// Looks taken for a web app's accessibility tree to appear since the
    /// app came to the front.
    tree_waits: u32,
    /// The chip for this scan's draft box, and the last one posted.
    draft: Option<DraftView>,
    draft_posted: Option<DraftView>,
    /// Model scores of draft paragraphs, kept while typing.
    draft_cache: crate::draft::Cache,
    /// Last draft logged: (from accessibility, words, score, lines).
    draft_log: Option<(bool, usize, Option<i32>, usize)>,
    /// The box with focus, its text when focused, and whether it has been
    /// typed in since: the draft chip waits for typing.
    draft_focus: Option<DraftFocus>,
}

pub fn run(rx: Receiver<Cmd>, tx: Sender<Cmd>, trusted: bool, post: impl Fn(Out)) {
    let prefs = crate::prefs::Prefs::load();
    let mut st = State {
        deck: DeckMemo::default(),
        model: None,
        message_model: None,
        message_off: false,
        models_mtime: None,
        model_last: None,
        model_flag: None,
        model_explain: None,
        explain_cache: Default::default(),
        model_cache: Default::default(),
        passages: Default::default(),
        passage_log: Default::default(),
        passage_verdict: Default::default(),
        hot_memo: Default::default(),
        whole_memo: Default::default(),
        model_names: Default::default(),
        drops: Default::default(),
        family: Default::default(),
        family_on: prefs.family_names,
        hidden_apps: crate::rules_file::hidden_apps(),
        source: Source::new(),
        observer: None,
        retarget: None,
        bundle_id: String::new(),
        rules: Rules::load(),
        opts: Options {
            sensitivity: prefs.sensitivity(),
            ..Default::default()
        },
        paused: false,
        trusted,
        debug_ax: std::env::var_os("TELLS_DEBUG_AX").is_some(),
        watch_positions: false,
        last_counts: (0, 0),
        last_marks: Vec::new(),
        pid: None,
        front_window: None,
        thumb: None,
        redrawing: false,
        auto_reads: 0,
        auto_last: None,
        auto_owed: None,
        auto_sent: false,
        edited: false,
        changed: false,
        box_frame: None,
        chip_box: None,
        full_due: true,
        full_ms: 0.0,
        last_scan: None,
        owe_full: None,
        drafts_on: prefs.drafts,
        draft_min_words: prefs.draft_min_words,
        draft_show_clean: prefs.draft_show_clean,
        tree_waits: 0,
        marks_here: false,
        draft: None,
        draft_posted: None,
        draft_cache: Default::default(),
        draft_log: None,
        draft_focus: None,
    };
    st.reload_models();
    let mut last_move: Option<Instant> = None;
    loop {
        // About to wait: nothing in flight, so hand back freed pages.
        crate::platform::release_free_memory();
        // Read by screenshot: notice the app bringing another window to the
        // front (e.g. switching Keynote decks), or its content changing,
        // which it may not announce. One cheap window-server query and one
        // tiny thumbnail a second. On the Mac, native apps whose positions
        // aren't watched get the same check: keyboard scrolling posts no
        // accessibility notification there (Windows reports it as a scroll
        // event). This replaces watching key presses, which security tools
        // treat as keylogging.
        let by_screenshot = st.source.stats.by_screenshot;
        let native_mac = cfg!(target_os = "macos") && !st.watch_positions;
        if (by_screenshot || native_mac) && !st.paused {
            match rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(c) => {
                    let ours = std::mem::take(&mut st.auto_sent);
                    // An app read by screenshot that keeps announcing
                    // changes (Activity Monitor's table) is re-read on the
                    // same back-off as changes only the thumbnail sees:
                    // each read is a full OCR pass.
                    if by_screenshot && !ours {
                        if let Cmd::Dirty { rewalk } | Cmd::Changed { rewalk } = c {
                            auto_read(&mut st, &tx, rewalk);
                            continue;
                        }
                    }
                    // Anything else but our own re-read (a scroll, a
                    // switch, a setting) starts the back-off over.
                    if !ours {
                        st.auto_reads = 0;
                        st.auto_owed = None;
                    }
                    st.apply(c);
                    if !debounce_and_scan(&mut st, &rx, &tx, &post) {
                        return;
                    }
                    // Compare later looks with the window as just read, not
                    // as it was before (a scroll since would read as a redraw
                    // and fade the marks just drawn).
                    st.thumb = st.pid.and_then(crate::platform::window_thumb);
                    st.redrawing = false;
                }
                Err(RecvTimeoutError::Timeout) => {
                    let front = st.pid.and_then(crate::platform::front_window_id);
                    if front != st.front_window {
                        st.front_window = front;
                        st.thumb = None;
                        EPOCH.fetch_add(1, Ordering::SeqCst);
                        tlog!("fade {} front window changed", st.bundle_id);
                        post(Out::Fade);
                        let _ = tx.send(Cmd::Dirty { rewalk: true });
                        continue;
                    }
                    // The window redrew or its content moved without the app
                    // announcing it (a panel opening, text reflowing): fade
                    // the underlines while it changes, read again once it
                    // holds still for a second.
                    let Some(now) = st.pid.and_then(crate::platform::window_thumb)
                    else {
                        continue;
                    };
                    let change = st.thumb.as_ref().map_or(0.0, |t| t.changed(&now));
                    let moved = change > THUMB_CHANGED;
                    st.thumb = Some(now);
                    if moved {
                        st.edited = false;
                        if !st.redrawing {
                            st.redrawing = true;
                            EPOCH.fetch_add(1, Ordering::SeqCst);
                            tlog!("fade {} window redrew change={change:.3}", st.bundle_id);
                            post(Out::Fade);
                        }
                    } else if st.redrawing {
                        st.redrawing = false;
                        auto_read(&mut st, &tx, true);
                    } else if by_screenshot && change >= THUMB_EDITED {
                        // Typing: apps read by screenshot may not report
                        // edits over accessibility.
                        st.edited = true;
                    } else if st.edited {
                        st.edited = false;
                        auto_read(&mut st, &tx, false);
                    } else if let Some(rewalk) = st.auto_owed {
                        auto_read(&mut st, &tx, rewalk);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
            continue;
        }
        let cmd = if st.watch_positions && !st.paused {
            match rx.recv_timeout(POSITION_CHECK) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    // The box being typed in grows and shifts as it's typed
                    // into: its own marks moving is no reason to fade others.
                    let marked: std::collections::HashSet<usize> =
                        outside_box(&st.last_marks, st.box_frame).map(|m| m.target).collect();
                    let (moved, marked_moved) = st.source.positions_moved(&marked);
                    if !moved {
                        continue;
                    }
                    // A one-off move of marked text fades the underlines out
                    // until the rescan. Content that keeps moving (streaming
                    // text) would make that flicker, so then the rescan just
                    // replaces them; so does a move of only unmarked text
                    // (a spinner, another pane), which leaves the marks put.
                    let streaming =
                        last_move.is_some_and(|t: Instant| t.elapsed() < POSITION_CHECK * 3);
                    last_move = Some(Instant::now());
                    if marked_moved && !streaming {
                        EPOCH.fetch_add(1, Ordering::SeqCst);
                        tlog!("fade {} text moved", st.bundle_id);
                        post(Out::Fade);
                    }
                    Cmd::Dirty { rewalk: true }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else if st.owe_full.is_some() && !st.paused {
            // Rescans for edits reused the visible ranges of the last full
            // read: read in full once it's quiet, to pick up lines that came
            // into view meanwhile.
            match rx.recv_timeout(REFRESH_QUIET) {
                Ok(c) => c,
                Err(RecvTimeoutError::Timeout) => {
                    if crate::platform::typed_within(REFRESH_IDLE) {
                        continue;
                    }
                    Cmd::Dirty { rewalk: true }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(c) => c,
                Err(_) => return,
            }
        };
        st.apply(cmd);
        if !debounce_and_scan(&mut st, &rx, &tx, &post) {
            return;
        }
    }
}

/// Shortest gap between re-reads the window thumbnail asks for, doubled for
/// each one in a row while nobody touches the computer, up to `AUTO_GAP_MAX`.
const AUTO_GAP: Duration = Duration::from_secs(1);
const AUTO_GAP_MAX: Duration = Duration::from_secs(8);
/// Input this recent means the change on screen is likely the user's doing.
const AUTO_ACTIVE: Duration = Duration::from_secs(2);

/// Ask for a re-read because the window's pixels changed, unless the last
/// such re-read was too recent: a window whose content changes by itself
/// (Activity Monitor's numbers, a clock) was read by screenshot and OCR
/// every second for as long as it was in front, the same text each time.
/// With no key, click or scroll since, each re-read in a row waits twice as
/// long (1, 2, 4, 8 s); any input or notification starts over.
fn auto_read(st: &mut State, tx: &Sender<Cmd>, rewalk: bool) {
    if crate::platform::acted_within(AUTO_ACTIVE) {
        st.auto_reads = 0;
    }
    let gap = (AUTO_GAP * 2u32.saturating_pow(st.auto_reads.min(8))).min(AUTO_GAP_MAX);
    let rewalk = rewalk || st.auto_owed.unwrap_or(false);
    if st.auto_reads > 0 && st.auto_last.is_some_and(|t| t.elapsed() < gap) {
        st.auto_owed = Some(rewalk);
        return;
    }
    st.auto_reads += 1;
    st.auto_last = Some(Instant::now());
    st.auto_owed = None;
    st.auto_sent = true;
    let _ = tx.send(Cmd::Dirty { rewalk });
}

/// Hold the next read so it doesn't get in the way of the app it reads
/// (see `SLOW_READ_MS`): give the app back at least as long as the last scan
/// took, and while keys are being pressed, hold a full read that was slow
/// last time. Commands arriving meanwhile are applied. Returns false when
/// the channel is gone.
fn pace(st: &mut State, rx: &Receiver<Cmd>) -> bool {
    if st.owe_full.is_some_and(|t| t.elapsed() > REFRESH_EVERY)
        && !crate::platform::typed_within(REFRESH_IDLE)
    {
        st.source.invalidate();
        st.full_due = true;
    }
    let wait = |st: &mut State, d: Duration| match rx.recv_timeout(d) {
        Ok(c) => {
            st.apply(c);
            true
        }
        Err(RecvTimeoutError::Timeout) => true,
        Err(RecvTimeoutError::Disconnected) => false,
    };
    if let Some((end, cost)) = st.last_scan {
        let until = end + cost.min(MAX_GAP);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            if !wait(st, left) {
                return false;
            }
        }
    }
    if st.full_due && st.full_ms > SLOW_READ_MS {
        let start = Instant::now();
        while start.elapsed() < MAX_TYPING_HOLD && crate::platform::typed_within(TYPING_QUIET) {
            if !wait(st, Duration::from_millis(100)) {
                return false;
            }
        }
        let held = start.elapsed().as_secs_f64() * 1000.0;
        if held >= 100.0 {
            tlog!("read {} held {held:.0}ms for typing", st.bundle_id);
        }
    }
    true
}

/// Wait out the debounce, then read, scan and post one result. Returns
/// false when the channel is gone.
fn debounce_and_scan(
    st: &mut State,
    rx: &Receiver<Cmd>,
    tx: &Sender<Cmd>,
    post: &impl Fn(Out),
) -> bool {
    // Debounce: keep absorbing events until 150 ms of quiet (or 1 s).
    let first = Instant::now();
    loop {
        let left = MAX_WAIT.saturating_sub(first.elapsed());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(DEBOUNCE.min(left)) {
            Ok(c) => st.apply(c),
            Err(RecvTimeoutError::Timeout) => break,
            Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
    if !st.trusted {
        return true;
    }
    if st.paused {
        if let Some(o) = st.observer.take() {
            o.switch_off();
        }
        post(Out::Hide);
        st.draft = None;
        post_draft(st, post);
        return true;
    }
    let hidden = st.hidden_apps.contains(&st.bundle_id);
    post(Out::AppHidden(hidden));
    if hidden {
        st.retarget = None;
        if let Some(o) = st.observer.take() {
            o.switch_off();
        }
        st.watch_positions = false;
        post(Out::Hide);
        post(Out::Status {
            paragraphs: 0,
            tally: Default::default(),
            covered: false,
            screenshot: false,
        });
        return true;
    }
    if let Some(pid) = st.retarget.take() {
        st.observer = AppObserver::attach(pid, &st.bundle_id);
        // Reading method: the user's choice for this app, else automatic.
        // Electron apps (Claude, Slack) are read through accessibility, which
        // gives their exact text one message per element, but their hit test
        // sees through sticky headers and floating composers: a screenshot
        // of the window decides which underlines are actually visible.
        let electron =
            st.observer.as_ref().and_then(|o| o.web_ax()) == Some("AXManualAccessibility");
        let forced = crate::rules_file::app_modes().get(&st.bundle_id).copied();
        st.source.set_forced(forced);
        #[cfg(target_os = "macos")]
        st.source.set_visibility_mask(electron);
        #[cfg(not(target_os = "macos"))]
        let _ = electron;
        // A web tree we just switched on is built asynchronously and
        // announces nothing when ready: look again shortly.
        if st.observer.as_ref().is_some_and(|o| o.web_ax().is_some()) {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for ms in [500, 1500] {
                    std::thread::sleep(Duration::from_millis(ms));
                    let _ = tx.send(Cmd::Dirty { rewalk: true });
                }
            });
        }
        tlog!(
            "observe {} pid={} ok={} web_ax={:?} errs={:?}",
            st.bundle_id,
            pid,
            st.observer.is_some(),
            st.observer.as_ref().and_then(|o| o.web_ax()),
            st.observer.as_ref().map(|o| o.web_ax_errors.clone())
        );
    }
    if !pace(st, rx) {
        return false;
    }
    // Text changed (typing): marks stay up unless marked text other than
    // the box being typed in moved, which the anchors tell without a read
    // where the platform keeps them.
    let mut faded = false;
    if st.changed && !st.last_marks.is_empty() {
        let marked: std::collections::HashSet<usize> =
            outside_box(&st.last_marks, st.box_frame).map(|m| m.target).collect();
        if st.source.positions_moved(&marked).1 {
            EPOCH.fetch_add(1, Ordering::SeqCst);
            tlog!("fade {} text moved (edit)", st.bundle_id);
            post(Out::Fade);
            faded = true;
        }
    }
    let changed = std::mem::take(&mut st.changed);
    let epoch = EPOCH.load(Ordering::SeqCst);
    st.rules.refresh();
    st.source.set_extension_covers(crate::rules_file::extension_covers(&st.bundle_id));
    let t0 = Instant::now();
    if st.debug_ax {
        tlog!("focus {} {}", st.bundle_id, st.source.describe_focus());
    }
    let mut marks = st.scan_guarded();
    let read = st.source.stats;
    // A re-read below starts the stats over; keep the switch to
    // screenshot reading this read made.
    let switched_to_ocr = read.switched_to_ocr;
    if read.switched_to_tree {
        tlog!(
            "{} answers visible ranges slowly; reading its documents from their element tree",
            st.bundle_id
        );
    }
    let scan_cost = t0.elapsed();
    if read.ranges_reused {
        st.owe_full.get_or_insert_with(Instant::now);
    } else {
        // A screenshot read asks the app nothing.
        let shot = read.ocr.is_some() || read.by_screenshot;
        st.full_ms = if shot { 0.0 } else { read.walk_ms };
        st.full_due = false;
        st.owe_full = None;
    }
    // A read for edits alone isn't repeated to compare (nothing scrolled, so
    // positions aren't stale), nor one that held the app up for long, unless
    // the repeat is cheap: on Windows it reuses the visible ranges just read.
    let quick_settle =
        !read.ranges_reused && (cfg!(windows) || read.walk_ms <= SLOW_READ_MS);
    // Chrome updates element positions a few frames after a scroll
    // stops, so positions read right away can be stale. Read again
    // after a short pause and only draw once two reads agree.
    // OCR reads pixels, which are never stale; skip the second pass.
    // A walk that's still going (slow apps) is never re-read to compare.
    let partial = st.source.stats.continued || st.source.walk_pending();
    // Nor one whose visibility came from a screenshot (each read takes one).
    let settle_rounds = if st.source.stats.ocr.is_some()
        || st.mask_stats().is_some()
        || partial
        || !quick_settle
    {
        0
    } else {
        3
    };
    for _ in 0..settle_rounds {
        let Some(m) = &marks else { break };
        if m.is_empty() || EPOCH.load(Ordering::SeqCst) != epoch {
            break;
        }
        std::thread::sleep(SETTLE);
        let again = st.scan_guarded();
        let same = again.as_ref().is_some_and(|a| same_rects(m, a));
        marks = again;
        if same {
            break;
        }
        tlog!("rects moved between reads; reading again");
    }
    // A screenshot decided which lines show (Electron apps such as Claude
    // and Slack). It and the line positions asked of the app must come from
    // a page holding still: smooth scrolling keeps gliding after the last
    // scroll event, and a screenshot taken a moment before the positions
    // puts every line 10-15 px off its text, so fully visible lines look
    // hidden and their marks drop out until the next read. The text under
    // the marks moved during the read: read again, and draw only a read the
    // page held still through.
    let mut unsettled = false;
    if st.mask_stats().is_some() {
        for round in 0..=MASK_SETTLE_ROUNDS {
            let Some(m) = &marks else { break };
            if EPOCH.load(Ordering::SeqCst) != epoch {
                break;
            }
            // Chromium also updates element positions a few frames after
            // a scroll stops: look a moment after the read, not right at
            // its end, so positions that were stale during it show as moved.
            std::thread::sleep(SETTLE);
            let marked: HashSet<usize> = m.iter().map(|m| m.target).collect();
            let (any, marked_moved) = st.source.positions_moved(&marked);
            // Nothing marked now, but marks were up: the read may have
            // dropped them all because the page moved under it.
            let moved = marked_moved || (marked.is_empty() && !st.last_marks.is_empty() && any);
            if !moved {
                unsettled = false;
                break;
            }
            unsettled = true;
            if round == MASK_SETTLE_ROUNDS {
                break;
            }
            tlog!("text moved during the screenshot read; reading again");
            marks = st.scan_guarded();
        }
    }
    if unsettled {
        // Still moving after a few reads: draw this one, and read again
        // once the page has had time to come to rest.
        let tx = tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(250));
            let _ = tx.send(Cmd::Dirty { rewalk: true });
        });
    }
    st.last_scan = Some((Instant::now(), scan_cost));
    let s = st.source.stats;
    if let Some((cap, ocr, lines)) = s.ocr {
        tlog!(
            "ocr {} capture={cap:.0}ms vision={ocr:.0}ms lines={lines}",
            st.bundle_id
        );
    }
    if st.mask_reused() {
        tlog!("mask {} reused (text and window unchanged)", st.bundle_id);
    } else if let Some((cap, ocr, lines)) = st.mask_stats() {
        let (why, changed) = st.mask_miss().unwrap_or(("?", 0.0));
        tlog!(
            "mask {} capture={cap:.0}ms vision={ocr:.0}ms lines={lines} fresh={why} changed={changed:.4}",
            st.bundle_id
        );
    }
    if let Some(e) = s.ocr_fail {
        tlog!("ocr {} failed: {e}", st.bundle_id);
    }
    if s.needs_screen_capture {
        post(Out::NeedsScreenCapture);
    }
    tlog!(
        "read {} {} nodes={}{} fields={} blocks={} pieces={} {:.1}ms bytes={} winfail={} shot={} switched={} tree={} pending={}{}",
        st.bundle_id,
        if read.ranges_reused {
            "reused"
        } else if read.cached {
            "cached"
        } else {
            "walk"
        },
        s.nodes,
        if s.cut_short { "+" } else { "" },
        s.fields,
        s.blocks,
        s.pieces,
        read.walk_ms,
        s.bytes,
        s.window_failed,
        s.by_screenshot,
        s.switched_to_ocr,
        s.tree_docs,
        st.source.walk_pending(),
        match st.unplaced() {
            0 => String::new(),
            n => format!(" unplaced={n}"),
        },
    );
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    #[cfg(target_os = "macos")]
    if let (Some(obs), Some(el)) = (st.observer.as_mut(), st.source.focused()) {
        obs.watch_focused(el);
    }
    if st.source.stats.by_screenshot {
        st.front_window = st.pid.and_then(crate::platform::front_window_id);
    }
    if read.switched_to_tree {
        let _ = tx.send(Cmd::Dirty { rewalk: true });
    }
    if switched_to_ocr || st.source.stats.switched_to_ocr {
        tlog!(
            "{} answers too slowly; reading it by screenshot",
            st.bundle_id
        );
        let _ = tx.send(Cmd::Dirty { rewalk: true });
    }
    match marks {
        Some(new_marks) => {
            // The draft chip checks the box being typed in: no underlines
            // or bars inside it, only the chip.
            let new_marks: Vec<Mark> = match st.chip_box {
                Some(b) => new_marks.into_iter().filter(|m| !in_frame(m, b)).collect(),
                None => new_marks,
            };
            // A continued walk adds to what the previous passes found.
            let marks = if st.source.stats.continued {
                let mut all = std::mem::take(&mut st.last_marks);
                all.extend(new_marks);
                all
            } else {
                new_marks
            };
            // How much the drawn set changed since the last scan: lines that
            // come and go between reads of unmoved text show as blinking.
            let key = |m: &slop_platform::Mark| {
                (m.rect.x.round() as i64, m.rect.y.round() as i64, m.rect.w.round() as i64)
            };
            let before: std::collections::HashSet<_> = st.last_marks.iter().map(key).collect();
            let now: std::collections::HashSet<_> = marks.iter().map(key).collect();
            let (added, removed) = (now.difference(&before).count(), before.difference(&now).count());
            // After an edit, marks outside the box being typed in that
            // went from one place to another: the text under them moved
            // (where no anchors could tell before the read). Fade out and
            // draw once a read finds them holding still.
            let moved_elsewhere = changed && !faded && {
                let before: std::collections::HashSet<_> =
                    outside_box(&st.last_marks, st.box_frame).map(key).collect();
                let now: std::collections::HashSet<_> =
                    outside_box(&marks, st.box_frame).map(key).collect();
                now.difference(&before).next().is_some() && before.difference(&now).next().is_some()
            };
            st.last_marks = marks.clone();
            if moved_elsewhere {
                EPOCH.fetch_add(1, Ordering::SeqCst);
                tlog!("fade {} text moved (edit, read)", st.bundle_id);
                post(Out::Fade);
                let tx = tx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(250));
                    let _ = tx.send(Cmd::Dirty { rewalk: false });
                });
                post_draft(st, post);
                return true;
            }
            st.marks_here = !marks.is_empty();
            st.tree_waits = 0;
            if st.source.walk_pending() {
                let _ = tx.send(Cmd::Dirty { rewalk: false });
            }
            st.watch_positions =
                !marks.is_empty() && st.observer.as_ref().is_some_and(|o| o.web_ax().is_some());
            let mut ids: Vec<&str> = marks.iter().map(|m| m.rule_id.as_str()).collect();
            ids.dedup();
            tlog!(
                "scan {} marks={} (+{added} -{removed}) rules=[{}] {:.1}ms",
                st.bundle_id,
                marks.len(),
                ids.join(","),
                ms
            );
            // Each flagged text once, by the card its marks share.
            let mut seen = std::collections::HashSet::new();
            let tally = crate::why::Tally::of(
                marks
                    .iter()
                    .filter_map(|m| m.card.as_deref())
                    .filter(|c| seen.insert(*c as *const slop_platform::WhyCard)),
            );
            post(Out::Show {
                epoch,
                marks,
                slow: ms > 1000.0,
                front: st.source.front_window(),
                typing_box: st.box_frame,
            });
            post(Out::Status {
                paragraphs: st.last_counts.0,
                tally,
                covered: false,
                screenshot: st.source.stats.by_screenshot || st.source.stats.ocr.is_some(),
            });
        }
        None if st.source.stats.window_failed => {
            // The app didn't answer in time (busy Keynote). Keep what is
            // drawn rather than wiping it, and try again shortly.
            tlog!(
                "scan {} window lookup timed out; keeping underlines",
                st.bundle_id
            );
            let tx = tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(1500));
                let _ = tx.send(Cmd::Dirty { rewalk: true });
            });
        }
        None => {
            st.watch_positions = false;
            tlog!("scan {} no readable field {:.1}ms", st.bundle_id, ms);
            // An Electron app builds its accessibility tree some time after
            // it's switched on (Slack turns it off again in the background,
            // and can take seconds), announcing nothing: keep looking for a
            // while rather than wait for the next change.
            let web = st.observer.as_ref().is_some_and(|o| o.web_ax().is_some());
            if web && !st.source.stats.by_screenshot && st.tree_waits < TREE_WAITS {
                st.tree_waits += 1;
                // Look often at first: a tree that is being rebuilt usually
                // turns up within a second, and every look costs ~10 ms.
                let wait = if st.tree_waits <= 6 { 150 } else { 500 };
                let tx = tx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(wait));
                    let _ = tx.send(Cmd::Dirty { rewalk: true });
                });
                // A tree that drops out for a moment between two reads of
                // the same window (seen in Electron apps) would make every
                // mark blink: keep them through the first quick looks.
                if st.marks_here && st.tree_waits <= 2 {
                    tlog!("scan {} keeping marks while the tree comes back", st.bundle_id);
                    post_draft(st, post);
                    return true;
                }
            }
            st.marks_here = false;
            post(Out::Hide);
            post(Out::Status {
                paragraphs: 0,
                tally: Default::default(),
                covered: st.source.stats.covered,
                screenshot: st.source.stats.by_screenshot,
            });
        }
    }
    post_draft(st, post);
    true
}

/// The mark's line is in the box.
fn in_frame(m: &Mark, b: slop_platform::Rect) -> bool {
    b.contains(m.rect.x + m.rect.w / 2.0, m.rect.y + m.rect.h / 2.0)
}

/// Marks not in the box being typed in.
fn outside_box(
    marks: &[Mark],
    frame: Option<slop_platform::Rect>,
) -> impl Iterator<Item = &Mark> {
    marks.iter().filter(move |m| !frame.is_some_and(|b| in_frame(m, b)))
}

/// Send the draft chip to the main thread when it changed.
fn post_draft(st: &mut State, post: &impl Fn(Out)) {
    let now = st.draft.take();
    if now != st.draft_posted {
        st.draft_posted = now.clone();
        post(Out::Draft(now));
    }
}

fn same_rects(a: &[Mark], b: &[Mark]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            (x.rect.x - y.rect.x).abs() < 0.5
                && (x.rect.y - y.rect.y).abs() < 0.5
                && (x.rect.w - y.rect.w).abs() < 0.5
        })
}


impl State {
    /// The last read's visibility-mask screenshot, if it took one.
    fn mask_stats(&self) -> Option<(f64, f64, usize)> {
        #[cfg(target_os = "macos")]
        return self.source.stats.mask;
        #[cfg(not(target_os = "macos"))]
        return None;
    }

    /// The last read kept the previous visibility mask (nothing changed).
    fn mask_reused(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.source.stats.mask_reused;
        #[cfg(not(target_os = "macos"))]
        return false;
    }

    /// Why the last read took a fresh mask, and the thumbnail change.
    fn mask_miss(&self) -> Option<(&'static str, f64)> {
        #[cfg(target_os = "macos")]
        return self.source.stats.mask_miss;
        #[cfg(not(target_os = "macos"))]
        return None;
    }

    /// Text boxes the last read took from a screenshot because
    /// accessibility couldn't place their text.
    fn unplaced(&self) -> usize {
        #[cfg(target_os = "macos")]
        return self.source.stats.unplaced;
        #[cfg(not(target_os = "macos"))]
        return 0;
    }

    /// Shown again after being paused in this app: while paused the app's
    /// observer was dropped, so attach it again as on activation. Without
    /// it Electron apps were read with no visibility mask (underlines on
    /// text under sticky headers) and positions weren't watched.
    fn reattach(&mut self) {
        if let Some(pid) = self.pid {
            self.retarget = Some(pid);
            self.full_due = true;
        }
    }

    fn apply(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Dirty { rewalk } => {
                if rewalk {
                    self.source.invalidate();
                    self.full_due = true;
                }
            }
            Cmd::Restructured => {
                self.source.invalidate_structure();
                self.full_due = true;
            }
            Cmd::Changed { rewalk } => {
                if rewalk {
                    // Structure only (see ui reflowed): nothing scrolled.
                    self.source.invalidate_structure();
                    self.full_due = true;
                }
                self.changed = true;
            }
            Cmd::Activated { pid, bundle_id } => {
                self.tree_waits = 0;
                self.marks_here = false;
                self.pid = Some(pid);
                self.front_window = None;
                self.source.set_app(pid, &bundle_id);
                self.full_due = true;
                self.owe_full = None;
                self.bundle_id = bundle_id;
                self.retarget = Some(pid);
            }
            Cmd::Paused(p) => self.paused = p,
            Cmd::Sensitivity(s) => self.opts.sensitivity = s,
            Cmd::Trusted => self.trusted = true,
            Cmd::ReloadModels => self.reload_models(),
            Cmd::FamilyNames(on) => {
                self.family_on = on;
                if !on {
                    // Frees the family model's memory.
                    self.family.line(false, "");
                }
                tlog!("family names {}", if on { "on" } else { "off" });
            }
            Cmd::Drafts(on) => {
                self.drafts_on = on;
                self.draft_cache.clear();
                tlog!("check drafts {}", if on { "on" } else { "off" });
            }
            Cmd::SetAppMode { bundle_id, mode } => {
                let mut m = crate::rules_file::app_modes();
                match mode {
                    Some(v) => m.insert(bundle_id.clone(), v),
                    None => m.remove(&bundle_id),
                };
                crate::rules_file::save_app_modes(&m);
                if bundle_id == self.bundle_id {
                    self.source.set_forced(mode);
                }
                tlog!("{bundle_id}: read by {mode:?} (settings)");
            }
            Cmd::SetAppHidden { bundle_id, hidden } => {
                if hidden {
                    self.hidden_apps.insert(bundle_id.clone());
                } else {
                    self.hidden_apps.remove(&bundle_id);
                }
                crate::rules_file::save_hidden_apps(&self.hidden_apps);
                if !hidden && bundle_id == self.bundle_id {
                    self.reattach();
                }
                tlog!("{bundle_id}: marks {} (settings)", if hidden { "hidden" } else { "shown" });
            }
            Cmd::DraftOptions { min_words, show_clean } => {
                self.draft_min_words = min_words;
                self.draft_show_clean = show_clean;
            }
            Cmd::DraftHidden => self.draft_posted = None,
            Cmd::HideApp(hide) => {
                if hide {
                    self.hidden_apps.insert(self.bundle_id.clone());
                } else {
                    self.hidden_apps.remove(&self.bundle_id);
                }
                crate::rules_file::save_hidden_apps(&self.hidden_apps);
                if !hide {
                    self.reattach();
                }
                tlog!("{}: marks {}", self.bundle_id, if hide { "hidden" } else { "shown" });
            }
        }
    }

    /// Parts of underline rects that are actually visible: cut out other
    /// windows in front, then check three points along each line with the
    /// app's hit test and drop the thirds where something else is on top.
    fn visible_parts(
        &self,
        target: usize,
        rects: Vec<(slop_platform::Rect, slop_platform::Rect)>,
        covers: &[slop_platform::Rect],
        hit_budget: &mut usize,
    ) -> Vec<(slop_platform::Rect, slop_platform::Rect)> {
        let mut out = Vec::new();
        for (r, clip) in rects {
            for piece in slop_platform::geometry::uncovered(r, covers) {
                if *hit_budget < 3 {
                    out.push((piece, clip));
                    continue;
                }
                *hit_budget -= 3;
                let y = piece.y + piece.h * 0.6;
                let third = piece.w / 3.0;
                for k in 0..3 {
                    let x = piece.x + third * (k as f64 + 0.5);
                    if self.source.text_on_top(target, x, y) != Some(false) {
                        out.push((
                            slop_platform::Rect::new(
                                piece.x + third * k as f64,
                                piece.y,
                                third,
                                piece.h,
                            ),
                            clip,
                        ));
                    }
                }
            }
        }
        // Rejoin thirds that are all still there.
        out = slop_platform::geometry::merge_line_rects(out.iter().map(|o| o.0).collect(), 1.0)
            .into_iter()
            .map(|r| {
                (
                    r,
                    out.iter().find(|o| o.0.intersects(&r)).map_or(r, |o| o.1),
                )
            })
            .collect();
        out
    }

    fn reload_models(&mut self) {
        self.models_mtime =
            slop_model::registry::root().and_then(|r| slop_model::registry::selection_mtime(&r));
        let l = load_models();
        self.model_names = l.names.clone();
        self.drops.clear();
        self.family.reload();
        self.model = l.slide;
        self.message_model = l.message;
        self.message_off = l.message_off;
        self.model_last = None;
        self.model_flag = None;
        self.model_cache.clear();
        self.passages.clear();
        self.hot_memo.clear();
        self.whole_memo.clear();
        self.passage_verdict.clear();
        self.model_explain = None;
        self.explain_cache.clear();
    }

    /// In Keynote and PowerPoint, the text on the slide itself: the boxes in
    /// the canvas column holding the most words, leaving out the format
    /// inspector, notes and other panels. Elsewhere, and for screenshot
    /// reads, every snapshot.
    fn slide_snaps<'a>(
        &self,
        snaps: &'a [slop_platform::TextSnapshot],
    ) -> Vec<&'a slop_platform::TextSnapshot> {
        if !DECK_APPS.contains(&self.bundle_id.as_str()) {
            return snaps.iter().collect();
        }
        let clips: Vec<Option<slop_platform::Rect>> = snaps
            .iter()
            .map(|s| self.source.target_clip(s.target))
            .collect();
        // Keynote clips each slide text box to its own part of the canvas
        // scroll view, so the boxes on the slide share the canvas's left
        // edge and width while their tops differ. Pick the column of clips
        // (left edge and width) holding the most words: the slide, not the
        // inspector, notes or a one-word window-wide block.
        let col = |r: &slop_platform::Rect| (r.x.round() as i64, r.w.round() as i64);
        let mut words: std::collections::BTreeMap<(i64, i64), usize> = Default::default();
        for (s, c) in snaps.iter().zip(&clips) {
            if let Some(r) = c {
                *words.entry(col(r)).or_default() += s.text.expose()[s.visible.clone()]
                    .split_whitespace()
                    .count();
            }
        }
        // BTreeMap order makes a tie pick the same column every time.
        let Some(canvas) = words.into_iter().max_by_key(|&(_, n)| n).map(|(k, _)| k) else {
            return snaps.iter().collect();
        };
        let same = |r: &slop_platform::Rect| {
            let (x, w) = col(r);
            (x - canvas.0).abs() <= 1 && (w - canvas.1).abs() <= 1
        };
        snaps
            .iter()
            .zip(&clips)
            .filter(|(_, c)| c.as_ref().map_or(true, same))
            .map(|(s, _)| s)
            .collect()
    }

    /// For deck apps: add this scan's text boxes to the deck's evidence and
    /// say whether the slide on screen passes the `[slide]` threshold or the
    /// deck as a whole passes the `[deck]` threshold.
    fn deck_flag(&mut self, snaps: &[&slop_platform::TextSnapshot]) -> bool {
        // Cleared first: a flag left over from a deck must not follow the
        // user into another app.
        self.model_flag = None;
        let web_deck = self.source.web_deck().map(str::to_owned);
        if !DECK_APPS.contains(&self.bundle_id.as_str()) && web_deck.is_none() {
            return false;
        }
        let engine = &self.rules.engine;
        // The slide on screen, scored on its own: no paging needed.
        let mut here = slop_engine::Evidence::default();
        for snap in snaps {
            let text = snap.text.expose();
            here.merge(&engine.evidence(&text[snap.visible.clone()]));
        }
        let slide_flag = match (
            engine.slide_score(&here),
            engine.slide_threshold(self.opts.sensitivity),
        ) {
            (Some(s), Some(t)) => s >= t,
            _ => false,
        };
        // The local slide model, when installed, judges the slide on its own.
        if let Some(m) = &self.model {
            if here.words >= slop_engine::SLIDE_MIN_WORDS {
                use std::hash::{Hash, Hasher};
                let text: Vec<&str> = snaps
                    .iter()
                    .map(|s| &s.text.expose()[s.visible.clone()])
                    .collect();
                let text = text.join("\n");
                let mut h = std::collections::hash_map::DefaultHasher::new();
                text.hash(&mut h);
                let k = h.finish();
                let p = match self.model_last {
                    Some((kk, p)) if kk == k => Some(p),
                    _ => {
                        let t = Instant::now();
                        let p = m.score(&text).ok();
                        if let Some(p) = p {
                            tlog!(
                                "slide model {} p={p:.4} {:.0}ms",
                                self.bundle_id,
                                t.elapsed().as_secs_f64() * 1000.0
                            );
                            self.model_last = Some((k, p));
                        }
                        p
                    }
                };
                let th = match self.opts.sensitivity {
                    Sensitivity::Low => m.thresholds.low,
                    Sensitivity::Normal => m.thresholds.normal,
                    Sensitivity::High => m.thresholds.high,
                };
                self.model_flag = p.filter(|&p| p >= th);
                if self.model_flag.is_some() && self.model_explain.as_ref().map(|e| e.0) != Some(k)
                {
                    let parts: Vec<&str> = snaps
                        .iter()
                        .map(|s| &s.text.expose()[s.visible.clone()])
                        .collect();
                    let t = Instant::now();
                    // Mark the lines whose fix clears the flag (see
                    // explain_until), so fixing them doesn't surface new ones.
                    let flag_margin = (th / (1.0 - th).max(1e-7)).ln();
                    if let Ok(e) = m.explain_until(&parts, EXPLAIN_UNITS, flag_margin) {
                        tlog!(
                            "slide explain {} key_lines={} {:.0}ms",
                            self.bundle_id,
                            e.units.len(),
                            t.elapsed().as_secs_f64() * 1000.0
                        );
                        self.model_explain = Some((k, e));
                    }
                }
            }
        }
        let slide_flag = slide_flag || self.model_flag.is_some();
        let Some(threshold) = self.rules.engine.deck_threshold(self.opts.sensitivity) else {
            return slide_flag;
        };
        let key = (self.bundle_id.clone(), self.front_window, web_deck);
        if self.deck.key.as_ref() != Some(&key) {
            self.deck = DeckMemo {
                key: Some(key),
                ..DeckMemo::default()
            };
        }
        if self.bundle_id.contains("Keynote") {
            self.read_whole_keynote_deck();
        }
        for snap in snaps {
            let text = snap.text.expose();
            let region = &text[snap.visible.clone()];
            if region.trim().is_empty() {
                continue;
            }
            let k = box_key(region);
            if self.deck.boxes.len() < DECK_BOXES || self.deck.boxes.contains_key(&k) {
                self.deck
                    .boxes
                    .insert(k, self.rules.engine.evidence(region));
            }
        }
        let mut all = slop_engine::Evidence::default();
        for ev in self.deck.boxes.values() {
            all.merge(ev);
        }
        let score = self.rules.engine.deck_score(&all).unwrap_or(0.0);
        let flagged = score >= threshold;
        if flagged != self.deck.flagged {
            tlog!(
                "deck {} boxes={} score={score:.2} flagged={flagged}",
                self.bundle_id,
                self.deck.boxes.len()
            );
            self.deck.flagged = flagged;
        }
        flagged || slide_flag
    }

    /// Keynote: read every slide at once (off this thread), so the deck is
    /// scored as soon as it is open. Re-read every `DECK_REREAD` for edits.
    fn read_whole_keynote_deck(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.deck.read {
            match rx.try_recv() {
                Ok(Some((_name, boxes))) => {
                    for b in &boxes {
                        let k = box_key(b);
                        if self.deck.boxes.len() < DECK_BOXES || self.deck.boxes.contains_key(&k) {
                            self.deck.boxes.insert(k, self.rules.engine.evidence(b));
                        }
                    }
                    tlog!("deck-read {} boxes={}", self.bundle_id, boxes.len());
                    self.deck.read = None;
                }
                Ok(None) | Err(TryRecvError::Disconnected) => self.deck.read = None,
                Err(TryRecvError::Empty) => {}
            }
        } else if self
            .deck
            .read_at
            .map_or(true, |t| t.elapsed() > DECK_REREAD)
        {
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::keynote::read_front_deck(Duration::from_secs(10)));
            });
            self.deck.read = Some(rx);
            self.deck.read_at = Some(Instant::now());
        }
    }

    /// [`Self::scan_once`], but a bug in one scan costs that scan, not
    /// every highlight after it: a panic is logged, the model's per-text
    /// memory is dropped, and the next scan starts clean.
    fn scan_guarded(&mut self) -> Option<Vec<Mark>> {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.scan_once())) {
            Ok(m) => m,
            Err(e) => {
                let msg = e
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| e.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                // String-slicing panics quote the text in backticks: keep
                // the log free of it.
                let msg = msg.split('`').next().unwrap_or_default();
                tlog!("scan panicked in {}: {msg}", self.bundle_id);
                self.passages.clear();
                self.hot_memo.clear();
                self.whole_memo.clear();
                self.passage_verdict.clear();
                self.model_cache.clear();
                self.explain_cache.clear();
                self.source.invalidate();
                None
            }
        }
    }

    /// "Check my drafts": the chip for the text box being typed in, from
    /// this scan's read. The box comes from accessibility in every app;
    /// its text too, or, when the window is read by screenshot and the box
    /// holds no readable text, the screenshot's paragraphs inside it.
    fn draft_pass(
        &mut self,
        snaps: &[slop_platform::TextSnapshot],
        b: Option<crate::platform::DraftBox>,
    ) -> Option<DraftView> {
        // The Chrome extension shows its own chip on web pages.
        if !self.drafts_on || self.source.stats.covered {
            self.draft_focus = None;
            return None;
        }
        let Some(b) = b else {
            self.draft_focus = None;
            return None;
        };
        let joined;
        let text = match &b.text {
            Some(t) if !t.expose().trim().is_empty() => t.expose(),
            _ => {
                let inside: Vec<&str> = snaps
                    .iter()
                    .filter(|s| {
                        self.source.ocr_place(s.target).is_some_and(|r| {
                            b.frame.contains(r.x + r.w / 2.0, r.y + r.h / 2.0)
                        })
                    })
                    .map(|s| &s.text.expose()[s.visible.clone()])
                    .collect();
                if inside.is_empty() {
                    return None;
                }
                joined = inside.join("\n");
                joined.as_str()
            }
        };
        // Only once the person types in the box: a box that merely has
        // focus (an editor's hidden input over a slide nobody is editing,
        // or a reply box clicked into) gets no chip. Typing is the box's
        // text changing while a key was just pressed.
        let h = {
            use std::hash::{Hash, Hasher};
            let mut s = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut s);
            s.finish()
        };
        let keyed = crate::platform::typed_within(Duration::from_secs_f64(TYPED_SECS));
        match &mut self.draft_focus {
            Some(f) if f.element == b.element => {
                if !f.typed && f.first != h && keyed {
                    f.typed = true;
                }
            }
            _ => {
                self.draft_focus = Some(DraftFocus {
                    element: b.element.clone(),
                    first: h,
                    typed: false,
                })
            }
        }
        if !self.draft_focus.as_ref().is_some_and(|f| f.typed) {
            return None;
        }
        // From here the chip checks this box (even while the draft is too
        // short for it to show): its marks are left to the chip.
        self.chip_box = Some(b.frame);
        let model = if self.message_off {
            None
        } else {
            self.message_model.as_ref().or(self.model.as_ref())
        };
        let d = crate::draft::check(
            &self.rules.engine,
            model,
            text,
            self.opts,
            self.draft_min_words,
            &mut self.draft_cache,
        )?;
        if d.level.is_none() && d.whole.is_none() && !self.draft_show_clean {
            return None;
        }
        // Metadata only, when it changes: where the text came from, its
        // size, the model's score and how many lines were listed.
        let sig = (
            b.text.is_some(),
            d.words,
            d.p.map(|p| (p * 1000.0) as i32),
            d.lines.len(),
        );
        if self.draft_log != Some(sig) {
            self.draft_log = Some(sig);
            tlog!(
                "draft {} from={} words={} p={} lines={} level={:?}",
                self.bundle_id,
                if b.text.is_some() { "ax" } else { "screenshot" },
                d.words,
                d.p.map_or("-".into(), |p| format!("{p:.3}")),
                d.lines.len(),
                d.level
            );
        }
        Some(DraftView {
            anchor: b.frame,
            caret: b.caret,
            app: self.bundle_id.clone(),
            label: d.label(),
            level: d.level,
            lines: d
                .lines
                .into_iter()
                .map(|l| (l.quote, l.hint, l.severity))
                .collect(),
            whole: d.whole,
        })
        // The draft's text is dropped here.
    }

    /// Read, scan, locate. `None` when the window has no readable text.
    fn scan_once(&mut self) -> Option<Vec<Mark>> {
        let models =
            slop_model::registry::root().and_then(|r| slop_model::registry::selection_mtime(&r));
        if models != self.models_mtime {
            self.reload_models();
        }
        let mut snaps = self.source.snapshots();
        // A web deck's speaker notes go last: the slide is judged without
        // them, and they are judged as writing on their own.
        snaps.sort_by_key(|s| self.source.off_slide(s.target));
        let on_slide = snaps
            .iter()
            .take_while(|s| !self.source.off_slide(s.target))
            .count();
        // The box being typed in. Its text is judged on its own below, never
        // stitched onto a message seen elsewhere in the window (a pasted
        // line also shown in a chat above would inherit that message's
        // verdict), so the underlines and the draft chip agree.
        let dbox = if self.source.stats.covered {
            None
        } else {
            crate::platform::draft_box(&self.source)
        };
        let box_frame = dbox.as_ref().map(|b| b.frame);
        self.box_frame = box_frame;
        self.chip_box = None;
        self.draft = self.draft_pass(&snaps, dbox);
        // Paragraphs for "2 of 15 paragraphs flagged": texts of a sentence's
        // length or more, so menus, status bars and blank lines don't count.
        let paragraphs = snaps
            .iter()
            .filter(|s| {
                s.text
                    .expose()
                    .get(s.visible.clone())
                    .is_some_and(|t| t.split_whitespace().nth(PARAGRAPH_WORDS - 1).is_some())
            })
            .count();
        self.last_counts = (paragraphs, 0);
        if snaps.is_empty() {
            return None;
        }
        let mut marks = Vec::new();
        // For the hover card: the model's verdict on each text element it
        // judged, with the text it judged (dropped with the snapshots).
        let mut verdicts: std::collections::HashMap<usize, std::rc::Rc<CardModel>> =
            Default::default();
        // Occlusion: windows in front of this one, and (for accessibility
        // reads) hit tests along each underline against what's on top.
        // Screenshot reads only ever see what's visible.
        let shot = self.source.stats.by_screenshot || self.source.stats.ocr.is_some();
        let covers = if shot {
            Vec::new()
        } else {
            self.source.windows_above()
        };
        let mut hit_budget = if shot { 0 } else { MAX_HIT_TESTS };
        let slide = self.slide_snaps(&snaps[..on_slide]);
        let deck_flag = self.deck_flag(&slide);
        // A slide the local model flags gets its line under the lines that
        // drive the flag (or every line), so it shows even when no single
        // phrase is underlined.
        if let Some(p) = self.model_flag {
            let parts: Vec<&str> = slide
                .iter()
                .map(|s| &s.text.expose()[s.visible.clone()])
                .collect();
            // Only an explanation of this slide's text: a stale one would
            // point at lines of another slide.
            let here = self.model_last.map(|m| m.0);
            let explain = self
                .model_explain
                .as_ref()
                .filter(|e| Some(e.0) == here)
                .map(|e| e.1.clone())
                .unwrap_or_default();
            let mut why = self
                .model
                .as_ref()
                .map(|m| m.why(p, "slide"))
                .unwrap_or_default();
            let sev = severity_of(self.model.as_ref().map_or(0, |m| m.grade(p)));
            why.push(' ');
            why.push_str(&explain.describe(&parts, "slide"));
            why.push_str(&style_reasons(&parts.join("\n")));
            // Mark the lines that drive the flag, so it's clear what to
            // change; the whole slide only when no line stands out (it
            // reads this way as a whole).
            if explain.units.is_empty() {
                for snap in &slide {
                    model_bars(&mut self.source, snap, &why, sev, &mut marks);
                }
            } else {
                for u in &explain.units {
                    if let Some(snap) = slide.get(u.part) {
                        model_bars_in(&mut self.source, snap, u.range.clone(), &why, sev, &mut marks);
                    }
                }
            }
            if let Some(m) = &self.model {
                let cm = CardModel::new(
                    m,
                    p,
                    "slide",
                    &self.model_names.0,
                    &parts,
                    slide.iter().map(|s| s.target),
                    &explain,
                    None,
                );
                for s in &slide {
                    verdicts.insert(s.target, cm.clone());
                }
            }
        }
        // Lines on a slide are not judged one by one: most are too short
        // to judge, and on human decks the message model flagged about 1 in
        // 6 lines of 15+ words (SEC slides with a flagged line: 0.8% -> 19%),
        // for under 1 point more AI caught (slidecheck/elements.md, 2026-11-30).
        // Everywhere else (Slack, mail, documents, web pages): the same model
        // judges each message of 15+ words as a whole.
        let in_deck =
            DECK_APPS.contains(&self.bundle_id.as_str()) || self.source.web_deck().is_some();
        let other = if self.message_off {
            None
        } else {
            self.message_model.as_ref().or(self.model.as_ref())
        };
        // In a deck, only its speaker notes: the slide was judged above.
        let notes_only = in_deck && on_slide < snaps.len();
        if let (false, Some(m)) = (in_deck && !notes_only, other) {
            let snaps: &[slop_platform::TextSnapshot] = if in_deck {
                &snaps[on_slide..]
            } else {
                &snaps[..]
            };
            let th = match self.opts.sensitivity {
                Sensitivity::Low => m.thresholds.low,
                Sensitivity::Normal => m.thresholds.normal,
                Sensitivity::High => m.thresholds.high,
            };
            let what = if m.kind() == "message" {
                "message"
            } else {
                "text"
            };
            let (mut fresh, mut scored, mut flagged, mut explained) = (0, 0, 0, 0);
            let mut levels = [0usize; 3];
            // A long message is read a screenful at a time. Group the
            // paragraphs that sit together into one message, stitch it onto
            // what was seen of it before, and judge the whole thing, so the
            // verdict doesn't change as it scrolls.
            // Screenshot reads come in slices and are grouped;
            // accessibility reads give whole paragraphs and are not.
            // So is text read from a screenshot because accessibility
            // couldn't place it (a terminal).
            let by_shot = self.source.stats.by_screenshot
                || self.source.stats.ocr.is_some()
                || self.unplaced() > 0;
            let whole_messages = by_shot;
            // Text the app keeps in the page but doesn't draw (hidden or
            // virtualized parts of Electron apps) isn't judged. When an app
            // can't report glyph bounds at all, keep everything.
            let drawn: Vec<bool> = snaps
                .iter()
                .map(|s| self.source.on_screen(s.target))
                .collect();
            let all_hidden = !drawn.iter().any(|&d| d);
            let mut places: Vec<Option<Place>> = snaps
                .iter()
                .map(|s| {
                    // Off: every paragraph stands alone, judged as shown.
                    if !whole_messages {
                        return None;
                    }
                    self.source.text_place(s.target).map(|(r, h)| Place {
                        x: r.x,
                        top: r.y,
                        bottom: r.y + r.h,
                        line_h: h,
                        header: passage::is_header(
                            s.text.expose()[s.visible.clone()]
                                .lines()
                                .next()
                                .unwrap_or(""),
                        ),
                    })
                })
                .collect();
            // Layout probe (numbers only): each screen paragraph's gap to the
            // one above and left-edge shift in line heights, its word count,
            // and H when it starts with a chat header.
            if std::env::var_os("TELLS_DEBUG_PASSAGE").is_some()
                && places.iter().any(|p| p.is_some())
            {
                let mut prev: Option<Place> = None;
                let mut row = Vec::new();
                for (i, p) in places.iter().enumerate() {
                    let Some(p) = *p else { continue };
                    let snap = &snaps[i];
                    let w = snap.text.expose()[snap.visible.clone()]
                        .split_whitespace()
                        .count();
                    let hd = if p.header { "H" } else { "" };
                    row.push(match prev {
                        Some(q) => {
                            let h = q.line_h.min(p.line_h).max(1.0);
                            let gap = (p.top - q.bottom) / h;
                            let dx = (p.x - q.x) / h;
                            format!("{gap:.2}/{dx:.1}/{w}w{hd}")
                        }
                        None => format!("top/{w}w{hd}"),
                    });
                    prev = Some(p);
                }
                tlog!("layout {} {}", self.bundle_id, row.join(" "));
            }
            // A text run read through accessibility can wrap over several
            // lines; no paragraph's line is taller than the typical one.
            let mut hs: Vec<f64> = places.iter().flatten().map(|p| p.line_h).collect();
            hs.sort_by(f64::total_cmp);
            if let Some(&typical) = hs.get(hs.len() / 2) {
                for p in places.iter_mut().flatten() {
                    p.line_h = p.line_h.min(typical);
                }
            }
            // Paragraphs in the box being typed in, or (screenshot reads)
            // in any editable box: a draft, judged on its own and never
            // stitched onto a remembered message it happens to repeat.
            let in_box: Vec<bool> = snaps
                .iter()
                .map(|s| {
                    box_frame.is_some_and(|b| {
                        self.source
                            .text_place(s.target)
                            .is_some_and(|(r, _)| b.contains(r.x + r.w / 2.0, r.y + r.h / 2.0))
                    }) || (by_shot && in_editable(&self.source, s.target))
                })
                .collect();
            let mut groups = passage::group(&places);
            if in_box.iter().any(|&b| b) {
                for g in groups.iter_mut() {
                    g.retain(|&i| !in_box[i]);
                }
                groups.retain(|g| !g.is_empty());
                // Paragraphs of one box stay together; separate boxes (a
                // chat's send box and a side panel's) stay apart.
                let only: Vec<Option<Place>> = places
                    .iter()
                    .zip(&in_box)
                    .map(|(p, &b)| if b { *p } else { None })
                    .collect();
                groups.extend(
                    passage::group(&only)
                        .into_iter()
                        .filter(|g| g.iter().all(|&i| in_box[i])),
                );
            }
            // Lines of each remembered message seen in this scan, to tell a
            // copy of a message on screen from another part of it.
            let mut seen_ids: std::collections::HashMap<u64, HashSet<String>> =
                Default::default();
            for mut group in groups {
                if !all_hidden {
                    group.retain(|&i| drawn[i]);
                    if group.is_empty() {
                        continue;
                    }
                }
                let parts: Vec<&slop_platform::TextSnapshot> =
                    group.iter().map(|&i| &snaps[i]).collect();
                let regions: Vec<&str> = parts
                    .iter()
                    .map(|s| &s.text.expose()[s.visible.clone()])
                    .collect();
                let view: Vec<(&str, bool)> = regions
                    .iter()
                    .flat_map(|r| {
                        // A chat header ("Dana Lee 9:00 AM") is a name
                        // and a time, not writing: the model doesn't read
                        // it (it would pad a short message past the length
                        // the model judges).
                        let skip = r.lines().next().is_some_and(passage::is_header) as usize;
                        r.split('\n')
                            .enumerate()
                            .skip(skip)
                            // A message read through accessibility can open
                            // with its time ("11:20 AM I have these...").
                            // Read through accessibility, each line is a
                            // line the author wrote (a paragraph, a list item),
                            // so each can start a piece the model judges on
                            // its own; a screenshot's lines may be wraps.
                            .map(move |(k, l)| {
                                let l = if k == skip { strip_clock(l) } else { l };
                                (l, k == skip || !by_shot || passage::is_bullet(l))
                            })
                    })
                    .collect();
                // Only screenshot reads come in slices; an element read
                // through accessibility is already whole and may be edited.
                let mut one = passage::Memory::default();
                let mut shared = places[group[0]].is_some() && !in_box[group[0]];
                let mut id = if shared {
                    self.passages.observe(&view)
                } else {
                    one.observe(&view)
                };
                // Another group on screen right now is the same remembered
                // message: this one is a copy (a line pasted into a box, a
                // quote), not that message scrolled. Judge it on its own.
                let lines: HashSet<String> = view
                    .iter()
                    .map(|(l, _)| l.trim())
                    .filter(|l| l.split_whitespace().count() >= 3)
                    .map(str::to_owned)
                    .collect();
                if shared {
                    let earlier = seen_ids.entry(id).or_default();
                    if earlier.iter().any(|l| lines.contains(l)) {
                        shared = false;
                        id = one.observe(&view);
                    } else {
                        // Another part of the same message (split by a gap).
                        earlier.extend(lines);
                    }
                }
                let mem: &passage::Memory = if shared { &self.passages } else { &one };
                let whole = mem.text(id);
                let chunks = mem.chunks(id);
                let n_words = whole.split_whitespace().count();
                // Sidebars, menus and lists of names are interface text, not writing.
                if n_words < slop_engine::SLIDE_MIN_WORDS as usize || !slop_model::is_prose(&whole)
                {
                    continue;
                }
                // Word-weighted mean log-odds over the message's chunks.
                let (mut sum, mut weight, mut missing) = (0.0f64, 0usize, false);
                // Chunks that read as AI-written on their own.
                let mut hot: Vec<(String, f32)> = Vec::new();
                // A chunk close to the line flips with each slightly
                // different read as the message scrolls: once a part of a
                // remembered message is flagged, it stays flagged until it
                // falls clearly below (and the other way round).
                let th_lo = sigmoid(logit(th) - HYSTERESIS);
                for c in chunks {
                    // Same words read again (OCR noise aside): same score.
                    let k = passage::fingerprint(&c);
                    let mg = match self.model_cache.get(&k) {
                        Some(&v) => v,
                        None => {
                            // Bound the work per scan; the rest get scored next time.
                            if fresh >= MODEL_NEW_PER_SCAN {
                                missing = true;
                                continue;
                            }
                            fresh += 1;
                            let Ok(v) = m.margin(&c) else { continue };
                            if self.model_cache.len() >= MODEL_CACHE {
                                self.model_cache.clear();
                            }
                            self.model_cache.insert(k, v);
                            v
                        }
                    };
                    let w = c.split_whitespace().count();
                    sum += mg as f64 * w as f64;
                    weight += w;
                    let pc = (1.0 / (1.0 + (-mg as f64).exp())) as f32;
                    let on = if shared {
                        // Keyed by the chunk's words, not its place: lines
                        // scrolled in above shift every chunk's index.
                        let was = self.hot_memo.get(&(id, k)).copied().unwrap_or(false);
                        let on = pc >= if was { th_lo } else { th };
                        if self.hot_memo.len() >= MODEL_CACHE {
                            self.hot_memo.clear();
                        }
                        self.hot_memo.insert((id, k), on);
                        on
                    } else {
                        pc >= th
                    };
                    if on {
                        hot.push((c, pc.max(th)));
                    }
                }
                let partial =
                    (weight > 0).then(|| (1.0 / (1.0 + (-sum / weight as f64).exp())) as f32);
                // Verdicts are remembered for remembered messages only: a
                // message judged on its own (`one`) numbers its ids from 0
                // too, and would overwrite a remembered message's verdict.
                let p = if !missing {
                    let Some(p) = partial else { continue };
                    if shared {
                        if self.passage_verdict.len() >= MODEL_CACHE {
                            self.passage_verdict.clear();
                        }
                        self.passage_verdict.insert(id, p);
                    }
                    p
                } else if let Some(&p) = self.passage_verdict.get(&id).filter(|_| shared) {
                    // Newly scrolled-in parts aren't scored yet: keep the
                    // verdict the message already had.
                    p
                } else if let Some(p) = partial.filter(|_| weight * 2 >= n_words) {
                    // First sight, most of it scored: judge on that for now.
                    p
                } else {
                    continue;
                };
                scored += 1;
                // Metadata only: which screen paragraphs became one message
                // and the level it got, logged when that changes.
                if shared {
                    let lvl = if p >= th { m.grade(p).min(2) as i8 } else { -1 };
                    let sig = (group.len(), n_words, lvl);
                    if self.passage_log.get(&id) != Some(&sig) {
                        if self.passage_log.len() >= MODEL_CACHE {
                            self.passage_log.clear();
                        }
                        self.passage_log.insert(id, sig);
                        let shown: usize =
                            regions.iter().map(|r| r.split_whitespace().count()).sum();
                        tlog!(
                            "passage {} id={id} parts={} words={n_words} shown={shown} level={}",
                            self.bundle_id,
                            group.len(),
                            ["none", "mild", "strong", "very-strong"][(lvl + 1) as usize]
                        );
                    }
                }
                let whole_on = if shared {
                    let was = self.whole_memo.get(&id).copied().unwrap_or(false);
                    let on = p >= if was { th_lo } else { th };
                    if self.whole_memo.len() >= MODEL_CACHE {
                        self.whole_memo.clear();
                    }
                    self.whole_memo.insert(id, on);
                    on
                } else {
                    p >= th
                };
                let p = if whole_on { p.max(th) } else { p.min(th - 1e-6) };
                if p < th {
                    // The message as a whole doesn't read as AI-written, but
                    // a paragraph or list item in it might: mark just that
                    // part instead of letting its neighbors average it away.
                    if !hot.is_empty() {
                        flagged += 1;
                        let top = hot.iter().map(|h| h.1).fold(0.0f32, f32::max);
                        levels[m.grade(top).min(2) as usize] += 1;
                    }
                    if let Some(&(_, top)) = hot.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                        let name = if self.message_model.is_some() { &self.model_names.1 } else { &self.model_names.0 };
                        let cm = CardModel::new(
                            m,
                            top,
                            "paragraph",
                            name,
                            &regions,
                            parts.iter().map(|s| s.target),
                            &slop_model::Explanation::default(),
                            Some(format!("This part reads like AI writing on its own; the {what} as a whole doesn't.")),
                        );
                        for snap in &parts {
                            verdicts.insert(snap.target, cm.clone());
                        }
                    }
                    for (c, pc) in &hot {
                        let sev = severity_of(m.grade(*pc));
                        let mut why = m.why(*pc, "paragraph");
                        why.push_str(&format!(
                            " This part reads like AI writing on its own; the {what} as a whole doesn't."
                        ));
                        let lines: HashSet<&str> = c.lines().map(str::trim).collect();
                        for snap in &parts {
                            let region = &snap.text.expose()[snap.visible.clone()];
                            let mut at = 0;
                            let mut span: Option<Range<usize>> = None;
                            for l in region.split_inclusive('\n') {
                                let r = at..at + l.trim_end().len();
                                at += l.len();
                                if lines.contains(l.trim()) && !l.trim().is_empty() {
                                    span = Some(span.map_or(r.clone(), |s| s.start..r.end));
                                }
                            }
                            if let Some(r) = span {
                                model_bars_in(&mut self.source, snap, r, &why, sev, &mut marks);
                            }
                        }
                    }
                    continue;
                }
                flagged += 1;
                let g = m.grade(p);
                levels[g.min(2) as usize] += 1;
                let sev = severity_of(g);
                let mut why = m.why(p, what);
                let shown: usize = regions.iter().map(|r| r.split_whitespace().count()).sum();
                let mut note = None;
                if n_words > shown + 5 {
                    why.push_str(&format!(
                        " Judged on the whole {what} ({n_words} words), including the part scrolled out of view."
                    ));
                    note = Some(format!(
                        "Judged on the whole {what} ({n_words} words), including the part scrolled out of view."
                    ));
                }
                // Part boundaries are part of the key: the same text split
                // into different screen paragraphs needs its own explanation.
                let k = text_hash(&regions.join("\u{1e}"));
                if !self.explain_cache.contains_key(&k) && explained < EXPLAIN_PER_SCAN {
                    explained += 1;
                    if let Ok(e) = m.explain(&regions, EXPLAIN_UNITS) {
                        if self.explain_cache.len() >= MODEL_CACHE {
                            self.explain_cache.clear();
                        }
                        self.explain_cache.insert(k, e);
                    }
                }
                if let Some(e) = self.explain_cache.get(&k) {
                    why.push(' ');
                    why.push_str(&e.describe(&regions, what));
                }
                {
                    let name = if self.message_model.is_some() { &self.model_names.1 } else { &self.model_names.0 };
                    let empty = slop_model::Explanation::default();
                    let cm = CardModel::new(
                        m,
                        p,
                        if what == "message" { "message" } else { "paragraph" },
                        name,
                        &regions,
                        parts.iter().map(|s| s.target),
                        self.explain_cache.get(&k).unwrap_or(&empty),
                        note,
                    );
                    for snap in &parts {
                        verdicts.insert(snap.target, cm.clone());
                    }
                }
                for snap in &parts {
                    model_bars(&mut self.source, snap, &why, sev, &mut marks);
                }
            }
            if fresh > 0 {
                tlog!(
                    "text model {} new={fresh} flagged={flagged} of {scored} levels={}/{}/{}",
                    self.bundle_id,
                    levels[0],
                    levels[1],
                    levels[2]
                );
            }
        }
        // Per text element, for the hover card: flagged phrases (range in
        // its visible text, quote, severity) and style signals.
        let mut bits: std::collections::HashMap<usize, CardBits> = Default::default();
        // Slide text: the boxes on a deck's slide, the same ones the slide
        // model judged above. Slides-only rules (a pipe between title
        // parts) run on these alone, never on web pages or messages.
        let on_slide_targets: std::collections::HashSet<usize> = if in_deck {
            slide.iter().map(|s| s.target).collect()
        } else {
            Default::default()
        };
        'snaps: for snap in &snaps {
            let text = snap.text.expose();
            let region = &text[snap.visible.clone()];
            let opts = Options {
                slide: on_slide_targets.contains(&snap.target),
                ..self.opts
            };
            let found = self.rules.engine.analyze_in(region, opts, deck_flag);
            self.last_counts.1 += found.spans.len() + found.paragraphs.len();
            if found.spans.is_empty() && found.paragraphs.is_empty() {
                continue;
            }
            {
                let b = bits.entry(snap.target).or_default();
                for sp in &found.spans {
                    b.phrases.push((sp.range.clone(), crate::why::phrase_label(&sp.name, &region[sp.range.clone()]), sp.severity));
                }
                for p in &found.paragraphs {
                    for sig in &p.signals {
                        b.styles.push((sig.why.clone(), sig.points));
                    }
                }
            }
            let base16 = text[..snap.visible.start].encode_utf16().count();
            let idx = Utf16Index::new(region);
            // Style signals get no mark of their own: they are reasons on the
            // card of a paragraph the model or a phrase rule flags.
            for s in found.spans {
                let u = idx.to_utf16(s.range.clone());
                let utf16 = base16 + u.start..base16 + u.end;
                let rects = self
                    .source
                    .rects_for(snap.target, utf16, &region[s.range.clone()]);
                let visible = self.visible_parts(snap.target, rects, &covers, &mut hit_budget);
                for (rect, clip) in visible {
                    marks.push(Mark {
                        kind: MarkKind::Underline,
                        rect,
                        clip,
                        severity: s.severity,
                        rule_id: s.rule_id.clone(),
                        name: s.name.clone(),
                        why: s.why.clone(),
                        target: snap.target,
                        card: None,
                    });
                }
                if marks.len() >= MAX_MARKS {
                    break 'snaps;
                }
            }
        }
        self.attach_cards(&mut marks, &verdicts, bits);
        Some(marks)
        // `snaps` (and their Redacted text) are dropped and wiped here.
    }
}

/// See `MacTextSource::in_editable`.
#[cfg(target_os = "macos")]
fn in_editable(source: &Source, target: usize) -> bool {
    source.in_editable(target)
}
#[cfg(not(target_os = "macos"))]
fn in_editable(_source: &Source, _target: usize) -> bool {
    false
}

/// The model's verdict on a message or slide, for the hover card. Holds
/// the judged text only for the length of one scan.
struct CardModel {
    verdict: crate::why::ModelVerdict,
    sentences: Vec<(String, f32)>,
    /// The judged parts joined with newlines (as the model read them), and
    /// where each text element's part starts in it.
    joined: String,
    offsets: Vec<(usize, usize)>,
    note: Option<String>,
}

impl CardModel {
    #[allow(clippy::too_many_arguments)]
    fn new(
        m: &slop_model::SlideModel,
        p: f32,
        what: &'static str,
        name: &str,
        parts: &[&str],
        targets: impl Iterator<Item = usize>,
        e: &slop_model::Explanation,
        note: Option<String>,
    ) -> std::rc::Rc<Self> {
        let mut offsets = Vec::new();
        let mut at = 0;
        for (t, part) in targets.zip(parts) {
            offsets.push((t, at));
            at += part.len() + 1;
        }
        let sentences = e
            .units
            .iter()
            .filter_map(|u| {
                let line = parts.get(u.part)?.get(u.range.clone())?;
                Some((crate::why::quote(line), u.drop))
            })
            .collect();
        std::rc::Rc::new(Self {
            verdict: crate::why::ModelVerdict {
                grade: m.grade(p),
                q: m.human_percentile(p),
                what,
                name: name.to_string(),
            },
            sentences,
            joined: parts.join("\n"),
            offsets,
            note,
        })
    }
}

/// Rule findings in one text element, for the hover card.
#[derive(Default)]
struct CardBits {
    phrases: Vec<(Range<usize>, String, Severity)>,
    styles: Vec<(String, f32)>,
}

impl State {
    /// Give every mark the card for its text element: the model's verdict
    /// on its message, if any, plus the element's phrases and style.
    fn attach_cards(
        &mut self,
        marks: &mut [Mark],
        verdicts: &std::collections::HashMap<usize, std::rc::Rc<CardModel>>,
        mut bits: std::collections::HashMap<usize, CardBits>,
    ) {
        let mut cards: std::collections::HashMap<usize, Option<std::sync::Arc<slop_platform::WhyCard>>> =
            Default::default();
        let model = if self.message_off {
            self.model.as_ref()
        } else {
            self.message_model.as_ref().or(self.model.as_ref())
        };
        for mk in marks.iter_mut() {
            let t = mk.target;
            let card = cards.entry(t).or_insert_with(|| {
                let b = bits.remove(&t).unwrap_or_default();
                let cm = verdicts.get(&t);
                // Phrase shares: each phrase left out of the judged text.
                let drops: Vec<Option<f32>> = match (cm, model) {
                    (Some(cm), Some(m)) => {
                        let base = cm.offsets.iter().find(|o| o.0 == t).map_or(0, |o| o.1);
                        let ranges: Vec<Range<usize>> = b
                            .phrases
                            .iter()
                            .map(|p| base + p.0.start..base + p.0.end)
                            .collect();
                        self.drops.drops(m, &cm.joined, &ranges)
                    }
                    _ => vec![None; b.phrases.len()],
                };
                crate::why::build(crate::why::Inputs {
                    model: cm.map(|c| crate::why::ModelVerdict {
                        grade: c.verdict.grade,
                        q: c.verdict.q,
                        what: c.verdict.what,
                        name: c.verdict.name.clone(),
                    }),
                    sentences: cm.map(|c| c.sentences.clone()).unwrap_or_default(),
                    phrases: b
                        .phrases
                        .into_iter()
                        .zip(drops)
                        .map(|((_, q, s), d)| (q, s, d))
                        .collect(),
                    styles: b.styles,
                    sensitivity: self.opts.sensitivity,
                    note: cm.and_then(|c| c.note.clone()),
                    // Only on text the model flagged (a card with a verdict).
                    family: cm.and_then(|c| self.family.line(self.family_on, &c.joined)),
                })
            });
            mk.card = card.clone();
        }
    }
}

/// A line without a leading clock time ("11:20 AM ", "9:05 ").
fn strip_clock(l: &str) -> &str {
    let t = l.trim_start();
    let Some((first, rest)) = t.split_once(' ') else { return l };
    let (h, m) = first.split_once(':').unwrap_or(("", ""));
    let is_time = !h.is_empty()
        && h.len() <= 2
        && m.len() == 2
        && h.bytes().all(|b| b.is_ascii_digit())
        && m.bytes().all(|b| b.is_ascii_digit());
    if !is_time {
        return l;
    }
    let rest = rest.trim_start();
    for ampm in ["AM ", "PM ", "am ", "pm "] {
        if let Some(r) = rest.strip_prefix(ampm) {
            return r;
        }
    }
    rest
}

/// Log-odds a flagged part of a remembered message must fall below the
/// threshold before it's unflagged (and the other way round).
const HYSTERESIS: f32 = 0.7;

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

fn logit(p: f32) -> f32 {
    let p = p.clamp(1e-6, 1.0 - 1e-6);
    (p / (1.0 - p)).ln()
}

/// Looks for a web app's accessibility tree (six quick ones, then half-second ones; ~8 s).
const TREE_WAITS: u32 = 20;

/// Words a text needs to count as a paragraph in the menu's count.
const PARAGRAPH_WORDS: usize = 6;

/// A key pressed this recently, with the box's text changed, is typing.
const TYPED_SECS: f64 = 5.0;

struct DraftFocus {
    element: crate::platform::DraftElement,
    /// Hash of the box's text when it took focus (memory only).
    first: u64,
    typed: bool,
}

/// New paragraphs the model scores per scan outside deck apps (about 10 ms each).
const MODEL_NEW_PER_SCAN: usize = 12;
/// Paragraph scores remembered before the cache starts over.
const MODEL_CACHE: usize = 4000;

fn text_hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Lines (or sentences) left out in turn to explain a flag, at most.
const EXPLAIN_UNITS: usize = 24;
/// Flagged paragraphs explained per scan outside deck apps.
const EXPLAIN_PER_SCAN: usize = 2;

/// Plain words for the slide-shape signals present, for the tooltip.
fn style_reasons(text: &str) -> String {
    let words: Vec<&str> = slop_engine::shape_features(text)
        .into_iter()
        .filter_map(|id| match id {
            "SH-01" => Some("exactly three body lines"),
            "SH-02" => Some("body lines of near-equal length"),
            "SH-03" => Some("mostly \"Label: value\" lines"),
            "SH-04" => Some("a two-part title"),
            "SH-05" => Some("every line ends with a period"),
            _ => None,
        })
        .collect();
    if words.is_empty() {
        String::new()
    } else {
        format!(" Shape: {}.", words.join(", "))
    }
}

/// Model flag strength: possibly Low (a dotted line), likely Medium (solid).
fn severity_of(grade: u8) -> Severity {
    crate::why::severity_of(grade)
}

fn grade_title(s: Severity) -> &'static str {
    slop_model::grade_title(match s {
        Severity::Low => 0,
        _ => 1,
    })
}

/// The model's line under every text line of one text element.
fn model_bars(
    source: &mut Source,
    snap: &slop_platform::TextSnapshot,
    why: &str,
    severity: Severity,
    marks: &mut Vec<Mark>,
) {
    let n = snap.visible.len();
    model_bars_in(source, snap, 0..n, why, severity, marks);
}

/// The model's line (purple: solid when likely, dotted when possibly) under
/// each text line of part of one text element (a byte range of its visible
/// text). The lines that drive the flag are listed on its card.
fn model_bars_in(
    source: &mut Source,
    snap: &slop_platform::TextSnapshot,
    range: Range<usize>,
    why: &str,
    severity: Severity,
    marks: &mut Vec<Mark>,
) {
    let text = snap.text.expose();
    let full = &text[snap.visible.clone()];
    let Some(region) = full.get(range.clone()) else {
        return;
    };
    if region.split_whitespace().count() < 3 {
        return;
    }
    let base16 = text[..snap.visible.start + range.start]
        .encode_utf16()
        .count();
    let n16 = region.encode_utf16().count();
    for (rect, clip) in source.rects_for(snap.target, base16..base16 + n16, region) {
        if rect.is_empty() {
            continue;
        }
        marks.push(Mark {
            kind: MarkKind::Model,
            rect,
            clip,
            severity,
            rule_id: "MODEL".into(),
            name: grade_title(severity).to_string(),
            why: why.to_string(),
            target: snap.target,
            card: None,
        });
    }
}
