include!("../../brand/winres.rs");

fn main() {
    slint_build::compile("ui/app.slint").expect("the window's design failed to compile");
    embed_windows_resources("AGORPA window", "agorpa-window.exe");
}
