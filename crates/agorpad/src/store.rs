//! The database. All SQL lives here, and nothing private gets past these checks.
//!
//! The checks work on shape. A window title looks like any other text, so no field
//! takes one, and keys have strict shapes that titles and command lines do not fit.
//! No error message ever repeats the rejected value.

use agorpa_core::rules::{Brakes, Ladder};
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};
use std::collections::HashMap;
use std::fmt;
use std::fs;
#[cfg(unix)]
use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

const FILE: &str = "agorpa.db";
const LONGEST: usize = 100;
const KEPT: i64 = 7 * 24 * 3600;
const CLEAN_EVERY: i64 = 24 * 3600;
/// The trial's records go by whole days in the user's own time zone.
const TRIAL_DAYS: i64 = 7;

/// One step per schema version: STEPS[0] takes an empty database to version 1.
const STEPS: &[&str] = &[
    "
    CREATE TABLE rules (
        kind TEXT NOT NULL, key TEXT NOT NULL, level TEXT NOT NULL,
        yes_count INTEGER NOT NULL, stop_count INTEGER NOT NULL, updated INTEGER NOT NULL,
        PRIMARY KEY (kind, key));
    CREATE TABLE names (key TEXT PRIMARY KEY, name TEXT NOT NULL);
    CREATE TABLE activity (
        time INTEGER NOT NULL, action TEXT NOT NULL, kind TEXT NOT NULL,
        key TEXT NOT NULL, mb_freed INTEGER NOT NULL, result TEXT NOT NULL);
    CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE focus_sessions (
        start INTEGER NOT NULL, \"end\" INTEGER NOT NULL, app_id TEXT NOT NULL,
        mb_freed INTEGER NOT NULL, items_rested INTEGER NOT NULL);
",
    "
    CREATE TABLE trial (
        time INTEGER NOT NULL, action TEXT NOT NULL, kind TEXT NOT NULL,
        key TEXT NOT NULL, idle_min INTEGER NOT NULL, used_percent INTEGER NOT NULL,
        psi INTEGER, ram_mb INTEGER NOT NULL, swap_mb INTEGER NOT NULL,
        tuck_mb INTEGER, returned_min INTEGER, mark TEXT);
    CREATE TABLE unmanaged (
        day TEXT NOT NULL, name TEXT NOT NULL,
        ram_mb INTEGER NOT NULL, swap_mb INTEGER NOT NULL,
        PRIMARY KEY (day, name));
",
    // WP8: what the ask/notify ladder needs to remember (the time of the last Stop),
    // and the safety brakes' recent actions, so a restart does not reset them.
    "
    ALTER TABLE rules ADD COLUMN last_stop INTEGER;
    CREATE TABLE brake_actions (time INTEGER NOT NULL, key TEXT NOT NULL);
",
    // WP8 tuning: why each candidate was left alone under pressure. One row per
    // pressure period, item and reason; `seen` counts the checks, `ram_mb` is the most it held.
    "
    CREATE TABLE skips (
        day TEXT NOT NULL, period INTEGER NOT NULL, kind TEXT NOT NULL, key TEXT NOT NULL,
        reason TEXT NOT NULL, ram_mb INTEGER NOT NULL, seen INTEGER NOT NULL,
        last INTEGER NOT NULL,
        PRIMARY KEY (period, kind, key, reason));
",
];

/// A stored word, such as a rule's level.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $word:literal),+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn word(self) -> &'static str {
                match self { $(Self::$variant => $word),+ }
            }

            pub fn from_word(word: &str) -> Option<Self> {
                match word { $($word => Some(Self::$variant),)+ _ => None }
            }
        }

        impl rusqlite::types::FromSql for $name {
            fn column_result(value: rusqlite::types::ValueRef<'_>)
                -> rusqlite::types::FromSqlResult<Self> {
                match value.as_str()? {
                    $($word => Ok(Self::$variant),)+
                    _ => Err(rusqlite::types::FromSqlError::InvalidType),
                }
            }
        }
    };
}

words!(Kind { App = "app", Site = "site", Service = "service" });
words!(Level { Ask = "ask", Notify = "notify", Never = "never" });
words!(Action { Close = "close", Stop = "stop", Sleep = "sleep", LowerPriority = "lower priority", TuckAway = "tuck away" });
words!(Mark { Right = "right", Wrong = "wrong" });

/// What the trial would have done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub time: i64,
    pub action: Action,
    pub target: Target,
    pub idle_min: u32,
    pub used_percent: u32,
    pub psi: Option<u32>,
    pub ram_mb: u32,
    pub swap_mb: u32,
    pub tuck_mb: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    pub row: i64,
    pub pick: Pick,
    pub returned_min: Option<u32>,
    pub mark: Option<Mark>,
}

words!(Outcome { Done = "done", Refused = "refused", Undone = "undone" });

/// What a rule or an action is about: an app ID or a site's domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub target: Target,
    pub level: Level,
    pub yes_count: u32,
    pub stop_count: u32,
    pub updated: i64,
    /// When the user last pressed Stop or went back at once, if ever.
    pub last_stop: Option<i64>,
}

/// What the user told AGORPA about one close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// A Stop, or going back to the item within ten minutes.
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub time: i64,
    pub action: Action,
    pub target: Target,
    pub mb_freed: u32,
    pub outcome: Outcome,
}

/// One item left alone in one pressure period, for one reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// When the pressure period was first seen.
    pub period: i64,
    /// When it was last checked.
    pub last: i64,
    pub kind: Kind,
    pub key: String,
    pub reason: String,
    pub ram_mb: u32,
    /// How many checks found this reason.
    pub seen: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusSession {
    pub start: i64,
    pub end: i64,
    pub app_id: String,
    pub mb_freed: u32,
    pub items_rested: u32,
}

