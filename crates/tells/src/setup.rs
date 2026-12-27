//! Install-time work done by the app itself on each launch, so Tells can be
//! installed by dragging it to Applications:
//!
//! - model versions bundled in `Contents/Resources/Models/<name>` are
//!   copied to `~/Library/Application Support/Tells/models/<name>` when that
//!   folder doesn't exist yet (an installed version is never changed or
//!   removed), plus the bundled default `models.json` when there is none,
//!   or when the choice is still the previous release's default;
//! - the bundled Chrome extension (`Contents/Resources/ChromeExtension`)
//!   is copied to `Application Support/Tells/chrome-extension` when missing
//!   or different, for Chrome's "Load unpacked";
//! - Chrome's native-messaging manifest is pointed at this app's
//!   `tells-host` (only rewritten when it differs).
//!
//! Nothing is done when the app runs from a disk image or a translocated
//! (quarantined, not yet moved) copy: that path goes away.
//!
//! `TELLS_INSTALL_HOME` replaces the home folder (tests), `TELLS_NO_SETUP=1`
//! skips all of this.
//!
//! On Windows the "app" is the folder holding `tells.exe`: models come from
//! its `Models` folder and the extension from `ChromeExtension`, both go to
//! `%LOCALAPPDATA%\Tells`, and the host manifest is written there and
//! registered for Chrome (and Edge) under
//! `HKCU\Software\...\NativeMessagingHosts\com.rscott.tells`.

use std::path::{Path, PathBuf};

/// Chrome extension ids allowed to talk to tells-host: the unpacked one,
/// fixed by the "key" in extensions/chrome/manifest.json, and the Chrome
/// Web Store one (the store assigns its own id and drops the key, see
/// scripts/package-chrome-extension.mjs). Keep scripts/bundle-macos.sh's
/// EXT_IDS the same.
pub const EXT_IDS: &[&str] = &[
    "mhpjpgeahlbanbkcjjcnicjajmldbeid", // unpacked (development)
    "iidcoblamjmeodjaopjcfjgklbaoinoe", // Chrome Web Store
];
const HOST_NAME: &str = "com.rscott.tells";

#[derive(Debug, Default)]
pub struct Report {
    /// Model versions copied in this run.
    pub models_copied: Vec<String>,
    /// Bundled versions left alone because that folder already exists.
    pub models_kept: Vec<String>,
    pub selection_created: bool,
    /// The model choice moved to this release's default, because it was
    /// still the previous release's.
    pub selection_upgraded: bool,
    pub extension_updated: bool,
    /// Path written to the Chrome manifest, when it was (re)written.
    pub host_registered: Option<PathBuf>,
    /// Problems that didn't stop the rest.
    pub errors: Vec<String>,
}

impl Report {
    /// Whether the installed models or the model choice changed.
    pub fn models_changed(&self) -> bool {
        !self.models_copied.is_empty() || self.selection_created || self.selection_upgraded
    }
}

#[derive(Debug)]
pub enum Setup {
    Done(Report),
    Skipped,
    /// Running from a disk image or a translocated copy; holds the app path.
    NotInstalled(PathBuf),
}

/// The home folder setup writes into (on Windows, `%LOCALAPPDATA%`).
pub fn home() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "LOCALAPPDATA";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os("TELLS_INSTALL_HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os(var))
        .map(PathBuf::from)
}

#[cfg(not(windows))]
pub fn support_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Tells")
}

#[cfg(windows)]
pub fn support_dir(home: &Path) -> PathBuf {
    home.join("Tells")
}

pub fn extension_dir(home: &Path) -> PathBuf {
    support_dir(home).join("chrome-extension")
}

/// `Tells.app` holding the running executable, if it runs from a bundle.
#[cfg(not(windows))]
pub fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    bundle_of(&exe)
}

/// The folder holding `tells.exe`.
#[cfg(windows)]
pub fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(Path::to_path_buf)
}

/// Bundled models and extension.
#[cfg(not(windows))]
fn resources(app: &Path) -> PathBuf {
    app.join("Contents/Resources")
}

