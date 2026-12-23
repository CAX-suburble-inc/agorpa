//! Things only tests need: faults made on purpose, and a way to send the helper
//! commands. Without the `test-hooks` feature none of it is compiled in.

/// The program the desktop helper must be running as.
#[cfg(not(feature = "test-hooks"))]
pub fn shell_exe() -> std::path::PathBuf {
    "/usr/bin/gnome-shell".into()
}

/// Test builds let a test stand in for GNOME Shell.
#[cfg(feature = "test-hooks")]
pub fn shell_exe() -> std::path::PathBuf {
    std::env::var_os("AGORPA_TEST_SHELL_EXE")
        .map_or_else(|| "/usr/bin/gnome-shell".into(), Into::into)
}

/// Lets tests send the helper the commands nothing decides to send yet.
#[cfg(not(feature = "test-hooks"))]
pub(crate) async fn serve_test_api(
    _connection: &zbus::Connection,
    _helper: crate::service::SharedHelper,
    _tabs: crate::service::SharedTabs,
    _uid: u32,
) -> zbus::Result<()> {
    Ok(())
}

#[cfg(feature = "test-hooks")]
pub(crate) async fn serve_test_api(
    connection: &zbus::Connection,
    helper: crate::service::SharedHelper,
    tabs: crate::service::SharedTabs,
    uid: u32,
) -> zbus::Result<()> {
    let api = test_api::TestApi { helper, tabs, uid };
    connection
        .object_server()
        .at(crate::service::PATH, api)
        .await?;
    Ok(())
}

#[cfg(feature = "test-hooks")]
mod test_api {
    use crate::helper::Target;
    use crate::platform::start_time;
    use crate::service::{Api, PATH, SharedHelper, SharedTabs, check_user, lock};
    use crate::tabs::TabTarget;
    use zbus::object_server::SignalEmitter;
    use zbus::{Connection, fdo, message::Header};

    pub struct TestApi {
        pub helper: SharedHelper,
        pub tabs: SharedTabs,
        pub uid: u32,
    }

