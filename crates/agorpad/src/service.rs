//! The background service: runs the engine on a schedule, answers D-Bus calls from
//! the same user, and tells systemd it is alive only while scans finish.
//!
//! Anyone running as the same user may read. Only GNOME Shell may report as the
//! desktop helper, and only AGORPA's Chrome host may report tabs. No method acts on
//! anything: commands go out as signals to a helper or host, and nothing here decides
//! to send one yet (test builds can).

use crate::engine::{Engine, Group, Report, changed};
use crate::helper::{ANSWERS, Command, Helper, OUTCOMES, Said};
use crate::hooks;
use crate::manage::{self, SETTING_NAMES, UserSettings};
use crate::platform::start_time;
use crate::platform::{Paths, launcher_name};
use crate::store::{
    self, Kind as StoreKind, Level as RuleLevel, Store, Target as RuleTarget, data_dir,
};
use crate::tabs::{TAB_OUTCOMES, TabRow, Tabs};
use crate::trial::Watcher;
use agorpa_core::helper::Level;
use std::collections::HashMap;
use std::io;
#[cfg(unix)]
use std::os::linux::net::SocketAddrExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use zbus::Variant;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, fdo, message::Header};

const NAME: &str = "org.cax.Agorpa1";
pub(crate) const PATH: &str = "/org/cax/Agorpa1";
const SHELL: &str = "org.gnome.Shell";
const API: u32 = 1;

/// Without a finished scan this recently, systemd hears nothing and restarts us.
const SCAN_MUST_BE: Duration = Duration::from_secs(30);
const PING_EVERY: Duration = Duration::from_secs(3);

/// What D-Bus answers from: the last finished scan.
struct Latest {
    report: Option<Report>,
    finished: Instant,
    interval: Duration,
    level: Level,
}

type Shared = Arc<Mutex<Latest>>;
pub(crate) type SharedHelper = Arc<Mutex<Helper>>;
pub(crate) type SharedTabs = Arc<Mutex<Tabs>>;

pub(crate) fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while holding it, and stale figures beat a dead service.
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

fn may_ping(scan_age: Duration) -> bool {
    scan_age < SCAN_MUST_BE
}

/// The helper must be GNOME Shell itself: the owner of its bus name, running the
/// system's own program. This stops ordinary programs, not malware running as the
/// user, which could add a GNOME extension.
fn is_shell(sender: &str, shell_owner: &str, exe: &Path, expected: &Path) -> fdo::Result<()> {
    if sender == shell_owner && exe == expected {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(
            "only GNOME Shell may report as the helper".into(),
        ))
    }
}

/// Whether `exe` is AGORPA's own `name` program, installed beside this one.
fn is_sibling(exe: &Path, ours: &Path, name: &str) -> bool {
    let wanted = ours.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    // Windows file names ignore case.
    #[cfg(windows)]
    return exe.to_string_lossy().to_lowercase() == wanted.to_string_lossy().to_lowercase();
    #[cfg(unix)]
    return exe == wanted;
}

/// The Chrome host must be the program installed beside this one. As with the desktop
/// helper, this stops ordinary programs, not malware running as the user.
fn is_host(exe: &Path, ours: &Path) -> fdo::Result<()> {
    if is_sibling(exe, ours, "agorpa-chrome-host") {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(
            "only AGORPA's Chrome host may report tabs".into(),
        ))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn same_user(caller: u32, ours: u32) -> fdo::Result<()> {
    if caller == ours {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(
            "only the user running AGORPA may ask".into(),
        ))
    }
}

/// Windows: the account behind the connection (read by Windows from the socket's other
/// end) must be the one running the service. zbus itself does NOT check this (it only
/// compares what the client claims with what Windows says, see docs/wp13-security.md), so
/// every method asks here. A caller whose account cannot be read is refused.
#[cfg(windows)]
pub(crate) async fn check_user(
    _header: &Header<'_>,
    connection: &Connection,
    _uid: u32,
) -> fdo::Result<()> {
    from_our_account(connection).await
}

#[cfg(windows)]
async fn from_our_account(connection: &Connection) -> fdo::Result<()> {
    let denied = || fdo::Error::AccessDenied("only the user running AGORPA may ask".into());
    let creds = connection.peer_creds().await.map_err(|_| denied())?;
    let ours = crate::winacl::own_sid().map_err(|e| fdo::Error::Failed(e.to_string()))?;
    if crate::winacl::same_account(creds.windows_sid().map(String::as_str), &ours) {
        Ok(())
    } else {
        Err(denied())
    }
}

/// Asks the bus who is calling, and refuses other users.
#[cfg(unix)]
pub(crate) async fn check_user(
    header: &Header<'_>,
    connection: &Connection,
    uid: u32,
) -> fdo::Result<()> {
    let sender = header
        .sender()
        .ok_or_else(|| fdo::Error::AccessDenied("caller unknown".into()))?;
    let caller = fdo::DBusProxy::new(connection)
        .await?
        .get_connection_unix_user(sender.to_owned().into())
        .await?;
    same_user(caller, uid)
}

pub(crate) struct Api {
    latest: Shared,
    helper: SharedHelper,
    tabs: SharedTabs,
    uid: u32,
}

impl Api {
    /// Every read method starts with this.
    async fn check(&self, header: &Header<'_>, connection: &Connection) -> fdo::Result<()> {
        check_user(header, connection, self.uid).await
    }

    /// Windows: only AGORPA's own tray program (which shows the cards) may speak as the
    /// helper. Windows and focus are read inside the service (`winhelper`).
    #[cfg(windows)]
    async fn check_helper(&self, header: &Header<'_>, connection: &Connection) -> fdo::Result<()> {
        self.check(header, connection).await?;
        let pid = connection
            .peer_creds()
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?
            .process_id()
            .ok_or_else(|| fdo::Error::AccessDenied("caller unknown".into()))?;
        let exe = crate::platform::exe_path(pid).unwrap_or_default();
        let ours = std::env::current_exe().unwrap_or_default();
        if is_sibling(&exe, &ours, "agorpa-tray") {
            Ok(())
        } else {
            Err(fdo::Error::AccessDenied(
                "only AGORPA's tray program may speak as the helper".into(),
            ))
        }
    }