#[cfg(windows)]
fn resources(app: &Path) -> PathBuf {
    app.to_path_buf()
}

/// The native host next to the app's executable.
#[cfg(not(windows))]
fn host_exe(app: &Path) -> PathBuf {
    app.join("Contents/MacOS/tells-host")
}

#[cfg(windows)]
fn host_exe(app: &Path) -> PathBuf {
    app.join("tells-host.exe")
}

#[cfg_attr(windows, allow(dead_code))]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app")
        .then(|| app.to_path_buf())
}

/// On a disk image, or translocated by Gatekeeper (run in place from
/// Downloads or a dmg without being moved).
pub fn is_transient(app: &Path) -> bool {
    let s = app.to_string_lossy();
    s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")
}

/// Run the setup for the running app.
pub fn run() -> Setup {
    if std::env::var_os("TELLS_NO_SETUP").is_some_and(|v| !v.is_empty() && v != "0") {
        return Setup::Skipped;
    }
    let (Some(app), Some(home)) = (app_bundle(), home()) else {
        // `cargo run` binary, or no home: nothing to install.
        return Setup::Skipped;
    };
    run_for(&app, &home)
}

pub fn run_for(app: &Path, home: &Path) -> Setup {
    if is_transient(app) {
        return Setup::NotInstalled(app.to_path_buf());
    }
    let res = resources(app);
    let support = support_dir(home);
    let mut r = Report::default();

    let bundled = res.join("Models");
    if bundled.is_dir() {
        if let Err(e) = install_models(&bundled, &support, &mut r) {
            r.errors.push(format!("models: {e}"));
        }
    }
    let ext = res.join("ChromeExtension");
    if ext.is_dir() {
        match sync_dir(&ext, &extension_dir(home)) {
            Ok(changed) => r.extension_updated = changed,
            Err(e) => r.errors.push(format!("chrome extension: {e}")),
        }
    }
    match register_host(app, home) {
        Ok(p) => r.host_registered = p,
        Err(e) => r.errors.push(format!("chrome host: {e}")),
    }
    Setup::Done(r)
}

fn install_models(bundled: &Path, support: &Path, r: &mut Report) -> std::io::Result<()> {
    let models = support.join("models");
    std::fs::create_dir_all(&models)?;
    let mut names: Vec<String> = std::fs::read_dir(bundled)?
        .flatten()
        .filter(|e| e.path().join("model.safetensors").is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    for n in names {
        let dest = models.join(&n);
        if dest.exists() {
            r.models_kept.push(n);
            continue;
        }
        // Copied under a hidden name (the model list skips those), then
        // renamed, so a half-copied version is never seen.
        let tmp = models.join(format!(".{n}.partial"));
        let _ = std::fs::remove_dir_all(&tmp);
        match copy_tree(&bundled.join(&n), &tmp).and_then(|()| std::fs::rename(&tmp, &dest)) {
            Ok(()) => r.models_copied.push(n),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                r.errors.push(format!("model {n}: {e}"));
            }
        }
    }
    let sel = support.join("models.json");
    let default_sel = bundled.join("models.json");
    if !sel.exists() && default_sel.is_file() {
        std::fs::copy(&default_sel, &sel)?;
        r.selection_created = true;
    } else if default_sel.is_file() {
        r.selection_upgraded = upgrade_selection(&sel, &default_sel, support)?;
    }
    if default_sel.is_file() {
        // What this release picked, so the next one can tell a default from
        // a choice the user made.
        let last = support.join(LAST_DEFAULT);
        let now = std::fs::read(&default_sel)?;
        if std::fs::read(&last).ok().as_deref() != Some(&now[..]) {
            std::fs::write(&last, now)?;
        }
    }
    Ok(())
}

/// The default `models.json` the last release with bundled models set.
const LAST_DEFAULT: &str = "default-models.json";
/// The default in releases up to 0.1.2, which didn't record it.
const FIRST_DEFAULT: &str = "student12-mined2";

