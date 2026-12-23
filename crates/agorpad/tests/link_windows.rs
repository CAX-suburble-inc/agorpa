//! Windows only: the real service, started as a program, answers a client over its
//! per-user socket, refuses what only the Linux desktop helper may do, and the Chrome-host
//! methods refuse a program that is not AGORPA's host. Runs on the Windows runner (CI).
#![cfg(windows)]

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zbus::OwnedVariant;

struct Child(std::process::Child);

impl Drop for Child {
    fn drop(&mut self) {
        // The service is this test's own throwaway child, on a temporary data folder.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_service_answers_over_the_socket_and_refuses_what_it_should() {
    let folder = std::env::temp_dir().join(format!("agorpa-link-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    // The service makes (and locks) a socket folder only if it is new or named `agorpa`.
    let socket = folder.join("agorpa").join("a.sock");
    let _service = Child(
        Command::new(env!("CARGO_BIN_EXE_agorpad"))
            .arg("--service")
            .env("AGORPA_SOCKET", &socket)
            .env("APPDATA", &folder)
            .env("LOCALAPPDATA", &folder)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap(),
    );
    // SAFETY: set before any other thread of this test exists.
    unsafe { std::env::set_var("AGORPA_SOCKET", &socket) };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let started = Instant::now();
        let connection = loop {
            match agorpa_link::connect().await {
                Ok(c) => break c,
                Err(e) if started.elapsed() < Duration::from_secs(30) => {
                    let _ = e;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Err(e) => panic!("the service never came up: {e}"),
            }
        };
        let proxy = zbus::Proxy::new(
            &connection,
            agorpa_link::NAME,
            agorpa_link::PATH,
            agorpa_link::NAME,
        )
        .await
        .unwrap();
        // The first scan may not have finished: ask until it has.
        let mut status: Option<HashMap<String, OwnedVariant>> = None;
        while status.is_none() && started.elapsed() < Duration::from_secs(60) {
            status = proxy.call("GetStatus", &()).await.ok();
            if status.is_none() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        let status = status.expect("GetStatus never answered");
        assert!(
            status.contains_key("total_mb") || !status.is_empty(),
            "{status:?}"
        );

        // Methods that use the database go through the runtime handle (they once panicked
        // with "no reactor running" because zbus runs handlers on its own executor).
        proxy
            .call_method("GetRules", &())
            .await
            .expect("GetRules must answer");
        proxy
            .call_method("GetSettings", &())
            .await
            .expect("GetSettings must answer");

        // Only the service's own helper may report windows; nobody outside is one on Windows.
        let helper: zbus::Result<()> = proxy.call("HelperHello", &()).await;
        assert!(helper.is_err(), "HelperHello must be refused");
        // This test program is not AGORPA's Chrome host.
        let host: zbus::Result<()> = proxy.call("ChromeHello", &()).await;
        assert!(
            host.is_err(),
            "ChromeHello must be refused for another program"
        );
    });
    let _ = std::fs::remove_dir_all(&folder);
}
