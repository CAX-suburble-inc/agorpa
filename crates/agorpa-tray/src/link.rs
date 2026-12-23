//! The tray's line to the service, on its own thread: connect (quietly retrying, starting
//! the service if nobody answers), hear the card signals, send answers and the menu's
//! requests. Windows code only; the decisions are in `logic`.

use crate::logic::{self, Card};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::{Connection, OwnedVariant as OwnedValue, Proxy};

const NAME: &str = "org.cax.Agorpa1";
const PATH: &str = "/org/cax/Agorpa1";
/// After the tray itself set Acting, a status read this soon may still show the old value.
const ACTING_SETTLE: Duration = Duration::from_secs(15);
/// The service is started again at most this often.
const RESTART_EVERY: Duration = Duration::from_secs(30);

/// What the link tells the tray's window.
pub enum Inbound {
    Card(Card),
    Connected(bool),
    /// The level word, a line for the menu, and the service's Acting state if it is known.
    Status {
        level: &'static str,
        text: String,
        acting: Option<bool>,
    },
    /// What "Make room now" found, in words.
    Note(String),
}

/// What the tray's window asks of the link.
pub enum Out {
    Answer(u32, &'static str),
    SetActing(bool),
    MakeRoom,
    Refresh,
    /// Stop the service and the link; the sender is told when that is done.
    Quit(std::sync::mpsc::Sender<()>),
}

enum Ended {
    Quit,
    Lost,
}

/// Starts the link thread. `post` is called from that thread to hand something to the window.
pub fn start(post: fn(Inbound)) -> UnboundedSender<Out> {
    let (tx, rx) = unbounded_channel();
    let spawned = std::thread::Builder::new()
        .name("link".into())
        .spawn(move || {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            {
                runtime.block_on(run(rx, post));
            }
        });
    if spawned.is_err() {
        eprintln!("agorpa-tray: the service link could not start");
    }
    tx
}

/// The service program beside this one, started hidden and detached from this program.
fn start_service() {
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(ours) = std::env::current_exe() else {
        return;
    };
    let _ = Command::new(ours.with_file_name("agorpad.exe"))
        .arg("--service")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn();
}

async fn run(mut rx: UnboundedReceiver<Out>, post: fn(Inbound)) {
    // Answers that could not be delivered, sent after the next connection.
    let mut pending: Vec<(u32, &'static str)> = Vec::new();
    let mut acting_at: Option<Instant> = None;
    let mut last_start: Option<Instant> = None;
    loop {
        if let Ok(connection) = agorpa_link::connect().await {
            match session(&connection, &mut rx, &mut pending, &mut acting_at, post).await {
                Ended::Quit => return,
                Ended::Lost => {}
            }
        }
        post(Inbound::Connected(false));
        if last_start.is_none_or(|t| t.elapsed() > RESTART_EVERY) {
            start_service();
            last_start = Some(Instant::now());
        }
        // Wait a little, but still hear a Quit.
        let pause = tokio::time::sleep(Duration::from_secs(2));
        tokio::pin!(pause);
        loop {
            tokio::select! {
                () = &mut pause => break,
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(Out::Quit(ack)) => {
                        let _ = ack.send(());
                        return;
                    }
                    Some(Out::Answer(card, word)) => keep(&mut pending, card, word),
                    Some(_) => {}
                },
            }
        }
    }
}

fn keep(pending: &mut Vec<(u32, &'static str)>, card: u32, word: &'static str) {
    if pending.len() < 20 {
        pending.push((card, word));
    }
}

async fn session(
    connection: &Connection,
    rx: &mut UnboundedReceiver<Out>,
    pending: &mut Vec<(u32, &'static str)>,
    acting_at: &mut Option<Instant>,
    post: fn(Inbound),
) -> Ended {
    let Ok(proxy) = Proxy::new(connection, NAME, PATH, NAME).await else {
        return Ended::Lost;
    };
    // The service refuses this unless we are its own tray program, beside it.
    let hello: zbus::Result<()> = proxy.call("HelperHello", &()).await;
    if hello.is_err() {
        return Ended::Lost;
    }
    post(Inbound::Connected(true));
    let mut signals = zbus::MessageStream::from(connection);
    refresh(&proxy, *acting_at, post).await;
    for (card, word) in std::mem::take(pending) {
        let sent: zbus::Result<()> = proxy.call("CardAnswer", &(card, word)).await;
        if sent.is_err() {
            keep(pending, card, word);
        }
    }
    let mut every = tokio::time::interval(Duration::from_secs(30));
    every.tick().await; // the first tick is immediate
    loop {
        tokio::select! {
            message = signals.next() => match message {
                Some(Ok(message)) => on_signal(&message, &proxy, *acting_at, post).await,
                Some(Err(_)) => {}
                None => return Ended::Lost,
            },
            cmd = rx.recv() => match cmd {
                None => return Ended::Quit,
                Some(Out::Quit(ack)) => {
                    let stop = proxy.call::<_, _, ()>("Quit", &());
                    let _ = tokio::time::timeout(Duration::from_secs(2), stop).await;
                    let _ = ack.send(());
                    return Ended::Quit;
                }
                Some(Out::Answer(card, word)) => {
                    let sent: zbus::Result<()> = proxy.call("CardAnswer", &(card, word)).await;
                    if sent.is_err() {
                        keep(pending, card, word);
                        return Ended::Lost;
                    }
                }
                Some(Out::SetActing(on)) => {
                    *acting_at = Some(Instant::now());
                    let _: zbus::Result<()> = proxy.call("SetActing", &(on,)).await;
                }
                Some(Out::MakeRoom) => {
                    // The answer takes a scan; cards it asks for must keep flowing meanwhile.
                    let proxy = proxy.clone();
                    tokio::spawn(async move {
                        let said: zbus::Result<String> = tokio::time::timeout(
                            Duration::from_secs(20),
                            proxy.call("MakeRoom", &()),
                        )
                        .await
                        .unwrap_or_else(|_| Err(zbus::Error::Failure("no answer".into())));
                        post(Inbound::Note(match said {
                            Ok(words) => words.chars().take(160).collect(),
                            Err(_) => "No answer from AGORPA".into(),
                        }));
                    });
                }
                Some(Out::Refresh) => refresh(&proxy, *acting_at, post).await,
            },
            _ = every.tick() => refresh(&proxy, *acting_at, post).await,
        }
    }
}

async fn on_signal(
    message: &zbus::Message,
    proxy: &Proxy<'static>,
    acting_at: Option<Instant>,
    post: fn(Inbound),
) {
    let header = message.header();
    if header.message_type() != zbus::message::Type::Signal {
        return;
    }
    let body = message.body();
    match header.member().map(|m| m.as_str()) {
        Some("ShowAsk") => {
            if let Ok((id, text, yes, _icon)) = body.deserialize::<(u32, String, String, String)>()
            {
                post(Inbound::Card(Card::ask(id, &text, &yes)));
            }
        }
        Some("ShowNotice") => {
            if let Ok((id, text, seconds, _icon)) = body.deserialize::<(u32, String, u32, String)>()
            {
                post(Inbound::Card(Card::notice(id, &text, seconds)));
            }
        }
        Some("LevelChanged" | "StatusChanged") => refresh(proxy, acting_at, post).await,
        _ => {}
    }
}

/// Reads the status and hands the window the level, the menu line and the Acting state.
async fn refresh(proxy: &Proxy<'static>, acting_at: Option<Instant>, post: fn(Inbound)) {
    let status: HashMap<String, OwnedValue> = match proxy.call("GetStatus", &()).await {
        Ok(status) => status,
        Err(_) => return,
    };
    let number = |key: &str| status.get(key).and_then(|v| u64::try_from(v).ok());
    let level = status
        .get("level")
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default();
    let level = logic::level(&level);
    let gb = |mb: u64| mb as f64 / 1024.0;
    let text = match (number("total_mb"), number("available_mb")) {
        (Some(total), Some(free)) => format!(
            "{} · {:.1} of {:.1} GB used",
            match level {
                "full" => "Getting full",
                "critical" => "Critical",
                _ => "Calm",
            },
            gb(total.saturating_sub(free)),
            gb(total)
        ),
        _ => "AGORPA is running".into(),
    };
    let acting = status.get("acting").and_then(|v| bool::try_from(v).ok());
    post(Inbound::Status {
        level,
        text,
        acting: acting.filter(|_| acting_at.is_none_or(|t| t.elapsed() > ACTING_SETTLE)),
    });
}