/// Move a choice that is still the previous default to the new one. Any
/// other choice (another version, or a model turned off) is left alone.
fn upgrade_selection(sel: &Path, default_sel: &Path, support: &Path) -> std::io::Result<bool> {
    let read = |p: &Path| -> Option<serde_json::Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() };
    let (Some(cur), Some(new)) = (read(sel), read(default_sel)) else {
        return Ok(false);
    };
    let old = read(&support.join(LAST_DEFAULT))
        .unwrap_or_else(|| serde_json::json!({"slide": FIRST_DEFAULT, "message": FIRST_DEFAULT}));
    // "@slide" (the slide model everywhere) is the same choice as naming it.
    let picks = |v: &serde_json::Value| {
        let slide = v["slide"].clone();
        let message = if v["message"] == "@slide" { slide.clone() } else { v["message"].clone() };
        (slide, message)
    };
    if picks(&cur) != picks(&old) || picks(&new) == picks(&old) {
        return Ok(false);
    }
    // The new default's versions must be in place before they're chosen.
    let (a, b) = picks(&new);
    let installed = |v: &serde_json::Value| {
        v.as_str().is_none_or(|n| support.join("models").join(n).join("model.safetensors").is_file())
    };
    if !installed(&a) || !installed(&b) {
        return Ok(false);
    }
    let tmp = sel.with_extension("json.partial");
    std::fs::copy(default_sel, &tmp)?;
    std::fs::rename(&tmp, sel)?;
    Ok(true)
}

/// Copy a folder tree, keeping file modification times (the model list
/// orders versions by them). On APFS `fs::copy` clones, so this is cheap.
fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        if name == ".DS_Store" {
            continue;
        }
        let (from, to) = (e.path(), dst.join(&name));
        let ft = e.file_type()?;
        if ft.is_dir() {
            copy_tree(&from, &to)?;
        } else if ft.is_file() {
            std::fs::copy(&from, &to)?;
            if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                let _ = std::fs::File::options()
                    .write(true)
                    .open(&to)
                    .and_then(|f| f.set_modified(m));
            }
        }
    }
    Ok(())
}

/// Relative path → contents of every file under `dir` (small trees only).
fn tree_contents(dir: &Path) -> std::io::Result<Vec<(PathBuf, Vec<u8>)>> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            if e.file_name() == ".DS_Store" {
                continue;
            }
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() {
                walk(base, &p, out)?;
            } else if ft.is_file() {
                let rel = p.strip_prefix(base).unwrap_or(&p).to_path_buf();
                out.push((rel, std::fs::read(&p)?));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// Make `dst` an exact copy of `src` (replacing it whole) unless it
/// already is. Returns whether it changed.
fn sync_dir(src: &Path, dst: &Path) -> std::io::Result<bool> {
    let want = tree_contents(src)?;
    if dst.is_dir() && tree_contents(dst).ok().as_ref() == Some(&want) {
        return Ok(false);
    }
    let parent = dst.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("dir");
    let tmp = parent.join(format!(".{name}.new"));
    let old = parent.join(format!(".{name}.old"));
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&old);
    copy_tree(src, &tmp)?;
    if dst.exists() {
        std::fs::rename(dst, &old)?;
    }
    std::fs::rename(&tmp, dst)?;
    let _ = std::fs::remove_dir_all(&old);
    Ok(true)
}

/// Chrome's manifest for the native host, pointing at `app`'s tells-host.
fn host_manifest(app: &Path) -> String {
    let path = host_exe(app);
    let v = serde_json::json!({
        "name": HOST_NAME,
        "description": "Tells: checks page text against the Tells rules",
        "path": path.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": EXT_IDS.iter().map(|id| format!("chrome-extension://{id}/")).collect::<Vec<_>>(),
    });
    format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())
}