    /// Every helper method starts with this. Remembers who the helper is.
    #[cfg(unix)]
    async fn check_helper(&self, header: &Header<'_>, connection: &Connection) -> fdo::Result<()> {
        self.check(header, connection).await?;
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("caller unknown".into()))?;
        let bus = fdo::DBusProxy::new(connection).await?;
        // Nobody owning the name means nobody is GNOME Shell.
        let owner = bus
            .get_name_owner(SHELL.try_into()?)
            .await
            .map_or_else(|_| String::new(), |o| o.to_string());
        let pid = bus
            .get_connection_unix_process_id(sender.to_owned().into())
            .await?;
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
        is_shell(sender.as_str(), &owner, &exe, &hooks::shell_exe())?;
        lock(&self.helper).seen(sender.as_str());
        Ok(())
    }

    /// Windows: only AGORPA's own host program passes; its identity here is its process.
    #[cfg(windows)]
    async fn check_host(
        &self,
        header: &Header<'_>,
        connection: &Connection,
    ) -> fdo::Result<String> {
        self.check(header, connection).await?;
        let pid = connection
            .peer_creds()
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?
            .process_id()
            .ok_or_else(|| fdo::Error::AccessDenied("caller unknown".into()))?;
        let exe = crate::platform::exe_path(pid).unwrap_or_default();
        let ours = std::env::current_exe().unwrap_or_else(|_| PathBuf::new());
        is_host(&exe, &ours)?;
        Ok(format!("pid:{pid}"))
    }

    /// Every Chrome host method starts with this. Gives the host's bus name.
    #[cfg(unix)]
    async fn check_host(
        &self,
        header: &Header<'_>,
        connection: &Connection,
    ) -> fdo::Result<String> {
        self.check(header, connection).await?;
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::AccessDenied("caller unknown".into()))?;
        let pid = fdo::DBusProxy::new(connection)
            .await?
            .get_connection_unix_process_id(sender.to_owned().into())
            .await?;
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
        let ours = std::env::current_exe().unwrap_or_else(|_| PathBuf::new());
        is_host(&exe, &ours)?;
        Ok(sender.to_string())
    }
}

/// The service's tokio runtime. On Windows zbus runs the method handlers on its own
/// executor, where tokio's blocking pool and timers are not available, so handlers reach the
/// runtime through this handle (a JoinHandle can be awaited from any executor).
static RUNTIME: std::sync::OnceLock<tokio::runtime::Handle> = std::sync::OnceLock::new();

fn runtime() -> tokio::runtime::Handle {
    RUNTIME
        .get()
        .cloned()
        .unwrap_or_else(tokio::runtime::Handle::current)
}

/// Runs `work` on the database in a thread of its own, as the command line does: its own
/// connection, because the scan owns the service's. Every window call goes through here.
async fn with_store<T: Send + 'static>(
    work: impl FnOnce(&mut Store, i64) -> Result<T, store::Error> + Send + 'static,
) -> fdo::Result<T> {
    let failed = |why: String| fdo::Error::Failed(why);
    runtime()
        .spawn_blocking(move || {
            let folder =
                data_dir().ok_or_else(|| failed("no home folder, so no database".into()))?;
            let now = crate::engine::now();
            let (mut store, _) = Store::open(&folder, now).map_err(|e| failed(e.to_string()))?;
            work(&mut store, now).map_err(|e| failed(e.to_string()))
        })
        .await
        .map_err(|e| failed(format!("database task failed: {e}")))?
}

async fn stopped_now() -> fdo::Result<Vec<String>> {
    let reader = crate::services::Reader::system();
    with_store(move |store, _| {
        manage::stopped_services(store, |unit| {
            reader.as_ref().is_some_and(|r| r.running(unit))
        })
    })
    .await
}

fn kind_and_level(kind: &str, level: Option<&str>) -> fdo::Result<(StoreKind, Option<RuleLevel>)> {
    let bad = |what: &str| fdo::Error::InvalidArgs(format!("not a known {what}"));
    let kind = StoreKind::from_word(kind).ok_or_else(|| bad("kind"))?;
    let level = match level {
        Some(word) => Some(RuleLevel::from_word(word).ok_or_else(|| bad("level"))?),
        None => None,
    };
    Ok((kind, level))
}

/// The name to show: an app's launcher name, else what it is called inside.
pub(crate) fn plain(kind: StoreKind, key: &str) -> String {
    match kind {
        StoreKind::App => launcher_name(&Paths::system(), key).unwrap_or_else(|| key.to_owned()),
        StoreKind::Site => key.to_owned(),
        StoreKind::Service => key.strip_suffix(".service").unwrap_or(key).to_owned(),
    }
}

/// Most lines the Activity screen is given.
const MOST_ACTIVITY: usize = 500;

fn process_start(pid: u32) -> Option<u64> {
    start_time(Path::new("/proc"), pid)
}

fn not_ready() -> fdo::Error {
    fdo::Error::Failed("the first scan has not finished".into())
}

