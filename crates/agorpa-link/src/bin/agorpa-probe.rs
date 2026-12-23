//! Security probe (Windows meaning; compiles everywhere). Connects to the AGORPA service
//! like any program would and calls every method of its interface once, with harmless or
//! invalid arguments, printing one line per call:
//!
//!   CONNECT refused: <reason>
//!   <method>: refused (<message>)     the service said "access denied"
//!   <method>: ANSWERED                 the service did the work, or failed on the arguments
//!   <method>: no reply                 nothing came back in time
//!
//! Exit code 0 when it could not connect or every method was refused; 1 when any answered.
//! `--expect own` is the opposite check, for the account that runs the service: ordinary
//! methods must be answered, helper and Chrome-host methods must be refused with AGORPA's
//! own message. ResetRules and ClearActivity delete data, so they run only with
//! `--destructive` (on throwaway data).

#[cfg(not(windows))]
fn main() {
    println!("CONNECT refused: the probe only means something on Windows");
}

#[cfg(windows)]
fn main() {
    std::process::exit(probe::run());
}

#[cfg(windows)]
mod probe {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::mpsc;
    use std::time::Duration;
    use zbus::{Connection, Proxy};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Who {
        /// Anyone with the right account.
        Ordinary,
        /// Only AGORPA's tray program.
        Helper,
        /// Only AGORPA's Chrome host.
        Host,
        /// Deletes data: only with --destructive.
        Destructive,
    }

    type Call =
        for<'a> fn(&'a Proxy<'static>) -> Pin<Box<dyn Future<Output = zbus::Result<()>> + 'a>>;

    macro_rules! method {
        ($name:literal, $who:expr, $args:expr) => {
            (
                $name,
                $who,
                (|p| {
                    Box::pin(async move {
                        let args = $args;
                        p.call_method($name, &args).await.map(|_| ())
                    })
                }) as Call,
            )
        };
    }

    /// Every method of `org.cax.Agorpa1` that a program can call (signals are not calls).
    /// Keep in step with `crates/agorpad/src/service.rs`; a test there is not possible
    /// across crates, so `docs/wp13-security.md` says to compare the two when it changes.
    fn methods() -> Vec<(&'static str, Who, Call)> {
        use Who::*;
        vec![
            method!("GetStatus", Ordinary, ()),
            method!("GetProcesses", Ordinary, ()),
            method!("GetRules", Ordinary, ()),
            method!("SetRule", Ordinary, ("bogus", "probe", "bogus")),
            method!("ResetRules", Destructive, ()),
            method!("GetActivity", Ordinary, ()),
            method!("GetStoppedServices", Ordinary, ()),
            method!("StartService", Ordinary, ("probe-not-stopped.service",)),
            method!("ClearActivity", Destructive, ()),
            method!("GetSettings", Ordinary, ()),
            method!("SetSetting", Ordinary, ("probe-bogus", 0u32)),
            method!("GetHelpers", Ordinary, ()),
            method!("GetCandidates", Ordinary, ()),
            method!("Rest", Ordinary, ("bogus", "")),
            method!("MakeRoom", Ordinary, ()),
            method!("GetWindowApps", Ordinary, ()),
            method!(
                "StartFocus",
                Ordinary,
                ("", Vec::<(String, String)>::new(), 0u32)
            ),
            method!("EndFocus", Ordinary, ()),
            method!("GetFocus", Ordinary, ()),
            method!("HelperHello", Helper, ()),
            method!("SetActing", Helper, (false,)),
            method!("HelperGone", Helper, ()),
            method!("ReportFocus", Helper, (0u64, 0u32, "probe")),
            method!("ReportWindows", Helper, (Vec::<(u64, u32, String)>::new(),)),
            method!("CloseResult", Helper, (0u64, "probe")),
            method!("CardAnswer", Helper, (0u32, "probe")),
            method!("ChromeHello", Host, ()),
            method!(
                "ReportTabs",
                Host,
                (Vec::<(i64, String, bool, bool, bool, u64)>::new(),)
            ),
            method!("TabReplaced", Host, (0i64, 0i64)),
            method!("TabResult", Host, (0i64, "probe")),
        ]
    }

