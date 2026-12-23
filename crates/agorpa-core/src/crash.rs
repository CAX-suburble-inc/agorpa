//! One plain line on stderr when a program panics: its name and where (file and line).
//! Never the panic's text: it can carry a title, a URL, a file name or a program name.
//! The program then ends the normal way, so its supervisor restarts it (systemd
//! `Restart=on-failure` on Linux; the tray restarts a lost service on Windows).

/// The line the hook writes.
pub fn crash_line(program: &str, file: &str, line: u32) -> String {
    format!("{program}: crashed at {file}:{line}")
}

/// Installs the hook. `after` runs once the line is written (the Windows tray shows a message).
pub fn install(program: &'static str, after: Option<fn()>) {
    std::panic::set_hook(Box::new(move |info| {
        match info.location() {
            Some(l) => eprintln!("{}", crash_line(program, l.file(), l.line())),
            None => eprintln!("{program}: crashed"),
        }
        if let Some(show) = after {
            show();
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn the_line_names_the_place_only() {
        assert_eq!(
            crash_line("agorpad", "src/x.rs", 7),
            "agorpad: crashed at src/x.rs:7"
        );
    }

    /// The child process panics with a secret in its message; the hook must not print it.
    #[test]
    fn a_panic_never_prints_its_text() {
        if std::env::var_os("AGORPA_CRASH_CHILD").is_some() {
            install("probe", None);
            let secret = "https://secret.example/a?b=c";
            panic!("{secret}");
        }
        let out = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "crash::tests::a_panic_never_prints_its_text",
                "--nocapture",
            ])
            .env("AGORPA_CRASH_CHILD", "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(err.contains("probe: crashed at "), "{err}");
        assert!(!err.contains("secret.example"), "{err}");
    }
}