#[derive(Debug)]
pub struct Info {
    pub path: PathBuf,
    pub schema_version: i64,
    pub rows: Vec<(&'static str, i64)>,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum Error {
    /// The field and why. Never the value.
    Rejected(&'static str, &'static str),
    Database(rusqlite::Error),
    Io(io::Error),
    /// Made by a newer AGORPA, or not by AGORPA at all.
    Unusable(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Rejected(field, why) => write!(f, "{field} rejected: {why}"),
            Error::Database(e) => write!(f, "database: {e}"),
            Error::Io(e) => write!(f, "database file: {e}"),
            Error::Unusable(why) => write!(f, "database {why}"),
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Database(e)
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub struct Store {
    connection: Connection,
    path: PathBuf,
    cleaned: i64,
}

const TABLES: [&str; 9] = [
    "rules",
    "names",
    "activity",
    "settings",
    "focus_sessions",
    "trial",
    "unmanaged",
    "brake_actions",
    "skips",
];

/// Text a person may type: no web address, no absolute path, short, one line.
fn free_text(field: &'static str, value: &str) -> Result<(), Error> {
    let no = |why| Err(Error::Rejected(field, why));
    if value.is_empty() || value != value.trim() {
        return no("it is empty or padded with spaces");
    }
    if value.chars().count() > LONGEST {
        return no("it is longer than 100 characters");
    }
    if value.chars().any(char::is_control) {
        return no("it has control characters");
    }
    let lower = value.to_lowercase();
    let mut words = lower.split(|c: char| c.is_whitespace() || "=\"'(,".contains(c));
    if lower.contains("://") || lower.contains("www.") {
        return no("it looks like a web address");
    }
    for word in words.by_ref() {
        if ["http:", "https:", "file:"]
            .iter()
            .any(|s| word.starts_with(s))
        {
            return no("it looks like a web address");
        }
        let drive = word.get(1..3).is_some_and(|w| w == ":\\" || w == ":/");
        if (word.len() > 1 && word.starts_with('/'))
            || word.starts_with("~/")
            || word.starts_with("\\\\")
            || drive
        {
            return no("it looks like a file path");
        }
    }
    Ok(())
}

fn app_id(field: &'static str, value: &str) -> Result<(), Error> {
    free_text(field, value)?;
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._-+".contains(c))
    {
        Ok(())
    } else {
        Err(Error::Rejected(field, "it is not an app ID"))
    }
}

/// Whether a site may be kept: the same rule for tabs in memory as for the database.
pub(crate) fn is_domain(value: &str) -> bool {
    domain(value).is_ok()
}

/// A bare host name: no scheme, port, path, query or account.
fn domain(value: &str) -> Result<(), Error> {
    free_text("site", value)?;
    let plain = value
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-');
    let whole = value.contains('.') || value == "localhost";
    if plain && whole && !value.starts_with(['.', '-']) && !value.ends_with(['.', '-']) {
        Ok(())
    } else {
        Err(Error::Rejected("site", "it is not a domain name"))
    }
}

/// One part of a program or script name. A leading dash or an "=" means an option.
fn name_part(part: &str) -> bool {
    !part.is_empty()
        && part == part.trim()
        && !matches!(part, "." | ".." | "~")
        && !part.contains(['/', '\\', '='])
        && !part.split_whitespace().any(|word| word.starts_with('-'))
}

/// The keys `Facts::user_key` makes, and nothing else.
fn name_key(key: &str) -> Result<(), Error> {
    free_text("key", key)?;
    let good = match key.split_once(':') {
        Some(("program", program)) => name_part(program),
        Some(("app", id)) => app_id("key", id).is_ok(),
        Some(("module", module)) => {
            !module.is_empty()
                && module
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        }
        // "file", "project/file" or "@scope/project/file": never a deeper path.
        Some(("script", script)) => {
            let most = if script.starts_with('@') { 3 } else { 2 };
            script.split('/').count() <= most && script.split('/').all(name_part)
        }
        _ => false,
    };
    if good {
        Ok(())
    } else {
        Err(Error::Rejected("key", "it is not a name key"))
    }
}

/// A user systemd unit's name: `n8n.service`, nothing with a path or a space in it.
pub fn unit_name(key: &str) -> Result<(), Error> {
    free_text("key", key)?;
    let stem = key.strip_suffix(".service").unwrap_or("");
    if !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '@'))
    {
        Ok(())
    } else {
        Err(Error::Rejected("key", "it is not a service name"))
    }
}

fn target(target: &Target) -> Result<(), Error> {
    match target.kind {
        Kind::App => app_id("app", &target.key),
        Kind::Site => domain(&target.key),
        Kind::Service => unit_name(&target.key),
    }
}

/// Linux: $XDG_DATA_HOME/agorpa, else ~/.local/share/agorpa. Windows: %APPDATA%\agorpa.
/// None without a home folder.
pub fn data_dir() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    return absolute("APPDATA").map(|base| base.join("agorpa"));
    #[cfg(unix)]
    absolute("XDG_DATA_HOME")
        .or_else(|| Some(absolute("HOME")?.join(".local/share")))
        .map(|base| base.join("agorpa"))
}

/// Makes a folder only this user can open.
pub(crate) fn private_dir(folder: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
        fs::set_permissions(folder, Permissions::from_mode(0o700))
    }
    // Windows: only this account and SYSTEM, nothing inherited; files made inside inherit it.
    // Done once per folder per run (it walks the files in it).
    #[cfg(windows)]
    {
        static DONE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
        fs::create_dir_all(folder)?;
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        if !done.iter().any(|d| d == folder) {
            crate::winacl::restrict(folder, true)?;
            done.push(folder.to_owned());
        }
        Ok(())
    }
}

fn version(connection: &Connection) -> Result<i64, Error> {
    let tables: i64 =
        connection.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    if tables == 0 {
        return Ok(0);
    }
    let known: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name = 'schema_version'",
        [],
        |r| r.get(0),
    )?;
    let version = if known == 1 {
        connection
            .query_row("SELECT version FROM schema_version", [], |r| r.get(0))
            .optional()?
    } else {
        None
    };
    version.ok_or(Error::Unusable("was not made by AGORPA"))
}

/// Runs the steps this database has not had, each in its own transaction.
fn migrate(connection: &mut Connection, steps: &[&str]) -> Result<(), Error> {
    loop {
        // Read inside the transaction, so two AGORPAs cannot run one step twice.
        let step =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let done = version(&step)? as usize;
        let Some(sql) = steps.get(done) else {
            return Ok(());
        };
        step.execute_batch(sql)?;
        step.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);
             DELETE FROM schema_version;",
        )?;
        step.execute("INSERT INTO schema_version VALUES (?1)", [done as i64 + 1])?;
        step.commit()?;
    }
}

fn open_file(path: &Path) -> Result<Connection, Error> {
    // Made here so that it is private from the first moment; SQLite copies the mode.
    #[cfg(unix)]
    {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
    }
    let mut connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(2))?;
    // Deleted entries are overwritten, not left readable in the file.
    connection.execute_batch("PRAGMA secure_delete = ON")?;
    let health: String = connection.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if health != "ok" {
        return Err(Error::Unusable("is damaged"));
    }
    if version(&connection)? > STEPS.len() as i64 {
        return Err(Error::Unusable("is from a newer version"));
    }
    migrate(&mut connection, STEPS)?;
    Ok(connection)
}