#[zbus::interface(name = "org.cax.Agorpa1")]
impl Api {
    /// Memory and pressure figures, by name. Sizes are in MB.
    async fn get_status(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<HashMap<&'static str, Variant<'static>>> {
        self.check(&header, connection).await?;
        let acting = lock(&self.helper).acting;
        let latest = lock(&self.latest);
        let report = latest.report.as_ref().ok_or_else(not_ready)?;
        let mb = |bytes: u64| Variant::from(bytes / (1024 * 1024));
        let s = &report.snapshot;
        let mut status = HashMap::from([
            ("version", Variant::from(agorpa_core::VERSION)),
            ("api", Variant::from(API)),
            ("used_percent", Variant::from(s.used_percent())),
            ("total_mb", mb(s.total)),
            ("available_mb", mb(s.available)),
            ("swap_used_mb", mb(s.swap_used)),
            ("swap_total_mb", mb(s.swap_total)),
            (
                "under_pressure",
                Variant::from(report.reading.under_pressure),
            ),
            ("level", Variant::from(latest.level.as_str())),
            ("acting", Variant::from(acting)),
            ("interval_seconds", Variant::from(latest.interval.as_secs())),
            (
                "scan_age_seconds",
                Variant::from(latest.finished.elapsed().as_secs()),
            ),
        ]);
        if let Some(psi) = s.psi_some_avg10 {
            status.insert("psi_some_avg10", Variant::from(f64::from(psi)));
        }
        if let Some(full) = report.reading.time_until_full {
            status.insert("seconds_until_full", Variant::from(full.as_secs()));
        }
        Ok(status)
    }

    /// (plain name, processes, RAM MB, swap MB), biggest first.
    async fn get_processes(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(String, u32, u64, u64)>> {
        self.check(&header, connection).await?;
        let latest = lock(&self.latest);
        let report = latest.report.as_ref().ok_or_else(not_ready)?;
        Ok(report
            .groups
            .iter()
            .map(|g| {
                (
                    g.name.clone(),
                    g.processes,
                    g.ram / (1024 * 1024),
                    g.swap / (1024 * 1024),
                )
            })
            .collect())
    }

    // The window's side: settings, rules and the log. Any process of the same user may
    // ask, like the reads above; every value is checked in `manage`, not here.

    /// (kind, key, plain name, level, on the shipped never-sleep list), by kind and name.
    async fn get_rules(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(String, String, String, String, bool)>> {
        self.check(&header, connection).await?;
        let rows = with_store(|store, now| manage::rule_rows(store, now)).await?;
        Ok(rows
            .into_iter()
            .map(|r| {
                (
                    r.target.kind.word().to_owned(),
                    r.target.key.clone(),
                    plain(r.target.kind, &r.target.key),
                    r.level.word().to_owned(),
                    r.shipped,
                )
            })
            .collect())
    }

    /// Moves an app or site to "never", "ask" or "notify".
    async fn set_rule(
        &self,
        kind: &str,
        key: &str,
        level: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        let (kind, level) = kind_and_level(kind, Some(level))?;
        let (key, level) = (key.to_owned(), level.unwrap_or(RuleLevel::Ask));
        with_store(move |store, now| manage::move_rule(store, RuleTarget { kind, key }, level, now))
            .await
    }

    async fn reset_rules(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        with_store(|store, _| manage::reset_rules(store)).await
    }

    /// Newest first: (time, action, kind, plain name, MB freed, outcome).
    async fn get_activity(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(i64, String, String, String, u32, String)>> {
        self.check(&header, connection).await?;
        let rows = with_store(|store, _| manage::recent_activity(store, MOST_ACTIVITY)).await?;
        Ok(rows
            .into_iter()
            .map(|a| {
                (
                    a.time,
                    a.action.word().to_owned(),
                    a.target.kind.word().to_owned(),
                    plain(a.target.kind, &a.target.key),
                    a.mb_freed,
                    a.outcome.word().to_owned(),
                )
            })
            .collect())
    }

    /// Services AGORPA stopped and that are not running now: (unit, plain name).
    async fn get_stopped_services(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(String, String)>> {
        self.check(&header, connection).await?;
        let units = stopped_now().await?;
        Ok(units
            .into_iter()
            .map(|u| {
                let name = plain(StoreKind::Service, &u);
                (u, name)
            })
            .collect())
    }

    /// Starts again a service AGORPA stopped. Nothing else can be started this way.
    async fn start_service(
        &self,
        unit: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        if !stopped_now().await?.iter().any(|u| u == unit) {
            return Err(fdo::Error::InvalidArgs(
                "AGORPA did not stop that service".into(),
            ));
        }
        let unit = unit.to_owned();
        let started = runtime()
            .spawn_blocking(move || {
                std::process::Command::new("systemctl")
                    .args(["--user", "start", "--no-block", "--", &unit])
                    .status()
                    .is_ok_and(|s| s.success())
            })
            .await
            .unwrap_or(false);
        if started {
            Ok(())
        } else {
            Err(fdo::Error::Failed(
                "the service could not be started".into(),
            ))
        }
    }

    async fn clear_activity(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        with_store(|store, _| store.clear_activity()).await
    }

    /// idle_app_min, idle_tab_min, notice_seconds and act_at_percent, by name.
    async fn get_settings(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<HashMap<String, u32>> {
        self.check(&header, connection).await?;
        let now = with_store(|store, _| Ok(UserSettings::load(store))).await?;
        Ok(SETTING_NAMES
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), now.get(name)?)))
            .collect())
    }

    /// Takes effect within about 30 s.
    async fn set_setting(
        &self,
        name: &str,
        value: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        let name = name.to_owned();
        with_store(move |store, _| UserSettings::save(store, &name, value)).await
    }

    /// Whether (the desktop helper, the Chrome host) is connected now.
    async fn get_helpers(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<(bool, bool)> {
        self.check(&header, connection).await?;
        Ok((
            lock(&self.helper).name().is_some(),
            !lock(&self.tabs).hosts().is_empty(),
        ))
    }

    /// What could rest now: (kind, key, plain name, idle minutes, MB). Asking also makes
    /// the scan work the list out for the next few seconds, so the first answer may be empty.
    async fn get_candidates(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(String, String, String, u32, u32)>> {
        self.check(&header, connection).await?;
        let found = lock(&self.helper).want_candidates();
        Ok(found
            .into_iter()
            .map(|c| {
                let kind = if c.tab {
                    StoreKind::Site
                } else {
                    StoreKind::App
                };
                (
                    kind.word().to_owned(),
                    c.key.clone(),
                    plain(kind, &c.key),
                    c.idle_min,
                    c.ram_mb,
                )
            })
            .collect())
    }

    /// The user's own yes to resting one of `get_candidates`. Skips the ask card; the
    /// recheck, the polite close, the unsaved-work guard and the brakes all still apply.
    /// Only while acting is on, like every other close.
    async fn rest(
        &self,
        kind: &str,
        key: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        let (kind, _) = kind_and_level(kind, None)?;
        // A service is only ever stopped by its own ask card, never by a click on Rest.
        if kind == StoreKind::Service || key.is_empty() || key.len() > 100 {
            return Err(fdo::Error::InvalidArgs("not a known app or site".into()));
        }
        let mut helper = lock(&self.helper);
        if !helper.acting {
            return Err(fdo::Error::Failed("acting is off".into()));
        }
        helper.request_rest(kind == StoreKind::Site, key.to_owned());
        Ok(())
    }

    /// "Make room now": asks about what can be freed right now, the biggest few, one ask
    /// card at a time. Returns, in plain words, what was found. Only while acting is on.
    async fn make_room(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<String> {
        self.check(&header, connection).await?;
        {
            let mut helper = lock(&self.helper);
            if !helper.acting {
                return Ok("Acting is off. Turn it on in the top-bar menu first.".into());
            }
            helper.request_make_room();
        }
        // The next scan answers; a few seconds at most.
        for _ in 0..50 {
            let _ = runtime()
                .spawn(tokio::time::sleep(std::time::Duration::from_millis(200)))
                .await;
            if let Some(note) = lock(&self.helper).room_note() {
                return Ok(note);
            }
        }
        Ok("It is still working it out; watch for a card.".into())
    }

    /// Apps with a window open now, for picking the app a focus session is for:
    /// (app ID, plain name), by name.
    async fn get_window_apps(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<Vec<(String, String)>> {
        self.check(&header, connection).await?;
        let mut apps: Vec<(String, String)> = lock(&self.helper)
            .windows()
            .into_iter()
            .map(|(_, _, app)| app)
            .filter(|app| !app.is_empty())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|app| (plain(StoreKind::App, &app), app))
            .map(|(name, app)| (app, name))
            .collect();
        apps.sort_by_key(|(_, name)| name.to_lowercase());
        Ok(apps)
    }

    /// Starts focus mode: the task's app ID, what may rest ((kind, key) from `get_candidates`)
    /// and a timer in minutes (0 for none). The user's yes for exactly that list.
    async fn start_focus(
        &self,
        task: &str,
        items: Vec<(String, String)>,
        minutes: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        if task.is_empty() || task.len() > 100 || items.len() > crate::focus::MOST_ITEMS {
            return Err(fdo::Error::InvalidArgs("not a known app".into()));
        }
        let mut list = Vec::new();
        for (kind, key) in items {
            let (kind, _) = kind_and_level(&kind, None)?;
            if kind == StoreKind::Service || key.is_empty() || key.len() > 100 {
                return Err(fdo::Error::InvalidArgs("not a known app or site".into()));
            }
            list.push((kind == StoreKind::Site, key));
        }
        let mut helper = lock(&self.helper);
        if !helper.acting {
            return Err(fdo::Error::Failed("acting is off".into()));
        }
        helper.request_focus(crate::focus::Request {
            task: task.to_owned(),
            items: list,
            minutes,
        });
        Ok(())
    }

    async fn end_focus(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check(&header, connection).await?;
        lock(&self.helper).request_focus_end();
        Ok(())
    }

    /// (on, the task's name, minutes left (0 for no timer), items still waiting, how the last one ended).
    async fn get_focus(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<(bool, String, u32, u32, String)> {
        self.check(&header, connection).await?;
        let i = lock(&self.helper).focus_info();
        Ok((i.on, i.task, i.minutes_left, i.queued, i.summary))
    }

    // The desktop helper's side. Only GNOME Shell passes the check.

    async fn helper_hello(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await
    }

    /// The top-bar switch. Acting is off unless this (or `agorpad --act on`) turned it on.
    async fn set_acting(
        &self,
        on: bool,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        lock(&self.helper).request_acting(on);
        Ok(())
    }

    /// Windows: the tray program asks the service to stop (its Quit menu item, or the
    /// installer through the tray). The service leaves its main loop and removes its socket.
    #[cfg(windows)]
    async fn quit(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        QUIT.notify_one();
        Ok(())
    }

    async fn helper_gone(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        lock(&self.helper).gone();
        Ok(())
    }

    /// The window in front; zeros and "" for none. Never a title.
    async fn report_focus(
        &self,
        window: u64,
        pid: u32,
        app: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        let mut helper = lock(&self.helper);
        helper.set_focus(window, pid, app);
        let event = format!("focus {window} {pid} {}", helper.focus.app);
        helper.note(event);
        Ok(())
    }

    /// Every ordinary window: (window number, process ID, app ID).
    async fn report_windows(
        &self,
        windows: Vec<(u64, u32, String)>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        lock(&self.helper).set_windows(&windows, process_start);
        Ok(())
    }

    async fn close_result(
        &self,
        window: u64,
        outcome: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        if OUTCOMES.contains(&outcome) {
            let mut helper = lock(&self.helper);
            helper.note(format!("close {window} {outcome}"));
            helper.hear(Said::Close(window, outcome.to_owned()));
        }
        Ok(())
    }

    async fn card_answer(
        &self,
        card: u32,
        answer: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_helper(&header, connection).await?;
        if ANSWERS.contains(&answer) {
            let mut helper = lock(&self.helper);
            helper.note(format!("card {card} {answer}"));
            helper.hear(Said::Card(card, answer.to_owned()));
        }
        Ok(())
    }

    // The Chrome host's side. Only AGORPA's own host passes the check.

    async fn chrome_hello(
        &self,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let host = self.check_host(&header, connection).await?;
        lock(&self.tabs).hello(&host);
        Ok(())
    }

    /// Every tab: (ID, domain, active, playing audio, asleep, last used ms).
    async fn report_tabs(
        &self,
        tabs: Vec<TabRow>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let host = self.check_host(&header, connection).await?;
        lock(&self.tabs).report(&host, tabs, now_ms());
        Ok(())
    }

    async fn tab_replaced(
        &self,
        old: i64,
        new: i64,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        let host = self.check_host(&header, connection).await?;
        lock(&self.tabs).replaced(&host, old, new);
        Ok(())
    }

    async fn tab_result(
        &self,
        id: i64,
        outcome: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.check_host(&header, connection).await?;
        if TAB_OUTCOMES.contains(&outcome) {
            let mut helper = lock(&self.helper);
            helper.note(format!("tab {id} {outcome}"));
            helper.hear(Said::Tab(id, outcome.to_owned()));
        }
        Ok(())
    }

    // Commands to a helper or host, sent to it alone.

    #[zbus(signal)]
    pub(crate) async fn sleep_tab(
        emitter: &SignalEmitter<'_>,
        id: i64,
        domain: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(crate) async fn close_window(
        emitter: &SignalEmitter<'_>,
        window: u64,
        pid: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(crate) async fn show_notice(
        emitter: &SignalEmitter<'_>,
        card: u32,
        text: &str,
        seconds: u32,
        icon: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub(crate) async fn show_ask(
        emitter: &SignalEmitter<'_>,
        card: u32,
        text: &str,
        yes: &str,
        icon: &str,
    ) -> zbus::Result<()>;

    /// "calm", "full" or "critical".
    #[zbus(signal)]
    async fn level_changed(emitter: &SignalEmitter<'_>, level: &str) -> zbus::Result<()>;

    /// Pressure started or stopped.
    #[zbus(signal)]
    async fn status_changed(emitter: &SignalEmitter<'_>, under_pressure: bool) -> zbus::Result<()>;

    /// The process list changed. Ask for it with GetProcesses.
    #[zbus(signal)]
    async fn processes_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Set by the `Quit` method; the Windows service loop ends when it fires.
#[cfg(windows)]
static QUIT: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Stop requests: SIGTERM and SIGINT on Linux; Ctrl+C, console close, sign-out and shutdown on Windows.
#[cfg(unix)]
fn stop_signals() -> io::Result<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)> {
    use tokio::signal::unix::{SignalKind, signal};
    Ok((
        signal(SignalKind::terminate())?,
        signal(SignalKind::interrupt())?,
    ))
}

/// Console close, sign-out and shutdown all end the service the orderly way.
#[cfg(windows)]
struct Stops {
    close: tokio::signal::windows::CtrlClose,
    logoff: tokio::signal::windows::CtrlLogoff,
    shutdown: tokio::signal::windows::CtrlShutdown,
}

#[cfg(windows)]
impl Stops {
    async fn recv(&mut self) -> Option<()> {
        tokio::select! {
            v = self.close.recv() => v,
            v = self.logoff.recv() => v,
            v = self.shutdown.recv() => v,
        }
    }
}

#[cfg(windows)]
fn stop_signals() -> io::Result<(Stops, tokio::signal::windows::CtrlC)> {
    use tokio::signal::windows::{ctrl_c, ctrl_close, ctrl_logoff, ctrl_shutdown};
    let stops = Stops {
        close: ctrl_close()?,
        logoff: ctrl_logoff()?,
        shutdown: ctrl_shutdown()?,
    };
    Ok((stops, ctrl_c()?))
}

/// True when an error means the session bus itself is gone (logout), not a fault of ours.
/// The service then stops the same orderly way as on SIGTERM and exits 0.
#[cfg(unix)]
fn bus_lost(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::InputOutput(_) => true,
        zbus::Error::FDO(f) => fdo_lost(f),
        _ => false,
    }
}

#[cfg(unix)]
fn fdo_lost(e: &fdo::Error) -> bool {
    match e {
        fdo::Error::Disconnected(_) | fdo::Error::IOError(_) => true,
        fdo::Error::ZBus(z) => bus_lost(z),
        _ => false,
    }
}

/// Ends when the session bus stops answering. Checked every 2 s, so the wait is short.
#[cfg(unix)]
async fn bus_gone(bus: &fdo::DBusProxy<'_>) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if bus.get_id().await.is_err_and(|e| fdo_lost(&e)) {
            return;
        }
    }
}

/// sd_notify: one datagram to systemd. Silent when not run by systemd (and on Windows).
#[cfg(windows)]
fn notify(_message: &str) {}

#[cfg(unix)]
fn notify(message: &str) {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let send = || -> io::Result<()> {
        let path = path.as_encoded_bytes();
        let address = match path.strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => {
                SocketAddr::from_pathname(std::str::from_utf8(path).map_err(io::Error::other)?)?
            }
        };
        UnixDatagram::unbound()?.send_to_addr(message.as_bytes(), &address)?;
        Ok(())
    };
    if let Err(e) = send() {
        eprintln!("agorpad: could not reach systemd: {e}");
    }
}

/// What has been announced, so that a signal means something changed.
#[derive(Default)]
struct Told {
    under_pressure: bool,
    /// None until the first scan, which is always announced.
    level: Option<Level>,
    groups: Vec<Group>,
}

impl Told {
    /// (new pressure state if it flipped, new level if it moved, whether to announce
    /// the list). Called once a scan, so each signal fires at most once a scan.
    fn update(&mut self, report: &Report) -> (Option<bool>, Option<Level>, bool) {
        let pressure = report.reading.under_pressure;
        let flipped = (pressure != self.under_pressure).then_some(pressure);
        self.under_pressure = pressure;
        let level = self
            .level
            .unwrap_or_default()
            .next(report.snapshot.used_percent(), pressure);
        let moved = (self.level != Some(level)).then_some(level);
        self.level = Some(level);
        let list = changed(&self.groups, &report.groups);
        if list {
            self.groups = report.groups.clone();
        }
        (flipped, moved, list)
    }
}

/// Sends the helper what acting decided during the last scan, to it alone. With no
/// helper there is nobody to ask, and nothing is sent.
async fn send_commands(connection: &Connection, helper: &SharedHelper) -> zbus::Result<()> {
    let (name, commands) = {
        let mut helper = lock(helper);
        (helper.name().map(str::to_owned), helper.take_to_send())
    };
    for command in commands {
        // Each command goes to one program: the desktop helper, or one Chrome host.
        let to = match &command {
            Command::SleepTab { host, .. } => host.clone(),
            _ => match &name {
                Some(name) => name.clone(),
                None => continue,
            },
        };
        let Ok(to) = BusName::try_from(to) else {
            continue;
        };
        let to = SignalEmitter::new(connection, PATH)?.set_destination(to);
        match command {
            Command::Ask {
                card,
                text,
                yes,
                icon,
            } => Api::show_ask(&to, card, &text, &yes, &icon).await?,
            Command::Notice {
                card,
                text,
                seconds,
                icon,
            } => Api::show_notice(&to, card, &text, seconds, &icon).await?,
            Command::Close { window, pid } => Api::close_window(&to, window, pid).await?,
            Command::SleepTab { id, domain, .. } => Api::sleep_tab(&to, id, &domain).await?,
        }
    }
    Ok(())
}

#[cfg(unix)]
async fn serve(mut engine: Engine) -> Result<(), String> {
    let text = |e: zbus::Error| format!("D-Bus: {e}");
    let (mut terminate, mut interrupt) = stop_signals().map_err(|e| e.to_string())?;
    let forced = hooks::forced_interval();
    let latest: Shared = Arc::new(Mutex::new(Latest {
        report: None,
        finished: Instant::now(),
        interval: engine.interval(false, None),
        level: Level::default(),
    }));
    let helper = SharedHelper::default();
    let tabs = SharedTabs::default();
    #[cfg(unix)]
    let uid = std::fs::metadata("/proc/self")
        .map_err(|e| e.to_string())?
        .uid();
    // shortcut: the D-Bus caller check is Linux-only; the Windows pipe link checks the caller itself.
    #[cfg(windows)]
    let uid = 0;
    let api = Api {
        latest: latest.clone(),
        helper: helper.clone(),
        tabs: tabs.clone(),
        uid,
    };
    // Fails if another copy already owns the name. zbus would otherwise take it over.
    let connection = zbus::connection::Builder::session()
        .serve_at(PATH, api)
        .name(NAME)
        .replace_existing_names(false)
        .allow_name_replacements(false)
        .build()
        .await
        .map_err(text)?;
    let emitter = SignalEmitter::new(&connection, PATH).map_err(text)?;
    hooks::write_nonstop_if_asked();
    hooks::serve_test_api(&connection, helper.clone(), tabs.clone(), uid)
        .await
        .map_err(text)?;
    let bus = fdo::DBusProxy::new(&connection).await.map_err(text)?;

    let pinging = latest.clone();
    tokio::spawn(async move {
        let mut every = tokio::time::interval(PING_EVERY);
        loop {
            every.tick().await;
            let age = {
                let latest = lock(&pinging);
                latest.report.is_some().then(|| latest.finished.elapsed())
            };
            if age.is_some_and(may_ping) {
                notify("WATCHDOG=1");
            }
        }
    });

    let mut told = Told::default();
    let mut watcher = Watcher::new();
    let mut ready = false;
    loop {
        // Reading /proc can block, so it happens off this thread.
        let (shared, seen) = (helper.clone(), tabs.clone());
        let scan = tokio::task::spawn_blocking(move || {
            let report = engine.cycle();
            if let Ok(report) = &report {
                watcher.step(&mut engine, report, &shared, &seen);
            }
            (engine, watcher, report)
        });
        let report;
        tokio::select! {
            finished = scan => {
                let (back, watched, result) =
                    finished.map_err(|e| format!("scan failed: {e}"))?;
                (engine, watcher) = (back, watched);
                report = result.map_err(|e| format!("scan failed: {e}"))?;
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
        }

        // A host that exited or was stopped takes its tabs with it.
        let hosts = lock(&tabs).hosts();
        for host in hosts {
            let Ok(name) = BusName::try_from(host.as_str()) else {
                continue;
            };
            if matches!(bus.name_has_owner(name).await, Ok(false)) {
                lock(&tabs).gone(&host);
            }
        }

        let interval = forced.unwrap_or_else(|| {
            engine.interval(
                report.reading.under_pressure,
                report.reading.time_until_full,
            )
        });
        let (pressure, level, list) = told.update(&report);
        let used = report.snapshot.used_percent();
        {
            let mut latest = lock(&latest);
            latest.report = Some(report);
            latest.finished = Instant::now();
            latest.interval = interval;
            latest.level = told.level.unwrap_or_default();
        }
        let sent = async {
            if let Some(level) = level {
                Api::level_changed(&emitter, level.as_str()).await?;
            }
            if let Some(under) = pressure {
                let state = if under { "on" } else { "off" };
                eprintln!("agorpad: pressure {state}, {used:.0}% used");
                Api::status_changed(&emitter, under).await?;
            }
            if list {
                Api::processes_changed(&emitter).await?;
            }
            send_commands(&connection, &helper).await
        }
        .await;
        match sent {
            // The session ended under us: stop the orderly way, exit 0, no noise.
            Err(e) if bus_lost(&e) => break,
            other => other.map_err(text)?,
        }
        if !ready {
            ready = true;
            notify("READY=1\nWATCHDOG=1");
            eprintln!("agorpad: ready");
        }
        hooks::hang_if_asked("loop");

        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            () = bus_gone(&bus) => break,
        }
    }
    notify("STOPPING=1");
    eprintln!("agorpad: stopping");
    Ok(())
}

/// Windows: the same service loop, but the programs reach it over a socket in the user's
/// own folder (see `agorpa-link`) instead of the session bus, and the desktop helper's work
/// (windows, focus, polite close) is done here by `winhelper`. Cards are shown by the tray
/// program, which is one more client.
#[cfg(windows)]
async fn serve(mut engine: Engine) -> Result<(), String> {
    use crate::platform::WinOs;
    use crate::winhelper::WindowsHelper;

    let text = |e: zbus::Error| format!("link: {e}");
    let (mut terminate, mut interrupt) = stop_signals().map_err(|e| e.to_string())?;
    let forced = hooks::forced_interval();
    let latest: Shared = Arc::new(Mutex::new(Latest {
        report: None,
        finished: Instant::now(),
        interval: engine.interval(false, None),
        level: Level::default(),
    }));
    let helper = SharedHelper::default();
    let tabs = SharedTabs::default();
    let make_api = {
        let (latest, helper, tabs) = (latest.clone(), helper.clone(), tabs.clone());
        move || Api {
            latest: latest.clone(),
            helper: helper.clone(),
            tabs: tabs.clone(),
            uid: 0,
        }
    };

    // Everyone who is connected, to send them signals. A connection that fails is dropped.
    let live: Live = Arc::default();
    let _ = LIVE.set(live.clone());
    let path = agorpa_link::socket_path().ok_or("no local app data folder for the socket")?;
    let listener = bind_socket(&path)?;
    let accepted = live.clone();
    let api_for_new = make_api.clone();
    let (test_helper, test_tabs) = (helper.clone(), tabs.clone());
    tokio::spawn(async move {
        loop {
            let listening = listener.try_clone();
            let Ok(Ok((stream, _))) =
                tokio::task::spawn_blocking(move || listening?.accept()).await
            else {
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            };
            let api = api_for_new();
            let live = accepted.clone();
            let (test_helper, test_tabs) = (test_helper.clone(), test_tabs.clone());
            tokio::spawn(async move {
                let connecting = zbus::connection::Builder::unix_stream(stream)
                    .server(zbus::Guid::generate())
                    .p2p()
                    .serve_at(PATH, api)
                    .build();
                match connecting.await {
                    // Belt and braces: every method checks the account too.
                    Ok(connection) if from_our_account(&connection).await.is_err() => {
                        eprintln!("agorpad: a program of another account was refused");
                        let _ = connection.close().await;
                    }
                    Ok(connection) => {
                        // Test builds only: lets a test read tabs and send a host a command.
                        let _ = hooks::serve_test_api(&connection, test_helper, test_tabs, 0).await;
                        let pid = connection
                            .peer_creds()
                            .await
                            .ok()
                            .and_then(|c| c.process_id())
                            .unwrap_or(0);
                        let exe = crate::platform::exe_path(pid).unwrap_or_default();
                        let ours = std::env::current_exe().unwrap_or_default();
                        let tray = is_sibling(&exe, &ours, "agorpa-tray");
                        if tray {
                            eprintln!("agorpad: the tray connected"); // the lifecycle test waits for this
                        }
                        lock(&live).push(Peer {
                            connection,
                            pid,
                            tray,
                            host: is_sibling(&exe, &ours, "agorpa-chrome-host"),
                        });
                    }
                    Err(e) => eprintln!("agorpad: a program was refused: {e}"),
                }
            });
        }
    });

    let mut told = Told::default();
    let mut watcher = Watcher::new();
    let mut windows = WindowsHelper::new(Instant::now());
    let mut ready = false;
    loop {
        let (shared, seen) = (helper.clone(), tabs.clone());
        let scan = tokio::task::spawn_blocking(move || {
            let report = engine.cycle();
            if let Ok(report) = &report {
                watcher.step(&mut engine, report, &shared, &seen);
            }
            (engine, watcher, report)
        });
        let report;
        tokio::select! {
            finished = scan => {
                let (back, watched, result) =
                    finished.map_err(|e| format!("scan failed: {e}"))?;
                (engine, watcher) = (back, watched);
                report = result.map_err(|e| format!("scan failed: {e}"))?;
            }
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            () = QUIT.notified() => break,
        }

        let interval = forced.unwrap_or_else(|| {
            engine.interval(
                report.reading.under_pressure,
                report.reading.time_until_full,
            )
        });
        let (pressure, level, list) = told.update(&report);
        let used = report.snapshot.used_percent();
        {
            let mut latest = lock(&latest);
            latest.report = Some(report);
            latest.finished = Instant::now();
            latest.interval = interval;
            latest.level = told.level.unwrap_or_default();
        }
        // The helper's part: windows and focus in, then what acting decided out.
        let commands = {
            let mut helper = lock(&helper);
            windows.tick(&WinOs, &mut helper, Instant::now(), |pid| {
                start_time(Path::new(""), pid)
            });
            helper.take_to_send()
        };
        // Programs that have gone away are forgotten; a host that went takes its tabs.
        lock(&live).retain(|p| !p.connection.is_closed());
        let present = lock(&live)
            .iter()
            // A host whose program is gone has gone, whatever the socket says.
            .filter(|p| crate::platform::exe_path(p.pid).is_some())
            .map(|p| (p.pid, p.host))
            .collect::<Vec<_>>();
        // Taken first: a `for` over `lock(..).hosts()` would hold the lock through the body.
        let hosts = lock(&tabs).hosts();
        for host in hosts {
            let pid = host
                .strip_prefix("pid:")
                .and_then(|p| p.parse::<u32>().ok());
            if !present
                .iter()
                .any(|(p, is_host)| *is_host && Some(*p) == pid)
            {
                lock(&tabs).gone(&host);
            }
        }
        for command in commands {
            let to = |tray: bool, pid: Option<u32>| {
                lock(&live)
                    .iter()
                    .find(|p| {
                        if tray {
                            p.tray
                        } else {
                            p.host && Some(p.pid) == pid
                        }
                    })
                    .map(|p| p.connection.clone())
            };
            match command {
                Command::Close { window, pid } => {
                    windows.close(
                        &WinOs,
                        &mut lock(&helper),
                        window,
                        pid,
                        Instant::now(),
                        |pid| start_time(Path::new(""), pid),
                    );
                }
                Command::SleepTab { host, id, domain } => {
                    let pid = host.strip_prefix("pid:").and_then(|p| p.parse().ok());
                    if let Some(connection) = to(false, pid) {
                        let emitter = SignalEmitter::new(&connection, PATH).map_err(text)?;
                        let _ = Api::sleep_tab(&emitter, id, &domain).await;
                    }
                }
                Command::Ask {
                    card,
                    text: words,
                    yes,
                    icon,
                } => match to(true, None) {
                    Some(connection) => {
                        let emitter = SignalEmitter::new(&connection, PATH).map_err(text)?;
                        let _ = Api::show_ask(&emitter, card, &words, &yes, &icon).await;
                    }
                    // Nobody to show it: the same answer as a screen with something full-screen.
                    None => lock(&helper).hear(Said::Card(card, "busy".into())),
                },
                Command::Notice {
                    card,
                    text: words,
                    seconds,
                    icon,
                } => match to(true, None) {
                    Some(connection) => {
                        let emitter = SignalEmitter::new(&connection, PATH).map_err(text)?;
                        let _ = Api::show_notice(&emitter, card, &words, seconds, &icon).await;
                    }
                    None => lock(&helper).hear(Said::Card(card, "busy".into())),
                },
            }
        }

        let connections: Vec<Connection> =
            lock(&live).iter().map(|p| p.connection.clone()).collect();
        for connection in &connections {
            let emitter = SignalEmitter::new(connection, PATH).map_err(text)?;
            if let Some(level) = level {
                let _ = Api::level_changed(&emitter, level.as_str()).await;
            }
            if let Some(under) = pressure {
                let _ = Api::status_changed(&emitter, under).await;
            }
            if list {
                let _ = Api::processes_changed(&emitter).await;
            }
        }
        if let Some(under) = pressure {
            let state = if under { "on" } else { "off" };
            eprintln!("agorpad: pressure {state}, {used:.0}% used");
        }
        if !ready {
            ready = true;
            eprintln!("agorpad: ready");
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            () = QUIT.notified() => break,
        }
    }
    let _ = std::fs::remove_file(&path);
    eprintln!("agorpad: stopping");
    Ok(())
}

/// One connected program: where it came from decides what it may do.
#[cfg(windows)]
struct Peer {
    connection: Connection,
    pid: u32,
    tray: bool,
    host: bool,
}

#[cfg(windows)]
type Live = Arc<Mutex<Vec<Peer>>>;

/// The connected programs, for the test hooks to reach a Chrome host.
#[cfg(windows)]
static LIVE: std::sync::OnceLock<Live> = std::sync::OnceLock::new();

/// The connection of the Chrome host named `pid:<n>` (what `Tabs` calls its host).
#[cfg(all(windows, feature = "test-hooks"))]
pub(crate) fn host_connection(host: &str) -> Option<Connection> {
    let pid = host.strip_prefix("pid:")?.parse::<u32>().ok()?;
    let live = lock(LIVE.get()?);
    live.iter()
        .find(|p| p.host && p.pid == pid)
        .map(|p| p.connection.clone())
}

/// Opens the service's socket, or says another copy is already running. The folder is
/// locked to this account first, so the socket is never visible to anyone else, and the
/// socket file itself is locked too.
#[cfg(windows)]
fn bind_socket(path: &Path) -> Result<uds_windows::UnixListener, String> {
    if let Some(folder) = path.parent() {
        // A stray AGORPA_SOCKET must never make us rewrite the permissions of some other
        // existing folder (a profile, a drive root): lock only our own folder or a new one.
        let ours = folder
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("agorpa"));
        if folder.exists() && !ours {
            return Err(format!(
                "socket folder {} already exists and is not an agorpa folder",
                folder.display()
            ));
        }
        store::private_dir(folder).map_err(|e| format!("socket folder: {e}"))?;
    }
    // Two copies starting together must not both pass the check below and delete each
    // other's socket: only one can hold this lock file (opened with no sharing) at a time.
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(path.with_extension("lock"))
            .map_err(|_| "AGORPA is already running".to_string())?;
        std::mem::forget(lock); // held until this program ends
    }
    if uds_windows::UnixStream::connect(path).is_ok() {
        return Err("AGORPA is already running".into());
    }
    let _ = std::fs::remove_file(path); // left by a copy that did not stop cleanly
    let listener = uds_windows::UnixListener::bind(path).map_err(|e| format!("socket: {e}"))?;
    crate::winacl::restrict(path, false).map_err(|e| format!("socket permissions: {e}"))?;
    Ok(listener)
}

pub fn run(engine: Engine) -> Result<(), String> {
    // A crash dump would hold process names, so keep all memory out of dumps.
    #[cfg(unix)]
    if let Err(e) = std::fs::write("/proc/self/coredump_filter", "0") {
        eprintln!("agorpad: crash dumps not limited: {e}");
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let _ = RUNTIME.set(runtime.handle().clone());
    let result = runtime.block_on(serve(engine));
    // A scan still running must not hold up stopping.
    runtime.shutdown_timeout(Duration::from_secs(1));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use agorpa_core::memory::MemorySnapshot;
    use agorpa_core::pressure::Reading;

    #[test]
    fn only_the_same_user_is_answered() {
        assert!(same_user(1000, 1000).is_ok());
        for other in [0, 65534, 1001] {
            assert!(matches!(
                same_user(other, 1000),
                Err(fdo::Error::AccessDenied(_))
            ));
        }
    }

    #[test]
    fn only_gnome_shell_may_be_the_helper() {
        let shell = Path::new("/usr/bin/gnome-shell");
        let check = |sender, owner, exe| is_shell(sender, owner, Path::new(exe), shell);
        assert!(check(":1.3", ":1.3", "/usr/bin/gnome-shell").is_ok());
        for refused in [
            check(":1.9", ":1.3", "/usr/bin/gnome-shell"),
            check(":1.9", ":1.9", "/usr/bin/python3"),
            check(":1.9", ":1.9", "/home/x/gnome-shell"),
            check(":1.9", ":1.3", ""),
        ] {
            assert!(matches!(refused, Err(fdo::Error::AccessDenied(_))));
        }
    }

    #[test]
    fn only_the_installed_host_may_report_tabs() {
        let ours = Path::new("/usr/bin/agorpad");
        let host = ours.with_file_name(format!(
            "agorpa-chrome-host{}",
            std::env::consts::EXE_SUFFIX
        ));
        assert!(is_host(&host, ours).is_ok());
        for exe in [
            "/usr/bin/python3",
            "/tmp/agorpa-chrome-host",
            "/usr/bin/agorpa-chrome-host (deleted)",
            "",
        ] {
            assert!(is_host(Path::new(exe), ours).is_err(), "{exe}");
        }
    }

    #[test]
    fn the_watchdog_hears_nothing_without_a_recent_scan() {
        assert!(may_ping(Duration::from_secs(0)));
        assert!(may_ping(Duration::from_secs(29)));
        assert!(!may_ping(Duration::from_secs(30)));
    }

    #[test]
    fn signals_fire_only_on_change() {
        let report = |under_pressure, processes| Report {
            processes: Vec::new(),
            names: Default::default(),
            snapshot: MemorySnapshot {
                total: 100,
                available: 50,
                swap_total: 0,
                swap_used: 0,
                psi_some_avg10: None,
            },
            reading: Reading {
                under_pressure,
                time_until_full: None,
            },
            groups: vec![Group {
                name: "a".into(),
                processes,
                ram: 1,
                swap: 0,
            }],
            detail: None,
        };
        let mut told = Told::default();
        assert_eq!(
            told.update(&report(false, 1)),
            (None, Some(Level::Calm), true)
        );
        assert_eq!(told.update(&report(false, 1)), (None, None, false));
        assert_eq!(
            told.update(&report(true, 1)),
            (Some(true), Some(Level::Critical), false)
        );
        assert_eq!(told.update(&report(true, 2)), (None, None, true));
        assert_eq!(
            told.update(&report(false, 2)),
            (Some(false), Some(Level::Calm), false)
        );
    }
}
