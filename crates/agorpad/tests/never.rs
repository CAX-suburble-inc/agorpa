//! The never-sleep list command, against a database of its own.

use std::path::Path;
use std::process::Command;

/// (worked, everything printed)
fn never(data: &Path, args: &[&str]) -> (bool, String) {
    let done = Command::new(env!("CARGO_BIN_EXE_agorpad"))
        .arg("--never")
        .args(args)
        .env("XDG_DATA_HOME", data)
        .output()
        .unwrap();
    let mut said = String::from_utf8(done.stdout).unwrap();
    said += &String::from_utf8(done.stderr).unwrap();
    (done.status.success(), said)
}

#[test]
fn sites_are_added_and_removed_and_nothing_else_is_kept() {
    let data = std::env::temp_dir().join(format!("agorpa-never-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let list = || never(&data, &[]).1;
    assert!(list().contains("mail.google.com  (default)"));

    assert!(never(&data, &["add", "WWW.MyBank.example"]).0);
    assert!(list().contains("mybank.example  (yours)"));
    assert!(never(&data, &["remove", "mybank.example"]).0);
    assert!(!list().contains("mybank"));

    assert!(never(&data, &["remove", "claude.ai"]).0);
    assert!(list().contains("except claude.ai") && !list().contains("claude.ai  (default)"));
    assert!(never(&data, &["add", "claude.ai"]).0);
    assert!(list().contains("claude.ai  (default)") && !list().contains("except"));
    assert!(!never(&data, &["remove", "not-there.example"]).0);

    for bad in [
        "https://bank.example/SECRETMARK",
        "bank.example/SECRETMARK",
        "SECRETMARK account",
    ] {
        let (worked, said) = never(&data, &["add", bad]);
        assert!(!worked, "{bad}");
        assert!(!said.contains("SECRETMARK"), "{said}");
    }
    let stored = std::fs::read(data.join("agorpa/agorpa.db")).unwrap();
    assert!(!stored.windows(10).any(|w| w == b"SECRETMARK"));
    std::fs::remove_dir_all(&data).unwrap();
}