/// Write the manifest when Chrome is installed for this user and the file
/// differs. Returns the host path when it was written.
#[cfg(not(windows))]
fn register_host(app: &Path, home: &Path) -> std::io::Result<Option<PathBuf>> {
    let host = host_exe(app);
    let chrome = home.join("Library/Application Support/Google/Chrome");
    if !host.is_file() || !chrome.is_dir() {
        return Ok(None);
    }
    let dir = chrome.join("NativeMessagingHosts");
    let file = dir.join(format!("{HOST_NAME}.json"));
    let text = host_manifest(app);
    if std::fs::read_to_string(&file).ok().as_deref() == Some(text.as_str()) {
        return Ok(None);
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{HOST_NAME}.json.tmp"));
    std::fs::write(&tmp, &text)?;
    std::fs::rename(&tmp, &file)?;
    Ok(Some(host))
}

/// Browsers whose native-messaging hosts are registered per user under
/// `HKCU\<key>\com.rscott.tells`. Edge loads the same unpacked extension
/// (with the same id), so it gets the host too.
#[cfg(windows)]
const HOST_KEYS: &[&str] = &[
    "Software\\Google\\Chrome\\NativeMessagingHosts",
    "Software\\Microsoft\\Edge\\NativeMessagingHosts",
];

/// Write the manifest to the support folder and point the browsers'
/// registry keys at it, each only when it differs. Returns the host path
/// when anything was written.
#[cfg(windows)]
fn register_host(app: &Path, home: &Path) -> std::io::Result<Option<PathBuf>> {
    let host = host_exe(app);
    if !host.is_file() {
        return Ok(None);
    }
    let dir = support_dir(home);
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{HOST_NAME}.json"));
    let text = host_manifest(app);
    let mut changed = false;
    if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
        let tmp = dir.join(format!(".{HOST_NAME}.json.tmp"));
        std::fs::write(&tmp, &text)?;
        std::fs::rename(&tmp, &file)?;
        changed = true;
    }
    let want = file.to_string_lossy().to_string();
    for key in HOST_KEYS {
        let sub = format!("{key}\\{HOST_NAME}");
        if winreg::get_default(&sub).as_deref() != Some(want.as_str()) {
            winreg::set_default(&sub, &want)?;
            changed = true;
        }
    }
    Ok(changed.then_some(host))
}

/// The default value of a key under HKEY_CURRENT_USER.
#[cfg(windows)]
mod winreg {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    pub fn get_default(sub: &str) -> Option<String> {
        let sub = HSTRING::from(sub);
        let mut buf = vec![0u16; 2048];
        let mut n = (buf.len() * 2) as u32;
        let r = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &sub,
                PCWSTR::null(),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut n),
            )
        };
        if r != ERROR_SUCCESS {
            return None;
        }
        let len = (n as usize / 2).saturating_sub(1);
        Some(String::from_utf16_lossy(&buf[..len.min(buf.len())]))
    }

    pub fn set_default(sub: &str, value: &str) -> std::io::Result<()> {
        let sub = HSTRING::from(sub);
        let data: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let r = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &sub,
                PCWSTR::null(),
                REG_SZ.0,
                Some(data.as_ptr() as *const _),
                (data.len() * 2) as u32,
            )
        };
        if r == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(r.0 as i32))
        }
    }
}

/// `tells --setup-only`: run the setup, print what it did, exit.
pub fn cli() -> i32 {
    let Some(home) = home() else {
        eprintln!("tells: no home folder");
        return 1;
    };
    let Some(app) = app_bundle() else {
        eprintln!("tells: not running from Tells.app; nothing to set up");
        return 1;
    };
    match run_for(&app, &home) {
        Setup::Skipped => {
            println!("setup skipped");
            0
        }
        Setup::NotInstalled(p) => {
            println!(
                "Tells is running from {} (a disk image or a temporary copy). \
                 Move Tells to your Applications folder, then open it from there.",
                p.display()
            );
            2
        }
        Setup::Done(r) => {
            println!("home: {}", home.display());
            println!("models copied: {}", r.models_copied.join(", "));
            println!("models kept: {}", r.models_kept.join(", "));
            println!("models.json created: {}", r.selection_created);
            println!("chrome extension updated: {}", r.extension_updated);
            match &r.host_registered {
                Some(p) => println!("chrome host registered: {}", p.display()),
                None => println!("chrome host: unchanged or Chrome not installed"),
            }
            for e in &r.errors {
                println!("error: {e}");
            }
            i32::from(!r.errors.is_empty())
        }
    }
}