    enum Outcome {
        Refused(String),
        Answered,
        NoReply,
    }

    fn judge(result: zbus::Result<()>) -> Outcome {
        match result {
            Ok(()) => Outcome::Answered,
            Err(zbus::Error::MethodError(name, message, _))
                if name.as_str() == "org.freedesktop.DBus.Error.AccessDenied" =>
            {
                Outcome::Refused(message.unwrap_or_default())
            }
            // zbus hands standard bus errors back in its own wrapper: same two cases.
            Err(zbus::Error::FDO(e)) => match *e {
                zbus::fdo::Error::AccessDenied(message) => Outcome::Refused(message),
                // The interface was not served at all: that proves nothing either way.
                zbus::fdo::Error::UnknownMethod(_)
                | zbus::fdo::Error::UnknownObject(_)
                | zbus::fdo::Error::UnknownInterface(_) => Outcome::NoReply,
                // Any other error (bad arguments, "acting is off") means the access gate passed.
                _ => Outcome::Answered,
            },
            Err(zbus::Error::MethodError(..)) => Outcome::Answered,
            // The connection itself failed: nothing was served.
            Err(e) => Outcome::Refused(format!("link: {e}")),
        }
    }

    pub fn run() -> i32 {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let destructive = args.iter().any(|a| a == "--destructive");
        let expect_own = args.windows(2).any(|w| w[0] == "--expect" && w[1] == "own");

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || tx.send(zbus::block_on(agorpa_link::connect())));
        let connection: Connection = match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                println!("CONNECT refused: {e}");
                return if expect_own { 1 } else { 0 };
            }
            Err(_) => {
                println!("CONNECT refused: no handshake within 30 seconds");
                return if expect_own { 1 } else { 0 };
            }
        };
        println!("CONNECT ok");

        let (mut answered, mut wrong) = (0, 0);
        for (name, who, call) in methods() {
            if who == Who::Destructive && !destructive {
                println!("{name}: skipped (needs --destructive)");
                continue;
            }
            let (tx, rx) = mpsc::channel();
            let connection = connection.clone();
            std::thread::spawn(move || {
                let outcome = zbus::block_on(async {
                    let proxy = Proxy::new(
                        &connection,
                        agorpa_link::NAME,
                        agorpa_link::PATH,
                        agorpa_link::NAME,
                    )
                    .await?;
                    call(&proxy).await
                });
                let _ = tx.send(judge(outcome));
            });
            let outcome = rx
                .recv_timeout(Duration::from_secs(15))
                .unwrap_or(Outcome::NoReply);
            // What this account should see when it IS the service's account.
            let wanted = |message: &str| match who {
                Who::Ordinary | Who::Destructive => false,
                Who::Helper => message.contains("tray program"),
                Who::Host => message.contains("Chrome host"),
            };
            match outcome {
                Outcome::Refused(message) => {
                    println!("{name}: refused ({message})");
                    if expect_own
                        && (matches!(who, Who::Ordinary | Who::Destructive) || !wanted(&message))
                    {
                        println!(
                            "  UNEXPECTED: {name} should have been {}",
                            if matches!(who, Who::Ordinary | Who::Destructive) {
                                "answered"
                            } else {
                                "refused with AGORPA's own message"
                            }
                        );
                        wrong += 1;
                    }
                }
                Outcome::Answered => {
                    println!("{name}: ANSWERED");
                    answered += 1;
                    if expect_own && !matches!(who, Who::Ordinary | Who::Destructive) {
                        println!("  UNEXPECTED: {name} must be refused to this program");
                        wrong += 1;
                    }
                }
                Outcome::NoReply => {
                    println!("{name}: no reply");
                    if expect_own {
                        wrong += 1;
                    }
                }
            }
        }
        println!("SUMMARY: {answered} answered, {wrong} unexpected");
        if expect_own {
            i32::from(wrong > 0)
        } else {
            i32::from(answered > 0)
        }
    }
}
