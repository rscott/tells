//! The Chrome extension's copies of the shared extension files
//! (`extensions/shared`) must match them: Safari on the Mac and the iPhone
//! use the shared ones, and the browsers must look and work the same.
//! After editing `extensions/shared`, run `node scripts/sync-extensions.mjs`.

use std::path::Path;

const SHARED: [&str; 6] = ["content.js", "content.css", "popup.html", "popup.css", "popup.js", "robot.js"];

#[test]
fn chrome_has_the_shared_extension_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions");
    for f in SHARED {
        let shared = std::fs::read(root.join("shared").join(f)).expect(f);
        let chrome = std::fs::read(root.join("chrome").join(f)).unwrap_or_default();
        assert!(
            shared == chrome,
            "extensions/chrome/{f} differs from extensions/shared/{f}: run node scripts/sync-extensions.mjs"
        );
    }
}

/// The extensions' content.js reads pages with the shared reader
/// (extensions/shared/reader.js).
#[test]
fn page_readers_have_the_shared_reader() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let reader = std::fs::read_to_string(root.join("extensions/shared/reader.js")).unwrap();
    let words = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    for f in ["extensions/shared/content.js"] {
        let text = std::fs::read_to_string(root.join(f)).unwrap();
        let a = text.find("// BEGIN shared reader").expect(f);
        let b = text[a..].find("// END shared reader").expect(f) + a;
        let block = &text[a..b];
        let body = &block[block.find('\n').unwrap_or(0)..];
        assert!(
            words(body) == words(&reader),
            "{f} has an old copy of extensions/shared/reader.js: run node scripts/sync-extensions.mjs"
        );
    }
}
