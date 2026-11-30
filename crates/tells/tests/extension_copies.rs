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