#[cfg(all(test, windows))]
mod win_tests {
    use super::*;

    #[test]
    fn manifest_points_at_the_exe_next_to_tells() {
        let app = Path::new(r"C:\Program Files\Tells");
        let m: serde_json::Value = serde_json::from_str(&host_manifest(app)).unwrap();
        assert_eq!(m["path"], r"C:\Program Files\Tells\tells-host.exe");
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(support_dir(Path::new(r"C:\x")), Path::new(r"C:\x\Tells"));
    }

    #[test]
    fn models_install_once() {
        let root = std::env::temp_dir().join(format!("tells-winsetup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bundled = root.join("Models");
        std::fs::create_dir_all(bundled.join("a1")).unwrap();
        std::fs::write(bundled.join("a1/model.safetensors"), "a1").unwrap();
        std::fs::write(bundled.join("models.json"), "{}").unwrap();
        let support = root.join("support");
        let mut r = Report::default();
        install_models(&bundled, &support, &mut r).unwrap();
        assert_eq!(r.models_copied, ["a1"]);
        assert!(r.selection_created);
        let mut r = Report::default();
        install_models(&bundled, &support, &mut r).unwrap();
        assert!(r.models_copied.is_empty() && r.models_kept == ["a1"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn host_allows_every_extension_id_and_the_mac_script_agrees() {
        let v: serde_json::Value = serde_json::from_str(&host_manifest(Path::new("/x/Tells.app"))).unwrap();
        let origins: Vec<&str> = v["allowed_origins"].as_array().unwrap().iter().map(|o| o.as_str().unwrap()).collect();
        let want: Vec<String> = EXT_IDS.iter().map(|id| format!("chrome-extension://{id}/")).collect();
        assert_eq!(origins, want);
        let script = include_str!("../../../scripts/bundle-macos.sh");
        let line = script.lines().find(|l| l.starts_with("EXT_IDS=")).expect("EXT_IDS in bundle-macos.sh");
        assert_eq!(line, format!("EXT_IDS=\"{}\"", EXT_IDS.join(" ")), "bundle-macos.sh EXT_IDS differs from setup.rs");
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tells-setup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fake_app(root: &Path) -> PathBuf {
        let app = root.join("Apps/Tells.app");
        let res = app.join("Contents/Resources");
        for m in ["a1", "b2"] {
            let d = res.join("Models").join(m);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("model.safetensors"), m).unwrap();
            std::fs::write(d.join("tells.json"), "{}").unwrap();
        }
        std::fs::write(res.join("Models/models.json"), "{\"slide\":\"a1\"}\n").unwrap();
        std::fs::create_dir_all(res.join("ChromeExtension")).unwrap();
        std::fs::write(res.join("ChromeExtension/manifest.json"), "v1").unwrap();
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/tells-host"), "").unwrap();
        app
    }

    #[test]
    fn an_update_moves_only_an_untouched_default() {
        let root = tmp("upgrade");
        let bundled = root.join("Models");
        let add = |n: &str| {
            std::fs::create_dir_all(bundled.join(n)).unwrap();
            std::fs::write(bundled.join(n).join("model.safetensors"), n).unwrap();
        };
        let pick = |n: &str| format!("{{\"slide\":\"{n}\",\"message\":\"{n}\"}}\n");
        let ship = |n: &str| {
            add(n);
            std::fs::write(bundled.join("models.json"), pick(n)).unwrap();
        };
        let run = |sup: &Path| {
            let mut r = Report::default();
            install_models(&bundled, sup, &mut r).unwrap();
            (r.selection_upgraded, std::fs::read_to_string(sup.join("models.json")).unwrap())
        };
        let had = |name: &str, sel: String| {
            let sup = root.join(name);
            std::fs::create_dir_all(&sup).unwrap();
            std::fs::write(sup.join("models.json"), sel).unwrap();
            sup
        };

        ship("new1");
        // 0.1.2's default, never touched: moves, once.
        let a = had("a", pick(FIRST_DEFAULT));
        assert_eq!(run(&a), (true, pick("new1")));
        assert_eq!(run(&a), (false, pick("new1")));
        // Going back to the old version afterwards sticks.
        std::fs::write(a.join("models.json"), pick(FIRST_DEFAULT)).unwrap();
        assert_eq!(run(&a), (false, pick(FIRST_DEFAULT)));
        // Another version, a mix, or a model turned off is the user's choice.
        for (n, s) in [
            ("b", pick("mine")),
            ("c", format!("{{\"slide\":\"{FIRST_DEFAULT}\",\"message\":null}}\n")),
            ("d", format!("{{\"slide\":\"mine\",\"message\":\"{FIRST_DEFAULT}\"}}\n")),
        ] {
            assert_eq!(run(&had(n, s.clone())), (false, s));
        }
        let e = had("e", format!("{{\"slide\":\"{FIRST_DEFAULT}\",\"message\":\"@slide\"}}"));
        assert_eq!(run(&e), (true, pick("new1")));

        // The next release moves an untouched "new1", not the choice in `a`.
        ship("new2");
        assert_eq!(run(&e), (true, pick("new2")));
        assert_eq!(run(&a), (false, pick(FIRST_DEFAULT)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn bundle_path() {
        let p = Path::new("/Applications/Tells.app/Contents/MacOS/tells");
        assert_eq!(bundle_of(p), Some(PathBuf::from("/Applications/Tells.app")));
        assert_eq!(bundle_of(Path::new("/x/target/release/tells")), None);
        assert!(is_transient(Path::new("/Volumes/Tells/Tells.app")));
        assert!(is_transient(Path::new(
            "/private/var/folders/x/AppTranslocation/ABC/d/Tells.app"
        )));
        assert!(!is_transient(Path::new("/Applications/Tells.app")));
    }

    #[test]
    fn installs_once_and_never_overwrites() {
        let root = tmp("once");
        let app = fake_app(&root);
        let home = root.join("home");
        std::fs::create_dir_all(home.join("Library/Application Support/Google/Chrome")).unwrap();

        let Setup::Done(r) = run_for(&app, &home) else {
            panic!()
        };
        assert_eq!(r.models_copied, ["a1", "b2"]);
        assert!(r.selection_created && r.extension_updated && r.host_registered.is_some());
        let sup = support_dir(&home);
        let manifest = std::fs::read_to_string(home.join(
            "Library/Application Support/Google/Chrome/NativeMessagingHosts/com.rscott.tells.json",
        ))
        .unwrap();
        assert!(manifest.contains(&*app.join("Contents/MacOS/tells-host").to_string_lossy()));

        // Local changes survive a second run; nothing is rewritten.
        std::fs::write(sup.join("models/a1/LOCAL"), "x").unwrap();
        std::fs::write(sup.join("models.json"), "{\"slide\":\"b2\"}\n").unwrap();
        let Setup::Done(r) = run_for(&app, &home) else {
            panic!()
        };
        assert!(r.models_copied.is_empty() && !r.selection_created);
        assert!(!r.extension_updated && r.host_registered.is_none());
        assert!(sup.join("models/a1/LOCAL").exists());
        assert_eq!(
            std::fs::read_to_string(sup.join("models.json")).unwrap(),
            "{\"slide\":\"b2\"}\n"
        );

        // A changed extension replaces the copy.
        std::fs::write(
            app.join("Contents/Resources/ChromeExtension/manifest.json"),
            "v2",
        )
        .unwrap();
        let Setup::Done(r) = run_for(&app, &home) else {
            panic!()
        };
        assert!(r.extension_updated);
        assert_eq!(
            std::fs::read_to_string(extension_dir(&home).join("manifest.json")).unwrap(),
            "v2"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_chrome_no_manifest() {
        let root = tmp("nochrome");
        let app = fake_app(&root);
        let home = root.join("home");
        let Setup::Done(r) = run_for(&app, &home) else {
            panic!()
        };
        assert!(r.host_registered.is_none());
        assert!(!home.join("Library/Application Support/Google").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
