include!("../../brand/winres.rs");

fn main() {
    slint_build::compile("ui/app.slint").expect("the window's design failed to compile");
    embed_windows_resources("AGORPA by CAX", "agorpa-window.exe");
}
