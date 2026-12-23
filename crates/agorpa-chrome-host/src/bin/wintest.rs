//! Test tool for tests/windows-chrome (Windows; a stub elsewhere). Needs a service built
//! with the `test-hooks` feature. Prints domains only, never a title or an address.
//!
//!   tray <log file> <domains to answer "close", comma-separated>
//!       Stands in for the tray program (copy this file to `agorpa-tray.exe` beside the
//!       service). Shows no card to anyone: it answers each tab card itself, and logs
//!       `ASK <card> <domain> <label> <answer>` lines. Reconnects when the service restarts.
//!   tabs                       one line per tab: host id domain active audible asleep used
//!   events                     what the service heard back, one per line
//!   sleep <host> <id>          the service's own check, then the command to the host
//!   force <host> <id> <domain> the command with the service's checks skipped

#[cfg(not(windows))]
fn main() {
    eprintln!("agorpa-wintest only means something on Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    std::process::exit(run());
}

#[cfg(windows)]
const NAME: &str = "org.cax.Agorpa1";
#[cfg(windows)]
const TEST: &str = "org.cax.Agorpa1.Test";

#[cfg(windows)]
fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => return fail(&e.to_string()),
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["tray", log, yes] => runtime.block_on(tray(log, yes)),
        ["tabs"] => runtime.block_on(tabs()),
        ["events"] => runtime.block_on(events()),
        ["sleep", host, id] => runtime.block_on(sleep(host, id, None)),
        ["force", host, id, domain] => runtime.block_on(sleep(host, id, Some(domain))),
        _ => Err("usage: see the top of wintest.rs".to_owned()),
    };
    match result {
        Ok(()) => 0,
        Err(e) => fail(&e),
    }
}

#[cfg(windows)]
fn fail(why: &str) -> i32 {
    eprintln!("agorpa-wintest: {why}");
    1
}

#[cfg(windows)]
async fn test_proxy() -> Result<zbus::Proxy<'static>, String> {
    let connection = agorpa_link::connect().await.map_err(|e| e.to_string())?;
    zbus::Proxy::new(&connection, NAME, agorpa_link::PATH, TEST)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(windows)]
async fn tabs() -> Result<(), String> {
    type Row = (String, i64, String, bool, bool, bool, u64);
    let rows: Vec<Row> = test_proxy()
        .await?
        .call("Tabs", &())
        .await
        .map_err(|e| e.to_string())?;
    for (host, id, domain, active, audible, asleep, used) in rows {
        println!("{host} {id} {domain} {active} {audible} {asleep} {used}");
    }
    Ok(())
}

#[cfg(windows)]
async fn events() -> Result<(), String> {
    let lines: Vec<String> = test_proxy()
        .await?
        .call("Events", &())
        .await
        .map_err(|e| e.to_string())?;
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

#[cfg(windows)]
async fn sleep(host: &str, id: &str, force: Option<&str>) -> Result<(), String> {
    let id: i64 = id.parse().map_err(|_| "id is not a number".to_owned())?;
    let proxy = test_proxy().await?;
    match force {
        Some(domain) => {
            let _: () = proxy
                .call("SendSleep", &(host, id, domain))
                .await
                .map_err(|e| e.to_string())?;
            println!("sent");
        }
        None => {
            let said: String = proxy
                .call("SleepTab", &(host, id))
                .await
                .map_err(|e| e.to_string())?;
            println!("{said}");
        }
    }
    Ok(())
}

/// The tray stand-in. Never returns while the service answers.
#[cfg(windows)]
async fn tray(log: &str, yes: &str) -> Result<(), String> {
    use futures_util::StreamExt;
    use std::io::Write;
    let yes: Vec<&str> = yes.split(',').filter(|d| !d.is_empty()).collect();
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| e.to_string())?;
    let mut note = |line: String| {
        let _ = writeln!(log, "{line}");
        let _ = log.flush();
    };
    loop {
        let Ok(connection) = agorpa_link::connect().await else {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            continue;
        };
        let proxy = zbus::Proxy::new(&connection, NAME, agorpa_link::PATH, NAME)
            .await
            .map_err(|e| e.to_string())?;
        let hello: zbus::Result<()> = proxy.call("HelperHello", &()).await;
        if let Err(e) = hello {
            note(format!("HELLO refused: {e}"));
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        note("CONNECTED".into());
        let mut messages = zbus::MessageStream::from(&connection);
        while let Some(Ok(message)) = messages.next().await {
            let header = message.header();
            if header.message_type() != zbus::message::Type::Signal
                || header.member().map(|m| m.as_str()) != Some("ShowAsk")
            {
                continue;
            }
            let Ok((card, text, label, _icon)) = message
                .body()
                .deserialize::<(u32, String, String, String)>()
            else {
                continue;
            };
            let domain = text
                .split("A tab on ")
                .nth(1)
                .and_then(|rest| rest.split(' ').next())
                .unwrap_or("?");
            let answer = if yes.contains(&domain) {
                "close"
            } else {
                "not-now"
            };
            let sent: zbus::Result<()> = proxy.call("CardAnswer", &(card, answer)).await;
            note(format!(
                "ASK {card} {domain} {label:?} {answer} sent={}",
                sent.is_ok()
            ));
        }
        note("DISCONNECTED".into());
    }
}
