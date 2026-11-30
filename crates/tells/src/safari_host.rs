//! The Mac Safari extension's native side. Safari runs the extension's
//! handler (`TellsSafari.appex`, in `Contents/PlugIns`) in a sandbox, where
//! it can't read the rules, models or settings; it passes each message on
//! to this socket in the app group's container, and the app answers it the
//! way `tells-host` answers Chrome: the same requests, replies, rules,
//! model and settings (`host_files`).
//!
//! Each message is a 32-bit native-endian length and that many bytes of
//! JSON, both ways, as with Chrome's native messaging. Page text is checked
//! in memory and dropped; nothing is logged or written. The model is loaded
//! on the first page and let go after a few idle minutes.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::host_core::{Host, Request};
use crate::host_files;

/// The app group the app and the extension share (team-prefixed, as macOS
/// wants for apps outside the App Store).
pub const GROUP: &str = "8AW7TM7B82.com.rscott.tells";

/// Safari's app ids: "Pause in Safari" in the Tells menu pauses the
/// extension too.
const SAFARI_IDS: [&str; 2] = ["com.apple.Safari", "com.apple.SafariTechnologyPreview"];

/// The model is let go after this long without a page.
const IDLE: Duration = Duration::from_secs(300);

static HOST: Mutex<Option<(Host, Instant)>> = Mutex::new(None);

/// `~/Library/Group Containers/<GROUP>/tells.sock`. The folder is asked
/// for through NSFileManager: macOS guards group containers, and only that
/// call (from an app entitled to the group) creates and opens it for us.
pub fn socket_path() -> Option<PathBuf> {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;
    let dir: Option<PathBuf> = unsafe {
        let cls = AnyClass::get(c"NSFileManager")?;
        let fm: *mut AnyObject = objc2::msg_send![cls, defaultManager];
        let group = NSString::from_str(GROUP);
        let url: Option<Retained<AnyObject>> =
            objc2::msg_send![fm, containerURLForSecurityApplicationGroupIdentifier: &*group];
        let url = url?;
        let path: Option<Retained<NSString>> = objc2::msg_send![&*url, path];
        path.map(|p| PathBuf::from(p.to_string()))
    };
    match dir {
        Some(d) => Some(d.join("tells.sock")),
        None => {
            crate::tlog!("safari: no app group container (is the app entitled to {GROUP}?)");
            None
        }
    }
}

/// Listen for the extension (once, at launch).
pub fn start() {
    let Some(path) = socket_path() else { return };
    std::thread::Builder::new()
        .name("safari-host".into())
        .spawn(move || {
            if let Some(d) = path.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            // A socket left by a previous run (only one Tells runs).
            let _ = std::fs::remove_file(&path);
            let listener = match UnixListener::bind(&path) {
                Ok(l) => l,
                Err(e) => {
                    crate::tlog!("safari: can't listen: {e}");
                    return;
                }
            };
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            std::thread::spawn(release_when_idle);
            for conn in listener.incoming().flatten() {
                std::thread::spawn(move || serve(conn));
            }
        })
        .ok();
}

fn release_when_idle() {
    loop {
        std::thread::sleep(Duration::from_secs(60));
        let mut g = HOST.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_some_and(|(_, used)| used.elapsed() > IDLE) {
            *g = None;
            drop(g);
            crate::platform::release_free_memory();
            crate::tlog!("safari: idle, model released");
        }
    }
}

fn read_msg(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).ok()?;
    let n = u32::from_ne_bytes(len) as usize;
    if n > 8 << 20 {
        return None;
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_msg(w: &mut impl Write, v: &Value) -> bool {
    let b = v.to_string().into_bytes();
    w.write_all(&(b.len() as u32).to_ne_bytes())
        .and_then(|_| w.write_all(&b))
        .and_then(|_| w.flush())
        .is_ok()
}

fn serve(mut conn: UnixStream) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(30)));
    while let Some(buf) = read_msg(&mut conn) {
        let reply = match serde_json::from_slice::<Value>(&buf) {
            Ok(msg) => answer(msg),
            Err(_) => json!({"error": "bad message"}),
        };
        if !write_msg(&mut conn, &reply) {
            break;
        }
    }
}

/// One message from the extension.
pub fn answer(msg: Value) -> Value {
    host_files::heartbeat(crate::rules_file::SAFARI_ALIVE);
    if let Some(r) = host_files::settings_reply(&msg) {
        return r;
    }
    let Ok(req) = serde_json::from_value::<Request>(msg) else {
        return json!({"error": "bad request"});
    };
    let settings = host_files::settings(&SAFARI_IDS);
    // A ping (no texts) needs no model.
    if req.texts.is_empty() && req.draft.is_none() {
        return json!({"id": req.id, "paused": settings.paused, "results": [], "paragraphs": [],
                      "cards": [], "look": settings.look()});
    }
    let mut g = HOST.lock().unwrap_or_else(|e| e.into_inner());
    let (host, used) = g.get_or_insert_with(|| {
        crate::tlog!("safari: loading the model");
        (host_files::new_host(), Instant::now())
    });
    *used = Instant::now();
    host_files::refresh(host);
    host.handle(req, settings)
}
