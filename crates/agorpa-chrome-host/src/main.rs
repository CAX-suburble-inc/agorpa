//! Chrome starts this so its helper extension can talk to `agorpad`. It only passes
//! messages: Chrome's side is a length and JSON on stdin and stdout, ours is D-Bus.
//! It copies the fields it knows and nothing else, and never writes a message down.

use futures_util::StreamExt;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::mpsc;
use zbus::Message;
use zbus::proxy::{CacheProperties, Proxy};

const NAME: &str = "org.cax.Agorpa1";
const PATH: &str = "/org/cax/Agorpa1";
const EXTENSION_ID: &str = include_str!("../../../chrome-helper/extension.id");
/// Far above 1000 tabs of numbers and domains.
const MOST_BYTES: u32 = 1 << 20;
const MOST_TABS: usize = 1000;
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// (tab ID, domain, active, playing audio, asleep, last used in ms since 1970)
type TabRow = (i64, String, bool, bool, bool, u64);

#[derive(Debug, PartialEq)]
enum FromChrome {
    Tabs(Vec<TabRow>),
    Replaced(i64, i64),
    Result(i64, String),
}

fn tab(value: &Value) -> Option<TabRow> {
    let flag = |name| value[name].as_bool();
    let domain = value["domain"].as_str()?;
    Some((
        value["id"].as_i64()?,
        // The longest a host name can be.
        if domain.len() <= 253 { domain } else { "" }.to_owned(),
        flag("active")?,
        flag("audible")?,
        flag("discarded")?,
        value["lastAccessed"].as_f64()? as u64,
    ))
}

fn parse(body: &[u8]) -> Option<FromChrome> {
    let message: Value = serde_json::from_slice(body).ok()?;
    match message["type"].as_str()? {
        "tabs" => Some(FromChrome::Tabs(
            message["tabs"]
                .as_array()?
                .iter()
                .take(MOST_TABS)
                .filter_map(tab)
                .collect(),
        )),
        "replaced" => Some(FromChrome::Replaced(
            message["oldId"].as_i64()?,
            message["newId"].as_i64()?,
        )),
        "result" => Some(FromChrome::Result(
            message["id"].as_i64()?,
            message["outcome"].as_str()?.to_owned(),
        )),
        _ => None,
    }
}

/// The command a signal from `agorpad` stands for.
fn command(signal: &Message) -> Option<Value> {
    // On Windows every message of the connection comes through here, replies included.
    if signal.header().message_type() != zbus::message::Type::Signal {
        return None;
    }
    match signal.header().member()?.as_str() {
        "SleepTab" => {
            let (id, domain): (i64, String) = signal.body().deserialize().ok()?;
            Some(json!({ "cmd": "sleep", "id": id, "domain": domain }))
        }
        _ => None,
    }
}

