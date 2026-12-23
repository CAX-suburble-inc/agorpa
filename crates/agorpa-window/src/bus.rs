//! Talks to agorpad over D-Bus. The window reads and asks; agorpad decides.

use std::collections::HashMap;
use zbus::OwnedVariant as OwnedValue;
use zbus::Proxy;

const NAME: &str = "org.cax.Agorpa1";
const PATH: &str = "/org/cax/Agorpa1";

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub name: String,
    pub processes: u32,
    pub ram_mb: u64,
    pub swap_mb: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub kind: String,
    pub key: String,
    pub name: String,
    pub level: String,
    pub shipped: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Event {
    pub time: i64,
    pub action: String,
    pub kind: String,
    pub name: String,
    pub mb: u32,
    pub outcome: String,
}

/// Something idle that could rest now.
#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub kind: String,
    pub key: String,
    pub name: String,
    pub idle_min: u32,
    pub mb: u32,
}

/// Everything one look at the service returns.
#[derive(Clone, Debug, Default)]
pub struct Fetched {
    pub version: String,
    pub total_mb: u64,
    pub available_mb: u64,
    pub level: String,
    pub acting: bool,
    pub processes: Vec<Process>,
    pub rules: Vec<Rule>,
    pub events: Vec<Event>,
    pub settings: HashMap<String, u32>,
    pub desktop_helper: bool,
    pub chrome_host: bool,
    pub candidates: Vec<Candidate>,
    /// Services AGORPA stopped that are not running now: (unit, plain name).
    pub stopped: Vec<(String, String)>,
    /// Apps with a window open: (app ID, plain name).
    pub apps: Vec<(String, String)>,
    /// Focus mode: (on, task, minutes left, items waiting, how the last one ended).
    pub focus: (bool, String, u32, u32, String),
}

pub struct Client {
    proxy: Proxy<'static>,
}

impl Client {
    pub async fn connect() -> zbus::Result<Client> {
        let connection = agorpa_link::connect().await?;
        let proxy = Proxy::new(&connection, NAME, PATH, NAME).await?;
        Ok(Client { proxy })
    }

    /// None when the service does not answer: it is off, or still starting.
    pub async fn fetch(&self) -> Option<Fetched> {
        let status: HashMap<String, OwnedValue> = self.proxy.call("GetStatus", &()).await.ok()?;
        let number = |key: &str| status.get(key).and_then(|v| u64::try_from(v).ok());
        let text = |key: &str| {
            status
                .get(key)
                .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
                .unwrap_or_default()
        };
        let processes: Vec<(String, u32, u64, u64)> = self
            .proxy
            .call("GetProcesses", &())
            .await
            .unwrap_or_default();
        let rules: Vec<(String, String, String, String, bool)> =
            self.proxy.call("GetRules", &()).await.unwrap_or_default();
        let events: Vec<(i64, String, String, String, u32, String)> = self
            .proxy
            .call("GetActivity", &())
            .await
            .unwrap_or_default();
        let (desktop_helper, chrome_host): (bool, bool) =
            self.proxy.call("GetHelpers", &()).await.unwrap_or_default();
        let candidates: Vec<(String, String, String, u32, u32)> = self
            .proxy
            .call("GetCandidates", &())
            .await
            .unwrap_or_default();
        let stopped: Vec<(String, String)> = self
            .proxy
            .call("GetStoppedServices", &())
            .await
            .unwrap_or_default();
        let apps: Vec<(String, String)> = self
            .proxy
            .call("GetWindowApps", &())
            .await
            .unwrap_or_default();
        let focus: (bool, String, u32, u32, String) =
            self.proxy.call("GetFocus", &()).await.unwrap_or_default();
        Some(Fetched {
            stopped,
            apps,
            focus,
            candidates: candidates
                .into_iter()
                .map(|(kind, key, name, idle_min, mb)| Candidate {
                    kind,
                    key,
                    name,
                    idle_min,
                    mb,
                })
                .collect(),
            version: text("version"),
            total_mb: number("total_mb").unwrap_or(0),
            available_mb: number("available_mb").unwrap_or(0),
            level: text("level"),
            acting: status
                .get("acting")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false),
            processes: processes
                .into_iter()
                .map(|(name, processes, ram_mb, swap_mb)| Process {
                    name,
                    processes,
                    ram_mb,
                    swap_mb,
                })
                .collect(),
            rules: rules
                .into_iter()
                .map(|(kind, key, name, level, shipped)| Rule {
                    kind,
                    key,
                    name,
                    level,
                    shipped,
                })
                .collect(),
            events: events
                .into_iter()
                .map(|(time, action, kind, name, mb, outcome)| Event {
                    time,
                    action,
                    kind,
                    name,
                    mb,
                    outcome,
                })
                .collect(),
            settings: self
                .proxy
                .call("GetSettings", &())
                .await
                .unwrap_or_default(),
            desktop_helper,
            chrome_host,
        })
    }

    pub async fn set_rule(&self, kind: &str, key: &str, level: &str) -> zbus::Result<()> {
        self.proxy.call("SetRule", &(kind, key, level)).await
    }

    pub async fn rest(&self, kind: &str, key: &str) -> zbus::Result<()> {
        self.proxy.call("Rest", &(kind, key)).await
    }

    /// "Make room now": the service asks about what can be freed and says what it found.
    pub async fn make_room(&self) -> zbus::Result<String> {
        self.proxy.call("MakeRoom", &()).await
    }

    /// Starts focus mode for the app `task`, resting the listed (kind, key) items.
    pub async fn start_focus(
        &self,
        task: &str,
        items: Vec<(String, String)>,
        minutes: u32,
    ) -> zbus::Result<()> {
        self.proxy.call("StartFocus", &(task, items, minutes)).await
    }

    pub async fn end_focus(&self) -> zbus::Result<()> {
        self.proxy.call("EndFocus", &()).await
    }

    /// Starts again a service AGORPA stopped.
    pub async fn start_unit(&self, unit: &str) -> zbus::Result<()> {
        self.proxy.call("StartService", &(unit,)).await
    }

    pub async fn reset_rules(&self) -> zbus::Result<()> {
        self.proxy.call("ResetRules", &()).await
    }

    pub async fn clear_activity(&self) -> zbus::Result<()> {
        self.proxy.call("ClearActivity", &()).await
    }

    pub async fn set_setting(&self, name: &str, value: u32) -> zbus::Result<()> {
        self.proxy.call("SetSetting", &(name, value)).await
    }
}