/// Is the file itself the trouble? A lock, a full disk or a refusal is not.
fn is_broken(error: &Error) -> bool {
    match error {
        Error::Unusable(_) => true,
        Error::Database(e) => matches!(
            e.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ),
        _ => false,
    }
}

/// Year-month-day, in UTC.
fn date(now: i64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let days = now.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Renames the database, and its journal, so that nothing is lost.
fn set_aside(path: &Path, now: i64) -> io::Result<PathBuf> {
    let base = format!("{FILE}.broken-{}", date(now));
    let mut aside = path.with_file_name(&base);
    let mut n = 1;
    while aside.exists() {
        n += 1;
        aside = path.with_file_name(format!("{base}-{n}"));
    }
    fs::rename(path, &aside)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        let with = |p: &Path| {
            let mut name = p.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        };
        if with(path).exists() {
            fs::rename(with(path), with(&aside))?;
        }
    }
    Ok(aside)
}

impl Store {
    /// Opens or creates the database in `folder` and clears out old entries. The
    /// second value is where a broken file was moved to, if one was.
    pub fn open(folder: &Path, now: i64) -> Result<(Store, Option<PathBuf>), Error> {
        private_dir(folder)?;
        let path = folder.join(FILE);
        let (connection, moved) = match open_file(&path) {
            Ok(connection) => (connection, None),
            Err(e) if is_broken(&e) => {
                let moved = set_aside(&path, now)?;
                (open_file(&path)?, Some(moved))
            }
            Err(e) => return Err(e),
        };
        let mut store = Store {
            connection,
            path,
            cleaned: 0,
        };
        store.cleanup(now)?;
        Ok((store, moved))
    }

    fn cleanup(&mut self, now: i64) -> Result<(), Error> {
        let oldest = now - KEPT;
        self.connection
            .execute("DELETE FROM activity WHERE time < ?1", [oldest])?;
        self.connection
            .execute("DELETE FROM focus_sessions WHERE \"end\" < ?1", [oldest])?;
        self.connection
            .execute("DELETE FROM brake_actions WHERE time < ?1", [oldest])?;
        let last_gone = format!("-{TRIAL_DAYS} days");
        self.connection.execute(
            "DELETE FROM trial WHERE date(time, 'unixepoch', 'localtime')
                 <= date(?1, 'unixepoch', 'localtime', ?2)",
            params![now, last_gone],
        )?;
        self.connection.execute(
            "DELETE FROM unmanaged WHERE day <= date(?1, 'unixepoch', 'localtime', ?2)",
            params![now, last_gone],
        )?;
        self.connection.execute(
            "DELETE FROM skips WHERE day <= date(?1, 'unixepoch', 'localtime', ?2)",
            params![now, last_gone],
        )?;
        self.cleaned = now;
        Ok(())
    }

    /// Call as often as you like: it cleans once a day. True if it did.
    pub fn cleanup_if_due(&mut self, now: i64) -> Result<bool, Error> {
        if now - self.cleaned < CLEAN_EVERY {
            return Ok(false);
        }
        self.cleanup(now)?;
        Ok(true)
    }

    /// The date there, as year-month-day, in the user's own time zone.
    pub(crate) fn local_day(&self, time: i64) -> Result<String, Error> {
        Ok(self
            .connection
            .query_row("SELECT date(?1, 'unixepoch', 'localtime')", [time], |r| {
                r.get(0)
            })?)
    }