/// One message to Chrome: a 4-byte length in the machine's byte order, then the JSON.
/// Chrome's pipes carry bytes only: on Windows `std::io` does no CRLF translation either.
fn write_frame(out: &mut impl Write, message: &Value) -> io::Result<()> {
    let bytes = message.to_string().into_bytes();
    out.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

/// The next message from Chrome, or `None` when the stream ends, is cut short or is too
/// large to be believed.
fn read_frame(input: &mut impl Read) -> Option<Vec<u8>> {
    let mut length = [0u8; 4];
    input.read_exact(&mut length).ok()?;
    let length = u32::from_ne_bytes(length);
    if length > MOST_BYTES {
        eprintln!("agorpa-chrome-host: message too large, stopping");
        return None;
    }
    let mut body = vec![0; length as usize];
    input.read_exact(&mut body).ok()?;
    Some(body)
}

/// Stdout belongs to Chrome's framing: nothing else is ever printed there.
fn to_chrome(message: &Value) -> io::Result<()> {
    write_frame(&mut io::stdout().lock(), message)
}

/// Reads stdin until Chrome closes it, which is how Chrome stops a host.
fn from_chrome(send: mpsc::Sender<FromChrome>) {
    let mut input = io::stdin().lock();
    while let Some(body) = read_frame(&mut input) {
        if let Some(message) = parse(&body)
            && send.blocking_send(message).is_err()
        {
            return;
        }
    }
}

/// A call that fails or is slow is dropped: the next list says it all again.
async fn call<B>(agorpad: &Proxy<'_>, method: &str, body: &B)
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    let _ = tokio::time::timeout(CALL_TIMEOUT, agorpad.call_method(method, body)).await;
}

/// `agorpad` (re)started, or we did: introduce ourselves and ask for the whole list.
async fn greet(agorpad: &Proxy<'_>) -> io::Result<()> {
    call(agorpad, "ChromeHello", &()).await;
    to_chrome(&json!({ "cmd": "list" }))
}

async fn relay() -> Result<(), Box<dyn std::error::Error>> {
    let connection = agorpa_link::connect().await?;
    let agorpad: Proxy<'_> = zbus::proxy::Builder::new(&connection)
        .destination(NAME)
        .path(PATH)
        .interface(NAME)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    // Linux: follows who owns the name, so another program's signals are not ours.
    #[cfg(unix)]
    let mut signals = agorpad.receive_all_signals().await?;
    // Windows: the connection is to the service alone (a socket, no bus), as in the tray.
    #[cfg(windows)]
    let mut signals = Box::pin(
        zbus::MessageStream::from(&connection).filter_map(|message| async move { message.ok() }),
    );
    // Linux: the service restarting shows as a new owner of its name. Windows has no
    // bus: a restart ends the connection, the signal stream ends, the host ends with it,
    // and the extension starts a new host.
    #[cfg(unix)]
    let mut owners = agorpad.receive_owner_changed().await?;
    #[cfg(windows)]
    let mut owners = futures_util::stream::pending::<Option<()>>();
    let (send, mut messages) = mpsc::channel(16);
    std::thread::spawn(move || from_chrome(send));
    greet(&agorpad).await?;
    loop {
        tokio::select! {
            message = messages.recv() => match message {
                Some(FromChrome::Tabs(tabs)) => call(&agorpad, "ReportTabs", &(tabs,)).await,
                Some(FromChrome::Replaced(old, new)) => {
                    call(&agorpad, "TabReplaced", &(old, new)).await;
                }
                Some(FromChrome::Result(id, outcome)) => {
                    call(&agorpad, "TabResult", &(id, outcome)).await;
                }
                None => return Ok(()),
            },
            signal = signals.next() => {
                let Some(signal) = signal else { return Ok(()) };
                if let Some(command) = command(&signal) {
                    to_chrome(&command)?;
                }
            }
            Some(owner) = owners.next() => {
                if owner.is_some() {
                    greet(&agorpad).await?;
                }
            }
        }
    }
}

/// True when the error is Chrome's end of the pipe closing (a host's normal end at sign-out).
fn closed(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

fn main() -> ExitCode {
    agorpa_core::crash::install("agorpa-chrome-host", None);
    // Chrome passes the calling extension's origin first. Chrome already enforces
    // the allowed list; this is the same check again.
    let ours = format!("chrome-extension://{}/", EXTENSION_ID.trim());
    if std::env::args().nth(1) != Some(ours) {
        eprintln!("agorpa-chrome-host: only AGORPA's extension may start this");
        return ExitCode::FAILURE;
    }
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Into::into)
        .and_then(|runtime| runtime.block_on(relay()));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // Chrome went away first (sign-out or quit): nothing to report.
        Err(e) if closed(e.as_ref()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("agorpa-chrome-host: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_chrome_pipe_is_a_clean_end_but_other_errors_are_not() {
        assert!(closed(&io::Error::from(io::ErrorKind::BrokenPipe)));
        assert!(!closed(&io::Error::other("x")));
    }

    #[test]
    fn only_the_known_fields_are_copied() {
        let sent = json!({ "type": "tabs", "tabs": [{
            "id": 7, "domain": "example.com", "active": false, "audible": false,
            "discarded": true, "lastAccessed": 12.75,
            "title": "SECRETMARK", "url": "https://example.com/SECRETMARK",
        }, { "id": 8, "title": "SECRETMARK" }]});
        let got = parse(sent.to_string().as_bytes()).unwrap();
        assert_eq!(
            got,
            FromChrome::Tabs(vec![(7, "example.com".into(), false, false, true, 12)])
        );
        assert!(!format!("{got:?}").contains("SECRETMARK"));
    }

    #[test]
    fn frames_are_a_length_then_the_bytes_and_nothing_is_translated() {
        // Bytes that a text-mode stream would change: LF, CR, Ctrl-Z, NUL.
        let message = json!({ "cmd": "sleep", "id": 10, "domain": "a\r\n\u{1a}\u{0}.test" });
        let mut wire = Vec::new();
        write_frame(&mut wire, &message).unwrap();
        let text = message.to_string();
        assert_eq!(wire[..4], (text.len() as u32).to_ne_bytes());
        assert_eq!(&wire[4..], text.as_bytes());
        assert_eq!(wire.len(), 4 + text.len());
        // A length that itself holds LF and CR bytes (10 and 13) survives a round trip.
        for size in [10usize, 13, 0x0d0a, 0x1a00] {
            let body = vec![b'x'; size];
            let mut wire = (size as u32).to_ne_bytes().to_vec();
            wire.extend(&body);
            wire.extend(b"tail");
            let mut input = &wire[..];
            assert_eq!(read_frame(&mut input), Some(body));
            assert_eq!(input, b"tail", "read exactly one frame");
        }
    }

    #[test]
    fn a_cut_or_oversized_frame_ends_the_stream() {
        let mut short = &[5u8, 0, 0, 0, b'a'][..];
        assert_eq!(read_frame(&mut short), None);
        let mut half_length = &[1u8, 0][..];
        assert_eq!(read_frame(&mut half_length), None);
        let mut empty = &[][..];
        assert_eq!(read_frame(&mut empty), None);
        let huge = (MOST_BYTES + 1).to_ne_bytes();
        assert_eq!(read_frame(&mut &huge[..]), None);
    }

    #[test]
    fn unknown_or_broken_messages_are_dropped() {
        for body in ["", "x", "{}", r#"{"type":"close"}"#, r#"{"type":"tabs"}"#] {
            assert_eq!(parse(body.as_bytes()), None, "{body}");
        }
    }
}