    impl TestApi {
        /// An emitter whose signals reach the helper only.
        fn to_helper<'c>(&self, connection: &'c Connection) -> fdo::Result<SignalEmitter<'c>> {
            let name = lock(&self.helper)
                .name()
                .map(str::to_owned)
                .ok_or_else(|| fdo::Error::Failed("no helper".into()))?;
            Ok(SignalEmitter::new(connection, PATH)?.set_destination(name.try_into()?))
        }
    }

    /// Sends the Chrome host `host` its sleep command. Linux: a signal to its bus name.
    #[cfg(unix)]
    async fn sleep_to(
        connection: &Connection,
        host: String,
        id: i64,
        domain: &str,
    ) -> fdo::Result<()> {
        let emitter = SignalEmitter::new(connection, PATH)?.set_destination(host.try_into()?);
        Api::sleep_tab(&emitter, id, domain).await?;
        Ok(())
    }

    /// Windows: there is no bus, so the signal goes down the host's own connection.
    #[cfg(windows)]
    async fn sleep_to(
        _connection: &Connection,
        host: String,
        id: i64,
        domain: &str,
    ) -> fdo::Result<()> {
        let host = crate::service::host_connection(&host)
            .ok_or_else(|| fdo::Error::Failed("no such host".into()))?;
        Api::sleep_tab(&SignalEmitter::new(&host, PATH)?, id, domain).await?;
        Ok(())
    }

    #[zbus::interface(name = "org.cax.Agorpa1.Test")]
    impl TestApi {
        /// "sent", or why not.
        async fn close(
            &self,
            window: u64,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<String> {
            check_user(&header, connection, self.uid).await?;
            let target = lock(&self.helper).target(window, |pid| start_time("/proc".as_ref(), pid));
            let Target::Ready(pid) = target else {
                return Ok(format!("{target:?}"));
            };
            let emitter = self.to_helper(connection)?;
            crate::service::Api::close_window(&emitter, window, pid).await?;
            Ok("sent".into())
        }

        async fn notice(
            &self,
            text: &str,
            seconds: u32,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<u32> {
            check_user(&header, connection, self.uid).await?;
            let emitter = self.to_helper(connection)?;
            let card = lock(&self.helper).next_card();
            crate::service::Api::show_notice(&emitter, card, text, seconds, "").await?;
            Ok(card)
        }

        async fn ask(
            &self,
            text: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<u32> {
            check_user(&header, connection, self.uid).await?;
            let emitter = self.to_helper(connection)?;
            let card = lock(&self.helper).next_card();
            crate::service::Api::show_ask(&emitter, card, text, "Close it", "").await?;
            Ok(card)
        }

        /// An ask card with the label a tab gets: "Sleep it".
        async fn ask_tab(
            &self,
            text: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<u32> {
            check_user(&header, connection, self.uid).await?;
            let emitter = self.to_helper(connection)?;
            let card = lock(&self.helper).next_card();
            crate::service::Api::show_ask(&emitter, card, text, "Sleep it", "tab").await?;
            Ok(card)
        }

        /// An ask card with the label a background service gets: "Stop it".
        async fn ask_service(
            &self,
            text: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<u32> {
            check_user(&header, connection, self.uid).await?;
            let emitter = self.to_helper(connection)?;
            let card = lock(&self.helper).next_card();
            crate::service::Api::show_ask(&emitter, card, text, "Stop it", "service").await?;
            Ok(card)
        }

        /// (window, process, app) as the helper last listed them.
        async fn windows(
            &self,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<Vec<(u64, u32, String)>> {
            check_user(&header, connection, self.uid).await?;
            Ok(lock(&self.helper).windows())
        }

        /// (host, ID, domain, active, playing audio, asleep, last used ms).
        async fn tabs(
            &self,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<Vec<(String, i64, String, bool, bool, bool, u64)>> {
            check_user(&header, connection, self.uid).await?;
            Ok(lock(&self.tabs).rows())
        }

        /// "sent", or why not.
        async fn sleep_tab(
            &self,
            host: String,
            id: i64,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<String> {
            check_user(&header, connection, self.uid).await?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            let target = lock(&self.tabs).target(&host, id, now);
            let TabTarget::Ready(domain) = target else {
                return Ok(format!("{target:?}"));
            };
            sleep_to(connection, host, id, &domain).await?;
            Ok("sent".into())
        }

        /// Skips agorpad's checks, so that a test reaches the extension's own.
        async fn send_sleep(
            &self,
            host: String,
            id: i64,
            domain: &str,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<()> {
            check_user(&header, connection, self.uid).await?;
            sleep_to(connection, host, id, domain).await?;
            Ok(())
        }

        async fn events(
            &self,
            #[zbus(header)] header: Header<'_>,
            #[zbus(connection)] connection: &Connection,
        ) -> fdo::Result<Vec<String>> {
            check_user(&header, connection, self.uid).await?;
            Ok(lock(&self.helper).events())
        }
    }
}

/// With `AGORPA_TEST_TRIAL` set, the trial acts as if memory were full and idle
/// times were seconds.
#[cfg(feature = "test-hooks")]
pub fn trial_test() -> bool {
    std::env::var_os("AGORPA_TEST_TRIAL").is_some()
}

#[cfg(not(feature = "test-hooks"))]
pub fn trial_test() -> bool {
    false
}

/// `AGORPA_TEST_PRESSURE` makes the trial alone act as under pressure, at its real
/// pace, to measure what that costs.
#[cfg(feature = "test-hooks")]
pub fn trial_pressure() -> bool {
    std::env::var_os("AGORPA_TEST_PRESSURE").is_some()
}

#[cfg(not(feature = "test-hooks"))]
pub fn trial_pressure() -> bool {
    false
}

/// Hangs for ever, once, if the file named by `AGORPA_TEST_HANG` holds `place`.
#[cfg(feature = "test-hooks")]
pub fn hang_if_asked(place: &str) {
    let Some(ask) = std::env::var_os("AGORPA_TEST_HANG") else {
        return;
    };
    if std::fs::read_to_string(&ask).is_ok_and(|wanted| wanted.trim() == place) {
        let _ = std::fs::remove_file(ask);
        eprintln!("agorpad: test hook: hanging in the {place}");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
}

#[cfg(not(feature = "test-hooks"))]
pub fn hang_if_asked(_place: &str) {}

/// `AGORPA_TEST_INTERVAL=<seconds>` fixes the time between scans, to measure each
/// mode's cost without making real memory pressure.
#[cfg(feature = "test-hooks")]
pub fn forced_interval() -> Option<std::time::Duration> {
    let seconds: u64 = std::env::var("AGORPA_TEST_INTERVAL").ok()?.parse().ok()?;
    (seconds > 0).then(|| std::time::Duration::from_secs(seconds))
}

#[cfg(not(feature = "test-hooks"))]
pub fn forced_interval() -> Option<std::time::Duration> {
    None
}

/// With `AGORPA_TEST_WRITE` set, saves to the database without pause, so that a
/// kill is likely to land in the middle of a write.
#[cfg(feature = "test-hooks")]
pub fn write_nonstop_if_asked() {
    use crate::store::{Action, Activity, Kind, Outcome, Store, Target, data_dir};
    if std::env::var_os("AGORPA_TEST_WRITE").is_none() {
        return;
    }
    std::thread::spawn(|| {
        let now = crate::engine::now();
        let opened = data_dir().and_then(|folder| Store::open(&folder, now).ok());
        let Some((mut store, _)) = opened else {
            eprintln!("agorpad: test hook: no database to write to");
            return;
        };
        let activity = Activity {
            time: now,
            action: Action::Close,
            target: Target {
                kind: Kind::App,
                key: "org.example.KillTest".into(),
            },
            mb_freed: 1,
            outcome: Outcome::Done,
        };
        loop {
            if let Err(e) = store.log(&activity) {
                eprintln!("agorpad: test hook: {e}");
            }
        }
    });
}

#[cfg(not(feature = "test-hooks"))]
pub fn write_nonstop_if_asked() {}
