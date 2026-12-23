// Shared by the build.rs of every program: gives the Windows exe its icon and version info
// (Explorer, Task Manager, SmartScreen and Defender read these). `include!`d, not a crate.
// Skipped unless both the build computer and the target are Windows, so Linux builds and
// `cargo check --target x86_64-pc-windows-msvc` from Linux are unchanged. On Windows a
// failure stops the build on purpose: the Windows CI jobs are the proof it worked.

#[cfg(windows)]
fn embed_windows_resources(description: &str, original_filename: &str) {
    use std::path::Path;
    println!("cargo:rerun-if-changed=../../brand/agorpa/agorpa.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ico = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand/agorpa/agorpa.ico");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().expect("icon path is not text"))
        .set("CompanyName", "CAX")
        .set("ProductName", "AGORPA by CAX")
        .set("FileDescription", description)
        .set("LegalCopyright", "Copyright 2026 CAX")
        .set("OriginalFilename", original_filename);
    // FileVersion and ProductVersion come from CARGO_PKG_VERSION.
    res.compile()
        .expect("could not embed the Windows icon and version info (needs rc.exe)");
}

#[cfg(not(windows))]
fn embed_windows_resources(_description: &str, _original_filename: &str) {}