    /// How many days from `now` until what was recorded at `time` is deleted.
    pub(crate) fn trial_days_left(&self, time: i64, now: i64) -> Result<i64, Error> {
        let passed: i64 = self.connection.query_row(
            "SELECT CAST(julianday(date(?2, 'unixepoch', 'localtime'))
                 - julianday(date(?1, 'unixepoch', 'localtime')) AS INTEGER)",
            [time, now],
            |r| r.get(0),
        )?;
        Ok((TRIAL_DAYS - passed).max(0))
    }

    /// Returns the record's row, to add to it later.
    pub fn record_pick(&mut self, pick: &Pick) -> Result<i64, Error> {
        target(&pick.target)?;
        self.connection.execute(
            "INSERT INTO trial (time, action, kind, key, idle_min, used_percent, psi,
                ram_mb, swap_mb, tuck_mb) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                pick.time,
                pick.action.word(),
                pick.target.kind.word(),
                pick.target.key,
                pick.idle_min,
                pick.used_percent,
                pick.psi,
                pick.ram_mb,
                pick.swap_mb,
                pick.tuck_mb
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// The user went back to it. The key is checked too: after `--trial-delete` a row
    /// number can be used again.
    pub fn returned(&mut self, row: i64, key: &str, minutes: u32) -> Result<(), Error> {
        self.connection.execute(
            "UPDATE trial SET returned_min = ?3 WHERE rowid = ?1 AND key = ?2",
            params![row, key, minutes],
        )?;
        Ok(())
    }

    pub fn mark(&mut self, rows: &[i64], mark: Mark) -> Result<(), Error> {
        for row in rows {
            self.connection.execute(
                "UPDATE trial SET mark = ?2 WHERE rowid = ?1",
                params![row, mark.word()],
            )?;
        }
        Ok(())
    }

    /// Oldest first.
    pub fn picks(&self) -> Result<Vec<Recorded>, Error> {
        self.all(
            "SELECT rowid, time, action, kind, key, idle_min, used_percent, psi, ram_mb,
                swap_mb, tuck_mb, returned_min, mark FROM trial ORDER BY time, rowid",
            |r| {
                Ok(Recorded {
                    row: r.get(0)?,
                    pick: Pick {
                        time: r.get(1)?,
                        action: r.get(2)?,
                        target: Target {
                            kind: r.get(3)?,
                            key: r.get(4)?,
                        },
                        idle_min: r.get(5)?,
                        used_percent: r.get(6)?,
                        psi: r.get(7)?,
                        ram_mb: r.get(8)?,
                        swap_mb: r.get(9)?,
                        tuck_mb: r.get(10)?,
                    },
                    returned_min: r.get(11)?,
                    mark: r.get(12)?,
                })
            },
        )
    }

    /// The most a program AGORPA does not manage held on this day. A name that
    /// looks like a path or an address is left out.
    pub fn keep_unmanaged(
        &mut self,
        now: i64,
        name: &str,
        ram_mb: u32,
        swap_mb: u32,
    ) -> Result<(), Error> {
        free_text("name", name)?;
        self.connection.execute(
            "INSERT INTO unmanaged VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (day, name) DO UPDATE SET ram_mb = ?3, swap_mb = ?4
             WHERE ?3 + ?4 > ram_mb + swap_mb",
            params![self.local_day(now)?, name, ram_mb, swap_mb],
        )?;
        Ok(())
    }

    /// (name, RAM MB, swap MB) for the latest day, biggest first.
    pub fn unmanaged(&self, most: u32) -> Result<Vec<(String, u32, u32)>, Error> {
        self.all(
            &format!(
                "SELECT name, ram_mb, swap_mb FROM unmanaged
                 WHERE day = (SELECT max(day) FROM unmanaged)
                 ORDER BY ram_mb + swap_mb DESC, name LIMIT {most}"
            ),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
    }

    /// Notes why items were left alone in the pressure period that began at `period`:
    /// (kind, key, reason, RAM MB). Names and domains only; each check adds 1 to `seen`.
    pub fn keep_skips(
        &mut self,
        now: i64,
        period: i64,
        rows: &[(Kind, &str, &str, u32)],
    ) -> Result<(), Error> {
        let day = self.local_day(period.min(now))?;
        let transaction = self.connection.transaction()?;
        for &(kind, key, reason, ram_mb) in rows {
            target(&Target {
                kind,
                key: key.to_owned(),
            })?;
            transaction.execute(
                "INSERT INTO skips VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)
                 ON CONFLICT (period, kind, key, reason)
                 DO UPDATE SET seen = seen + 1, ram_mb = max(ram_mb, ?6), last = ?7",
                params![day, period, kind.word(), key, reason, ram_mb, now],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Per day, newest first: (day, reason, items, total RAM MB), biggest count first.
    pub fn skip_counts(&self) -> Result<Vec<(String, String, u32, u32)>, Error> {
        self.all(
            "SELECT day, reason, count(*), sum(ram_mb) FROM skips
             GROUP BY day, reason ORDER BY day DESC, count(*) DESC, reason",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    }

    /// Every kept skip, oldest period first, biggest first.
    pub fn skips(&self) -> Result<Vec<Skipped>, Error> {
        self.all(
            "SELECT period, last, kind, key, reason, ram_mb, seen FROM skips
             ORDER BY period, ram_mb DESC, key",
            |r| {
                Ok(Skipped {
                    period: r.get(0)?,
                    last: r.get(1)?,
                    kind: r.get(2)?,
                    key: r.get(3)?,
                    reason: r.get(4)?,
                    ram_mb: r.get(5)?,
                    seen: r.get(6)?,
                })
            },
        )
    }

    /// (day, name, RAM MB, swap MB) of programs with no window, every kept day.
    pub fn unmanaged_days(&self) -> Result<Vec<(String, String, u32, u32)>, Error> {
        self.all(
            "SELECT day, name, ram_mb, swap_mb FROM unmanaged ORDER BY day, ram_mb + swap_mb DESC",
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
    }

    /// The clock time there, as hour:minute, in the user's own time zone.
    pub(crate) fn local_time(&self, time: i64) -> Result<String, Error> {
        Ok(self.connection.query_row(
            "SELECT strftime('%H:%M', ?1, 'unixepoch', 'localtime')",
            [time],
            |r| r.get(0),
        )?)
    }

    pub fn delete_trial(&mut self) -> Result<(), Error> {
        self.connection.execute_batch(
            "DELETE FROM trial; DELETE FROM unmanaged; DELETE FROM skips;
             DELETE FROM settings WHERE key = 'trial_usage';",
        )?;
        Ok(())
    }

    pub fn info(&self) -> Result<Info, Error> {
        let rows = TABLES
            .iter()
            .map(|table| {
                let count = self.connection.query_row(
                    &format!("SELECT count(*) FROM {table}"),
                    [],
                    |r| r.get(0),
                )?;
                Ok((*table, count))
            })
            .collect::<Result<_, Error>>()?;
        Ok(Info {
            path: self.path.clone(),
            schema_version: version(&self.connection)?,
            rows,
            bytes: fs::metadata(&self.path)?.len(),
        })
    }

    fn all<T>(
        &self,
        sql: &str,
        row: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, Error> {
        let mut statement = self.connection.prepare(sql)?;
        let rows = statement.query_map([], row)?.collect::<Result<_, _>>()?;
        Ok(rows)
    }

    pub fn set_rule(&mut self, rule: &Rule) -> Result<(), Error> {
        target(&rule.target)?;
        self.connection.execute(
            "INSERT OR REPLACE INTO rules
                 (kind, key, level, yes_count, stop_count, updated, last_stop)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rule.target.kind.word(),
                rule.target.key,
                rule.level.word(),
                rule.yes_count,
                rule.stop_count,
                rule.updated,
                rule.last_stop
            ],
        )?;
        Ok(())
    }

    pub fn delete_rule(&mut self, rule: &Target) -> Result<(), Error> {
        target(rule)?;
        self.connection.execute(
            "DELETE FROM rules WHERE kind = ?1 AND key = ?2",
            params![rule.kind.word(), rule.key],
        )?;
        Ok(())
    }

    /// Forgets everything learned about apps and sites. Names and settings stay.
    pub fn clear_rules(&mut self) -> Result<(), Error> {
        self.connection.execute("DELETE FROM rules", [])?;
        Ok(())
    }

    /// The user's "Clear log".
    pub fn clear_activity(&mut self) -> Result<(), Error> {
        self.connection.execute("DELETE FROM activity", [])?;
        Ok(())
    }

    pub fn rules(&self) -> Result<Vec<Rule>, Error> {
        self.all("SELECT * FROM rules ORDER BY kind, key", |r| {
            Ok(Rule {
                target: Target {
                    kind: r.get(0)?,
                    key: r.get(1)?,
                },
                level: r.get(2)?,
                yes_count: r.get(3)?,
                stop_count: r.get(4)?,
                updated: r.get(5)?,
                last_stop: r.get(6)?,
            })
        })
    }

    fn ladder(rule: &Rule) -> Ladder {
        Ladder {
            yes: rule.yes_count,
            last_stop: rule.last_stop,
            updated: rule.updated,
        }
    }

    /// Records the user's answer to a close and returns what to do next time:
    /// Ask, or Notify once there have been two yeses and no recent Stop. An item on
    /// the Never list stays there and learns nothing.
    pub fn answer(&mut self, item: &Target, answer: Answer, now: i64) -> Result<Level, Error> {
        target(item)?;
        let mut rule = self
            .rules()?
            .into_iter()
            .find(|r| r.target == *item)
            .unwrap_or(Rule {
                target: item.clone(),
                level: Level::Ask,
                yes_count: 0,
                stop_count: 0,
                updated: 0,
                last_stop: None,
            });
        if rule.level == Level::Never {
            return Ok(Level::Never);
        }
        let mut ladder = Store::ladder(&rule);
        match answer {
            Answer::Yes => ladder.answered_yes(now),
            Answer::Stop => {
                ladder.stopped(now);
                rule.stop_count += 1;
            }
        }
        rule.yes_count = ladder.yes;
        rule.last_stop = ladder.last_stop;
        rule.updated = ladder.updated;
        rule.level = if ladder.notifies(now) {
            Level::Notify
        } else {
            Level::Ask
        };
        self.set_rule(&rule)?;
        Ok(rule.level)
    }

    /// What to do with this item now: Never, Notify or Ask. Something unknown is
    /// asked about. Old answers fade, so this depends on `now`, not on the stored level.
    pub fn level_for(&self, item: &Target, now: i64) -> Result<Level, Error> {
        target(item)?;
        Ok(
            match self.rules()?.into_iter().find(|r| r.target == *item) {
                None => Level::Ask,
                Some(r) if r.level == Level::Never => Level::Never,
                Some(r) if Store::ladder(&r).notifies(now) => Level::Notify,
                Some(_) => Level::Ask,
            },
        )
    }

    /// Saves the safety brakes, replacing what was saved. Call after every action
    /// and result. Only keys and times are saved, never anything else.
    pub fn save_brakes(&mut self, brakes: &Brakes) -> Result<(), Error> {
        let (done, failures, paused_until) = brakes.parts();
        for (_, key) in &done {
            free_text("key", key)?;
        }
        let saved = self.connection.transaction()?;
        saved.execute("DELETE FROM brake_actions", [])?;
        for (at, key) in &done {
            saved.execute(
                "INSERT INTO brake_actions VALUES (?1, ?2)",
                params![at.as_secs() as i64, key],
            )?;
        }
        for (name, value) in [
            ("brake_failures", failures.to_string()),
            ("brake_paused_until", paused_until.as_secs().to_string()),
        ] {
            saved.execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                [name, &value],
            )?;
        }
        saved.commit()?;
        Ok(())
    }

    /// The brakes as last saved, or fresh ones. A pause or count that cannot be read
    /// is taken as the strictest value, never the loosest.
    pub fn load_brakes(&self, now: i64) -> Result<Brakes, Error> {
        let done = self.all("SELECT time, key FROM brake_actions", |r| {
            Ok((
                Duration::from_secs(r.get::<_, i64>(0)?.max(0) as u64),
                r.get(1)?,
            ))
        })?;
        let number = |name| -> Result<Option<u64>, Error> {
            Ok(self.setting(name)?.map(|v| v.parse().unwrap_or(u64::MAX)))
        };
        let failures = number("brake_failures")?.unwrap_or(0).min(u32::MAX as u64) as u32;
        let paused = number("brake_paused_until")?.unwrap_or(0);
        Ok(Brakes::restore(
            done,
            failures,
            Duration::from_secs(paused),
            Duration::from_secs(now.max(0) as u64),
        ))
    }

    pub fn set_name(&mut self, key: &str, name: &str) -> Result<(), Error> {
        name_key(key)?;
        free_text("name", name)?;
        self.connection
            .execute("INSERT OR REPLACE INTO names VALUES (?1, ?2)", [key, name])?;
        Ok(())
    }

    pub fn names(&self) -> Result<HashMap<String, String>, Error> {
        let pairs = self.all("SELECT key, name FROM names", |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        Ok(pairs.into_iter().collect())
    }

    pub fn log(&mut self, activity: &Activity) -> Result<(), Error> {
        target(&activity.target)?;
        self.connection.execute(
            "INSERT INTO activity VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                activity.time,
                activity.action.word(),
                activity.target.kind.word(),
                activity.target.key,
                activity.mb_freed,
                activity.outcome.word()
            ],
        )?;
        Ok(())
    }

    /// Newest first.
    pub fn activity(&self) -> Result<Vec<Activity>, Error> {
        self.all("SELECT * FROM activity ORDER BY time DESC", |r| {
            Ok(Activity {
                time: r.get(0)?,
                action: r.get(1)?,
                target: Target {
                    kind: r.get(2)?,
                    key: r.get(3)?,
                },
                mb_freed: r.get(4)?,
                outcome: r.get(5)?,
            })
        })
    }

    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<(), Error> {
        let plain = key
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if key.is_empty() || key.len() > 64 || !plain {
            return Err(Error::Rejected("setting", "it is not a setting name"));
        }
        free_text("value", value)?;
        self.connection.execute(
            "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
            [key, value],
        )?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, Error> {
        let value = self
            .connection
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value)
    }

    pub fn add_focus_session(&mut self, session: &FocusSession) -> Result<(), Error> {
        app_id("app", &session.app_id)?;
        self.connection.execute(
            "INSERT INTO focus_sessions VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                session.start,
                session.end,
                session.app_id,
                session.mb_freed,
                session.items_rested
            ],
        )?;
        Ok(())
    }

    /// Newest first.
    pub fn focus_sessions(&self) -> Result<Vec<FocusSession>, Error> {
        self.all("SELECT * FROM focus_sessions ORDER BY start DESC", |r| {
            Ok(FocusSession {
                start: r.get(0)?,
                end: r.get(1)?,
                app_id: r.get(2)?,
                mb_freed: r.get(3)?,
                items_rested: r.get(4)?,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DAY: i64 = 24 * 3600;
    const NOW: i64 = 1_800_000_000;

    /// A throwaway folder. Tests never touch a real database.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path =
                std::env::temp_dir().join(format!("agorpa-db-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            Folder(path)
        }
        fn open(&self, now: i64) -> (Store, Option<PathBuf>) {
            Store::open(&self.0, now).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn app(key: &str) -> Target {
        Target {
            kind: Kind::App,
            key: key.into(),
        }
    }

    fn site(key: &str) -> Target {
        Target {
            kind: Kind::Site,
            key: key.into(),
        }
    }

    fn rule(target: Target) -> Rule {
        Rule {
            target,
            level: Level::Ask,
            yes_count: 1,
            stop_count: 0,
            updated: NOW,
            last_stop: None,
        }
    }

    fn activity(time: i64, target: Target) -> Activity {
        Activity {
            time,
            action: Action::Close,
            target,
            mb_freed: 80,
            outcome: Outcome::Done,
        }
    }

    fn session(end: i64, app_id: &str) -> FocusSession {
        FocusSession {
            start: end - 60,
            end,
            app_id: app_id.into(),
            mb_freed: 300,
            items_rested: 4,
        }
    }

    fn rows(store: &Store, table: &str) -> i64 {
        store
            .info()
            .unwrap()
            .rows
            .iter()
            .find(|r| r.0 == table)
            .unwrap()
            .1
    }

    #[test]
    fn skips_count_items_once_per_period_and_keep_only_names() {
        let folder = Folder::new("skips");
        let (mut store, _) = folder.open(NOW);
        let rows = [
            (Kind::Site, "example.com", "idle too short", 40),
            (Kind::App, "org.example.A.desktop", "not closable", 0),
        ];
        store.keep_skips(NOW, NOW - 60, &rows).unwrap();
        // A second check of the same period adds to `seen`, not to the items.
        store.keep_skips(NOW, NOW - 60, &rows[..1]).unwrap();
        // Another period counts the site again.
        store
            .keep_skips(
                NOW,
                NOW,
                &[(Kind::Site, "example.com", "idle too short", 90)],
            )
            .unwrap();
        let counts = store.skip_counts().unwrap();
        assert_eq!(
            counts
                .iter()
                .map(|c| (c.1.as_str(), c.2, c.3))
                .collect::<Vec<_>>(),
            [("idle too short", 2, 130), ("not closable", 1, 0)]
        );
        // A web address or path is refused, and nothing of that batch is kept.
        let bad = [(Kind::Site, "https://example.com/a", "idle too short", 1)];
        assert!(store.keep_skips(NOW, NOW, &bad).is_err());
        assert_eq!(store.skip_counts().unwrap().len(), 2);
        // Old days go with the cleanup.
        store
            .keep_skips(NOW, NOW - 8 * 24 * 3600, &rows[..1])
            .unwrap();
        store.cleanup(NOW).unwrap();
        assert_eq!(
            store
                .skip_counts()
                .unwrap()
                .iter()
                .map(|c| c.2)
                .sum::<u32>(),
            3
        );
    }

    #[test]
    #[cfg(unix)]
    fn creates_the_schema_privately() {
        let folder = Folder::new("schema");
        let (store, moved) = folder.open(NOW);
        assert!(moved.is_none());
        let info = store.info().unwrap();
        assert_eq!(info.schema_version, 4);
        let tables: Vec<_> = info.rows.iter().map(|r| r.0).collect();
        assert_eq!(
            tables,
            [
                "rules",
                "names",
                "activity",
                "settings",
                "focus_sessions",
                "trial",
                "unmanaged",
                "brake_actions",
                "skips"
            ]
        );
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.0), 0o700);
        assert_eq!(mode(&info.path), 0o600);
        // Loosened permissions are put back.
        fs::set_permissions(&info.path, Permissions::from_mode(0o644)).unwrap();
        drop(store);
        folder.open(NOW);
        assert_eq!(mode(&info.path), 0o600);
    }

    #[test]
    fn every_table_reads_back_what_was_saved() {
        let folder = Folder::new("round-trip");
        let (mut store, _) = folder.open(NOW);
        store.set_rule(&rule(app("org.gnome.Calculator"))).unwrap();
        let mut changed = rule(app("org.gnome.Calculator"));
        changed.level = Level::Never;
        store.set_rule(&changed).unwrap();
        store.set_name("script:alpha/index.js", "Alpha").unwrap();
        store.log(&activity(NOW, site("mail.example.com"))).unwrap();
        store.set_setting("act_at_percent", "85").unwrap();
        store.add_focus_session(&session(NOW, "code")).unwrap();
        drop(store);

        let (store, _) = folder.open(NOW);
        assert_eq!(store.rules().unwrap(), [changed]);
        assert_eq!(store.names().unwrap()["script:alpha/index.js"], "Alpha");
        assert_eq!(
            store.activity().unwrap(),
            [activity(NOW, site("mail.example.com"))]
        );
        assert_eq!(
            store.setting("act_at_percent").unwrap().as_deref(),
            Some("85")
        );
        assert_eq!(store.setting("none").unwrap(), None);
        assert_eq!(store.focus_sessions().unwrap(), [session(NOW, "code")]);
    }

    #[test]
    fn the_ladder_is_kept_between_runs() {
        let folder = Folder::new("ladder");
        let (mut store, _) = folder.open(NOW);
        let item = app("org.gnome.Nautilus.desktop");
        assert_eq!(store.level_for(&item, NOW).unwrap(), Level::Ask);
        assert_eq!(store.answer(&item, Answer::Yes, NOW).unwrap(), Level::Ask);
        drop(store);
        let (mut store, _) = folder.open(NOW + 60);
        assert_eq!(
            store.answer(&item, Answer::Yes, NOW + 60).unwrap(),
            Level::Notify
        );
        assert_eq!(store.level_for(&item, NOW + 61).unwrap(), Level::Notify);
        // A Stop goes back to asking, and is remembered for a week.
        store.answer(&item, Answer::Stop, NOW + 100).unwrap();
        assert_eq!(store.level_for(&item, NOW + 101).unwrap(), Level::Ask);
        store.answer(&item, Answer::Yes, NOW + 110).unwrap();
        store.answer(&item, Answer::Yes, NOW + 120).unwrap();
        assert_eq!(
            store.level_for(&item, NOW + 7 * DAY + 99).unwrap(),
            Level::Ask
        );
        assert_eq!(
            store.level_for(&item, NOW + 7 * DAY + 100).unwrap(),
            Level::Notify
        );
        // Answers fade after 30 days.
        assert_eq!(store.level_for(&item, NOW + 31 * DAY).unwrap(), Level::Ask);
        let saved = &store.rules().unwrap()[0];
        assert_eq!((saved.stop_count, saved.last_stop), (1, Some(NOW + 100)));
    }

    #[test]
    fn never_stays_never() {
        let folder = Folder::new("never");
        let (mut store, _) = folder.open(NOW);
        let item = app("com.example.Editor.desktop");
        let mut never = rule(item.clone());
        never.level = Level::Never;
        store.set_rule(&never).unwrap();
        for answer in [Answer::Yes, Answer::Yes, Answer::Stop] {
            assert_eq!(store.answer(&item, answer, NOW + 1).unwrap(), Level::Never);
        }
        assert_eq!(store.rules().unwrap(), [never]);
        assert_eq!(store.level_for(&item, NOW + 2).unwrap(), Level::Never);
    }

    #[test]
    fn the_brakes_survive_a_restart() {
        let folder = Folder::new("brakes");
        let (mut store, _) = folder.open(NOW);
        let at = |seconds: i64| Duration::from_secs((NOW + seconds) as u64);
        let mut brakes = Brakes::default();
        brakes.acted("org.gnome.Nautilus.desktop", at(0));
        brakes.acted("md.obsidian.Obsidian.desktop", at(30));
        store.save_brakes(&brakes).unwrap();
        // Saving again replaces, it does not pile up.
        for _ in 0..3 {
            brakes.result(false, at(40));
        }
        store.save_brakes(&brakes).unwrap();
        assert_eq!(rows(&store, "brake_actions"), 2);
        drop(store);

        let (store, _) = folder.open(NOW + 50);
        let back = store.load_brakes(NOW + 50).unwrap();
        assert_eq!(back.room(at(50)), 0, "paused");
        assert_eq!(back.room(at(40 + 3599)), 0, "still paused");
        assert_eq!(back.room(at(40 + 3600)), 3);
        assert!(back.allows("org.gnome.Nautilus.desktop", at(40 + 3600)));
        // Nothing saved means fresh brakes.
        let empty = Folder::new("brakes-empty");
        let (store, _) = empty.open(NOW);
        assert_eq!(store.load_brakes(NOW).unwrap().room(at(0)), 3);
    }

    #[test]
    fn unreadable_brake_numbers_mean_paused() {
        let folder = Folder::new("brakes-bad");
        let (store, _) = folder.open(NOW);
        store
            .connection
            .execute(
                "INSERT INTO settings VALUES ('brake_paused_until', 'soon')",
                [],
            )
            .unwrap();
        let brakes = store.load_brakes(NOW).unwrap();
        assert_eq!(brakes.room(Duration::from_secs(NOW as u64)), 0);
    }

    #[test]
    fn version_two_upgrades_and_keeps_its_rules() {
        let folder = Folder::new("v2");
        fs::create_dir_all(&folder.0).unwrap();
        let mut old = Connection::open(folder.0.join(FILE)).unwrap();
        migrate(&mut old, &STEPS[..2]).unwrap();
        old.execute(
            "INSERT INTO rules VALUES ('site', 'example.com', 'never', 0, 0, ?1)",
            [NOW],
        )
        .unwrap();
        drop(old);
        let (store, moved) = folder.open(NOW);
        assert!(moved.is_none());
        assert_eq!(store.info().unwrap().schema_version, 4);
        let kept = &store.rules().unwrap()[0];
        assert_eq!(
            (kept.target.key.as_str(), kept.level, kept.last_stop),
            ("example.com", Level::Never, None)
        );
    }

    fn rejected(result: Result<(), Error>, value: &str) {
        match result {
            Err(e @ Error::Rejected(..)) => {
                assert!(!e.to_string().contains(value), "message repeats the value")
            }
            other => panic!("{value:?} was not rejected: {other:?}"),
        }
    }

    /// Each rejection, tried on a free-text field and on both kinds of key.
    fn nowhere(value: &str) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let folder = Folder::new(&format!("reject-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let (mut store, _) = folder.open(NOW);
        rejected(store.set_name("program:gedit", value), value);
        rejected(store.set_setting("note", value), value);
        rejected(store.set_name(&format!("program:{value}"), "x"), value);
        rejected(store.set_rule(&rule(app(value))), value);
        rejected(store.set_rule(&rule(site(value))), value);
        rejected(store.log(&activity(NOW, site(value))), value);
        rejected(store.add_focus_session(&session(NOW, value)), value);
        for table in ["rules", "names", "activity", "settings", "focus_sessions"] {
            assert_eq!(rows(&store, table), 0, "{table}");
        }
    }

    #[test]
    fn rejects_web_addresses() {
        nowhere("http://example.com/inbox?id=1");
        nowhere("https://example.com");
        nowhere("see HTTPS:example.com");
        nowhere("file:///etc/passwd");
        nowhere("open www.example.com now");
    }

    #[test]
    fn rejects_absolute_paths() {
        nowhere("/home/someone/notes.txt");
        nowhere("~/notes.txt");
        nowhere("edit --config=/etc/x.conf");
        nowhere("C:\\Users\\someone");
        nowhere("\\\\server\\share");
    }

    #[test]
    fn rejects_long_empty_and_control_text() {
        nowhere(&"a".repeat(101));
        nowhere("two\nlines");
        nowhere("  padded  ");
    }

    #[test]
    fn keys_must_have_their_shape() {
        let folder = Folder::new("shapes");
        let (mut store, _) = folder.open(NOW);
        let title = "Inbox (3) - someone@example.com - Mail";
        rejected(store.set_rule(&rule(app(title))), title);
        rejected(store.set_rule(&rule(site(title))), title);
        for bad_site in [
            "example.com/inbox",
            "example.com?q=1",
            "user@example.com",
            "Example.com",
            "nodot",
        ] {
            rejected(store.set_rule(&rule(site(bad_site))), bad_site);
        }
        for bad_key in [
            "gedit",
            "program:rm -rf data",
            "program:a/b",
            "program:x --token=abc",
            "script:home/someone/x.py",
            "script:../x.py",
            "script:-c",
            "app:not an id",
            "module:os;rm",
            "other:x",
        ] {
            rejected(store.set_name(bad_key, "x"), bad_key);
        }
        for good in [
            "program:gedit",
            "program:(sd-pam)",
            "program:Web Content",
            "script:job.py",
            "script:alpha/index.js",
            "script:@playwright/mcp/cli.js",
            "app:org.gnome.ScreenSaver",
            "module:http.server",
        ] {
            store.set_name(good, "CI/CD runner: A / B").unwrap();
        }
        store.set_rule(&rule(site("localhost"))).unwrap();
        rejected(store.set_setting("Bad Key", "1"), "Bad Key");
    }

    #[test]
    fn keeps_activity_and_focus_for_seven_days() {
        let folder = Folder::new("cleanup");
        let (mut store, _) = folder.open(NOW);
        for age in [8 * DAY, 7 * DAY + 1, 7 * DAY, 0] {
            store.log(&activity(NOW - age, app("a"))).unwrap();
            store.add_focus_session(&session(NOW - age, "a")).unwrap();
        }
        store.set_rule(&rule(app("a"))).unwrap();
        // Not a day since the clean at opening.
        assert!(!store.cleanup_if_due(NOW + DAY - 1).unwrap());
        assert_eq!(rows(&store, "activity"), 4);
        drop(store);

        // Opening cleans.
        let (mut store, _) = folder.open(NOW);
        assert_eq!(
            (rows(&store, "activity"), rows(&store, "focus_sessions")),
            (2, 2)
        );
        // And so does a day passing.
        assert!(store.cleanup_if_due(NOW + DAY).unwrap());
        assert_eq!(
            (rows(&store, "activity"), rows(&store, "focus_sessions")),
            (1, 1)
        );
        assert_eq!(rows(&store, "rules"), 1);
    }

    #[test]
    fn deleted_rows_do_not_linger_in_the_file() {
        let folder = Folder::new("secure-delete");
        let (mut store, _) = folder.open(NOW);
        store
            .log(&activity(NOW, site("findme-expired.example")))
            .unwrap();
        store.cleanup_if_due(NOW + 30 * DAY).unwrap();
        let path = store.info().unwrap().path;
        drop(store);
        let bytes = fs::read(path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("findme-expired"));
    }

    #[test]
    fn upgrades_one_step_at_a_time() {
        let folder = Folder::new("upgrade");
        fs::create_dir_all(&folder.0).unwrap();
        let mut connection = Connection::open(folder.0.join(FILE)).unwrap();
        // A made-up version 0.
        connection
            .execute_batch(
                "CREATE TABLE schema_version (version INTEGER NOT NULL);
                 INSERT INTO schema_version VALUES (0);
                 CREATE TABLE old_names (key TEXT, name TEXT);
                 INSERT INTO old_names VALUES ('program:a', 'A');",
            )
            .unwrap();
        let to_v1 = "ALTER TABLE old_names RENAME TO names;";
        // A step that fails halfway leaves everything as it was.
        assert!(
            migrate(
                &mut connection,
                &["ALTER TABLE old_names RENAME TO names; nonsense;"]
            )
            .is_err()
        );
        assert_eq!(version(&connection).unwrap(), 0);
        migrate(&mut connection, &[to_v1]).unwrap();
        assert_eq!(version(&connection).unwrap(), 1);
        let name: String = connection
            .query_row("SELECT name FROM names WHERE key = 'program:a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(name, "A");
        // Running it again changes nothing.
        migrate(&mut connection, &[to_v1]).unwrap();
    }

    #[test]
    fn a_damaged_or_newer_file_is_moved_aside_not_deleted() {
        let newer = |path: &Path| {
            let connection = Connection::open(path).unwrap();
            connection
                .execute_batch("UPDATE schema_version SET version = 99")
                .unwrap();
        };
        let garbage = |path: &Path| fs::write(path, [7u8; 4096]).unwrap();
        let foreign = |path: &Path| {
            fs::remove_file(path).unwrap();
            Connection::open(path)
                .unwrap()
                .execute_batch("CREATE TABLE something (x)")
                .unwrap();
        };
        type Damage<'a> = (&'a str, &'a dyn Fn(&Path));
        let damages: [Damage; 3] = [
            ("newer", &newer),
            ("garbage", &garbage),
            ("foreign", &foreign),
        ];
        for (name, damage) in damages {
            let folder = Folder::new(name);
            let path = folder.open(NOW).0.info().unwrap().path;
            damage(&path);
            let bytes = fs::read(&path).unwrap();
            let (store, moved) = folder.open(NOW);
            let moved = moved.expect(name);
            assert_eq!(
                moved.file_name().unwrap(),
                "agorpa.db.broken-2027-01-15",
                "{name}"
            );
            assert_eq!(fs::read(&moved).unwrap(), bytes, "{name}: old file changed");
            assert_eq!(store.info().unwrap().schema_version, 4);
            // A second casualty the same day does not overwrite the first.
            drop(store);
            garbage(&path);
            let again = folder.open(NOW).1.unwrap();
            assert_eq!(again.file_name().unwrap(), "agorpa.db.broken-2027-01-15-2");
            assert!(moved.exists());
        }
    }

    #[test]
    fn a_locked_file_is_left_alone() {
        let folder = Folder::new("locked");
        let path = folder.open(NOW).0.info().unwrap().path;
        let holder = Connection::open(&path).unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(matches!(
            Store::open(&folder.0, NOW),
            Err(Error::Database(_))
        ));
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
    }

    #[test]
    fn dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(NOW), "2027-01-15");
    }

    /// A day of made-up use. Run by hand, then search the file it leaves behind.
    #[test]
    #[ignore = "writes target/wp3/test-day for searching by hand"]
    fn test_day() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/wp3/test-day");
        let _ = fs::remove_dir_all(&folder);
        let (mut store, _) = Store::open(&folder, NOW).unwrap();
        let apps = ["org.gnome.Calculator", "code", "org.telegram.desktop"];
        let sites = ["mail.example.com", "docs.example.org", "localhost"];
        // Everything private that a careless caller might hand over.
        let private = [
            "https://mail.example.com/inbox/SECRETMARK",
            "http://docs.example.org/SECRETMARK",
            "/home/someone/SECRETMARK.pdf",
            "~/SECRETMARK",
            "SECRETMARK - Quarterly results - Google Chrome",
            "Re: SECRETMARK (3) - Mail",
            "node server.js --token=SECRETMARK",
            "python3 -c 'SECRETMARK()'",
        ];
        let (mut saved, mut refused) = (0, 0);
        for hour in 0..24 {
            let time = NOW + hour * 3600;
            let i = hour as usize;
            let target = if hour % 2 == 0 {
                app(apps[i % 3])
            } else {
                site(sites[i % 3])
            };
            store.log(&activity(time, target.clone())).unwrap();
            store.set_rule(&rule(target)).unwrap();
            store
                .add_focus_session(&session(time, apps[i % 3]))
                .unwrap();
            saved += 3;
            let bad = private[i % private.len()];
            let attempts = [
                store.log(&activity(time, app(bad))),
                store.log(&activity(time, site(bad))),
                store.set_rule(&rule(app(bad))),
                store.add_focus_session(&session(time, bad)),
                store.set_name(&format!("program:{bad}"), "x"),
                store.set_name(&format!("script:{bad}"), "x"),
            ];
            for attempt in attempts {
                assert!(matches!(attempt, Err(Error::Rejected(..))), "{bad}");
                refused += 1;
            }
        }
        // Free text takes no addresses or paths either.
        for bad in &private[..4] {
            assert!(store.set_name("program:gedit", bad).is_err());
            refused += 1;
        }
        store
            .set_name("script:alpha/index.js", "Alpha server")
            .unwrap();
        store.set_setting("act_at_percent", "85").unwrap();
        println!("saved {} values, refused {refused}", saved + 2);
        println!("{:?}", store.info().unwrap());
    }
}
