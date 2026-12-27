fn main() {
    // The menu bar app links slop-platform, which also contains the OCR
    // engine (ScreenCaptureKit + Vision + CoreML) used only by the
    // tells-ocr helper. Drop frameworks the main binary never references,
    // so they aren't loaded (and don't cost ~15 MB) in the resident process.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg-bin=tells=-Wl,-dead_strip_dylibs");
        println!("cargo:rustc-link-arg-bin=tells-host=-Wl,-dead_strip_dylibs");
        // The app takes small window screenshots itself, and its only references
        // to ScreenCaptureKit are Objective-C class lookups at run time, which
        // the linker can't see. Keep the framework: up to macOS 27.2 something
        // else loaded it, but on 27.3 the lookup fails and the reader dies.
        println!("cargo:rustc-link-arg-bin=tells=-Wl,-needed_framework,ScreenCaptureKit");
        // The Intel build of the OCR helper links @rpath/libswiftCoreMedia
        // (pulled in by the x86_64 SDK); the Swift runtime lives in the OS
        // at /usr/lib/swift, so point the rpath there or dyld aborts.
        println!("cargo:rustc-link-arg-bin=tells-ocr=-Wl,-rpath,/usr/lib/swift");
    }
    // Windows: embed the app icon (Explorer, the taskbar, the Settings
    // window's title bar). Built from packaging/icon by
    // scripts/build-icon-macos.sh; resource id 1, which settings_win.rs loads.
    // (Built on Windows only: winresource is a Windows-host build dependency.)
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let ico = "../../packaging/icon/windows/Tells.ico";
        println!("cargo:rerun-if-changed={ico}");
        let mut res = winresource::WindowsResource::new();
        res.set_icon(ico);
        res.set("FileDescription", "Tells");
        res.set("ProductName", "Tells");
        res.compile().expect("embedding the Windows icon (needs the Windows SDK's rc.exe)");
    }
}
