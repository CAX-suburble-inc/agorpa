#![cfg(unix)] // needs dbus-daemon
//! The host against a stand-in `agorpad` on a private bus, with this test as Chrome.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, connection::Builder};

const HOST: &str = env!("CARGO_BIN_EXE_agorpa-chrome-host");
const ID: &str = include_str!("../../../chrome-helper/extension.id");
const NAME: &str = "org.cax.Agorpa1";
const PATH: &str = "/org/cax/Agorpa1";

/// Stops only the bus this test started, politely.
struct Bus(Child, String);

impl Bus {
    fn start() -> Bus {
        let mut child = Command::new("dbus-daemon")
            .args(["--session", "--print-address", "--nofork"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        Bus(child, address.trim().to_owned())
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.0.id().to_string()).status();
        let _ = self.0.wait();
    }
}

/// What the stand-in was told: the method, its arguments, and who called.
struct Fake(UnboundedSender<(String, String)>);

#[zbus::interface(name = "org.cax.Agorpa1")]
impl Fake {
    fn chrome_hello(&self, #[zbus(header)] header: Header<'_>) {
        let sender = header.sender().unwrap().to_string();
        self.0.send(("hello".into(), sender)).unwrap();
    }

    fn report_tabs(&self, tabs: Vec<(i64, String, bool, bool, bool, u64)>) {
        self.0.send(("tabs".into(), format!("{tabs:?}"))).unwrap();
    }

    fn tab_replaced(&self, old: i64, new: i64) {
        self.0
            .send(("replaced".into(), format!("{old} {new}")))
            .unwrap();
    }

    fn tab_result(&self, id: i64, outcome: String) {
        self.0
            .send(("result".into(), format!("{id} {outcome}")))
            .unwrap();
    }
}

async fn next<T>(from: &mut UnboundedReceiver<T>) -> T {
    timeout(Duration::from_secs(10), from.recv())
        .await
        .expect("nothing arrived in 10 s")
        .expect("closed")
}

fn start_host(bus: &str, origin: &str) -> Child {
    Command::new(HOST)
        .arg(origin)
        .env("DBUS_SESSION_BUS_ADDRESS", bus)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// The host's messages to Chrome, as they come.
fn read_frames(host: &mut Child) -> UnboundedReceiver<Value> {
    let mut out = host.stdout.take().unwrap();
    let (send, receive) = unbounded_channel();
    std::thread::spawn(move || {
        let mut length = [0u8; 4];
        while out.read_exact(&mut length).is_ok() {
            let mut body = vec![0; u32::from_ne_bytes(length) as usize];
            out.read_exact(&mut body).unwrap();
            let _ = send.send(serde_json::from_slice(&body).unwrap());
        }
    });
    receive
}

fn say(host: &mut Child, message: Value) {
    let bytes = message.to_string().into_bytes();
    let input = host.stdin.as_mut().unwrap();
    input
        .write_all(&(bytes.len() as u32).to_ne_bytes())
        .unwrap();
    input.write_all(&bytes).unwrap();
}

#[test]
fn another_extension_cannot_start_it() {
    let status = Command::new(HOST)
        .arg("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/")
        .status()
        .unwrap();
    assert!(!status.success());
}

#[tokio::test]
async fn passes_messages_and_obeys_only_agorpad() {
    let bus = Bus::start();
    let mut host = start_host(&bus.1, &format!("chrome-extension://{}/", ID.trim()));
    let mut frames = read_frames(&mut host);
    let list = json!({ "cmd": "list" });
    // With nobody there it still asks Chrome for the list, and stays.
    assert_eq!(next(&mut frames).await, list);

    let (send, mut calls) = unbounded_channel();
    let agorpad: Connection = Builder::address(bus.1.as_str())
        .serve_at(PATH, Fake(send))
        .name(NAME)
        .build()
        .await
        .unwrap();
    let (method, host_name) = next(&mut calls).await;
    assert_eq!(method, "hello");
    assert_eq!(next(&mut frames).await, list);

    say(
        &mut host,
        json!({ "type": "tabs", "tabs": [{
            "id": 7, "domain": "example.com", "active": false, "audible": true,
            "discarded": false, "lastAccessed": 5.5, "title": "SECRETMARK",
        }]}),
    );
    assert_eq!(
        next(&mut calls).await,
        (
            "tabs".into(),
            r#"[(7, "example.com", false, true, false, 5)]"#.into()
        )
    );
    say(
        &mut host,
        json!({ "type": "replaced", "oldId": 7, "newId": 9 }),
    );
    assert_eq!(next(&mut calls).await, ("replaced".into(), "7 9".into()));
    say(
        &mut host,
        json!({ "type": "result", "id": 7, "outcome": "slept" }),
    );
    assert_eq!(next(&mut calls).await, ("result".into(), "7 slept".into()));

    // Another program sends the same signal straight to the host: it must be ignored,
    // so the next thing Chrome hears is agorpad's own command.
    let forger = Builder::address(bus.1.as_str()).build().await.unwrap();
    forger
        .emit_signal(
            Some(host_name.as_str()),
            PATH,
            NAME,
            "SleepTab",
            &(1i64, "evil.example"),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let emitter = SignalEmitter::new(&agorpad, PATH)
        .unwrap()
        .set_destination(host_name.as_str().try_into().unwrap());
    emitter
        .emit(NAME, "SleepTab", &(9i64, "example.com"))
        .await
        .unwrap();
    assert_eq!(
        next(&mut frames).await,
        json!({ "cmd": "sleep", "id": 9, "domain": "example.com" })
    );

    // Chrome closing our input is how we are stopped.
    drop(host.stdin.take());
    assert!(host.wait().unwrap().success());
}
