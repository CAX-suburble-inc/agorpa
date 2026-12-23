//! The service's answers over D-Bus. Only the four read-only calls; the service checks that
//! the caller is the same user.

use crate::protocol::{Backend, Event, Program, Rule, Status};
use std::collections::HashMap;
use zbus::OwnedVariant as OwnedValue;
use zbus::Proxy;

const NAME: &str = "org.cax.Agorpa1";
const PATH: &str = "/org/cax/Agorpa1";

pub struct Bus {
    runtime: tokio::runtime::Runtime,
}

impl Bus {
    pub fn new() -> std::io::Result<Bus> {
        Ok(Bus {
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
        })
    }

    /// One call on a fresh connection: the service may start or stop between questions.
    fn ask<T>(
        &self,
        work: impl AsyncFnOnce(Proxy<'static>) -> zbus::Result<T>,
    ) -> Result<T, String> {
        self.runtime
            .block_on(async {
                let connection = agorpa_link::connect().await?;
                let proxy = Proxy::new(&connection, NAME, PATH, NAME).await?;
                work(proxy).await
            })
            .map_err(|_| "AGORPA is not running, or does not answer.".to_owned())
    }
}

impl Backend for Bus {
    fn status(&self) -> Result<Status, String> {
        self.ask(async |proxy| {
            let status: HashMap<String, OwnedValue> = proxy.call("GetStatus", &()).await?;
            let number = |key: &str| {
                status
                    .get(key)
                    .and_then(|v| u64::try_from(v).ok())
                    .unwrap_or(0)
            };
            let text = |key: &str| {
                status
                    .get(key)
                    .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                    .unwrap_or_default()
            };
            Ok(Status {
                version: text("version"),
                total_mb: number("total_mb"),
                available_mb: number("available_mb"),
                level: text("level"),
                acting: status
                    .get("acting")
                    .and_then(|v| bool::try_from(v).ok())
                    .unwrap_or(false),
            })
        })
    }

    fn programs(&self) -> Result<Vec<Program>, String> {
        self.ask(async |proxy| {
            let rows: Vec<(String, u32, u64, u64)> = proxy.call("GetProcesses", &()).await?;
            Ok(rows
                .into_iter()
                .map(|(name, processes, ram_mb, swap_mb)| Program {
                    name,
                    processes,
                    ram_mb,
                    swap_mb,
                })
                .collect())
        })
    }

    fn activity(&self) -> Result<Vec<Event>, String> {
        self.ask(async |proxy| {
            let rows: Vec<(i64, String, String, String, u32, String)> =
                proxy.call("GetActivity", &()).await?;
            Ok(rows
                .into_iter()
                .map(|(time, action, kind, name, mb, outcome)| Event {
                    time,
                    action,
                    kind,
                    name,
                    mb,
                    outcome,
                })
                .collect())
        })
    }

    fn rules(&self) -> Result<Vec<Rule>, String> {
        self.ask(async |proxy| {
            let rows: Vec<(String, String, String, String, bool)> =
                proxy.call("GetRules", &()).await?;
            Ok(rows
                .into_iter()
                .map(|(kind, _key, name, level, _shipped)| Rule { kind, name, level })
                .collect())
        })
    }
}
