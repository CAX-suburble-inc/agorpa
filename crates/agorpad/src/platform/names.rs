//! The lookups behind plain names. Everything is read from files; no command is run.
//! Arguments are looked at in memory and never kept.

use super::read_stat;
use crate::store::{data_dir, private_dir};
use agorpa_core::memory::{Process, ProcessId};
use agorpa_core::names::{
    Catalog, Facts, Named, Script, ScriptArgument, UnitInfo, app_id_argument, is_interpreter,
    is_shell, name, script_argument, unescape_unit,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Where everything is read from.
#[derive(Clone, Debug)]
pub struct Paths {
    pub proc: PathBuf,
    /// Holds `status` and `info/*.list`.
    pub dpkg: PathBuf,
    /// Listed paths are checked on disk under this folder ("/" in real life).
    pub root: PathBuf,
    pub home: PathBuf,
    /// Searched in order for `<app id>.desktop`.
    pub desktop: Vec<PathBuf>,
    /// Searched in order for unit files.
    pub units: Vec<PathBuf>,
    /// Units made on the fly; their descriptions are never used.
    pub transient: PathBuf,
    /// Where the package index is kept between runs.
    pub saved_index: Option<PathBuf>,
}

impl Paths {
    pub fn system() -> Paths {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(
            || {
                let uid = fs::metadata("/proc/self").map_or(0, |m| m.uid());
                PathBuf::from(format!("/run/user/{uid}"))
            },
            PathBuf::from,
        );
        let desktop = [
            home.join(".local/share/applications"),
            "/usr/local/share/applications".into(),
            "/usr/share/applications".into(),
            "/var/lib/snapd/desktop/applications".into(),
            "/var/lib/flatpak/exports/share/applications".into(),
            home.join(".local/share/flatpak/exports/share/applications"),
            home.join(".config/autostart"),
            "/etc/xdg/autostart".into(),
        ];
        let units = [
            home.join(".config/systemd/user"),
            "/etc/systemd/user".into(),
            runtime.join("systemd/user"),
            "/run/systemd/user".into(),
            runtime.join("systemd/generator"),
            home.join(".local/share/systemd/user"),
            "/usr/local/lib/systemd/user".into(),
            "/usr/lib/systemd/user".into(),
            "/lib/systemd/user".into(),
            runtime.join("systemd/generator.late"),
        ];
        Paths {
            proc: "/proc".into(),
            dpkg: "/var/lib/dpkg".into(),
            root: "/".into(),
            desktop: desktop.into(),
            units: units.into(),
            transient: runtime.join("systemd/transient"),
            saved_index: data_dir().map(|d| d.join("package-index")),
            home,
        }
    }
}

/// Could this listed path be a program? Programs live in bin, sbin and libexec
/// folders, or close below /usr/lib.
fn may_be_program(path: &str) -> bool {
    if ["/bin/", "/sbin/", "/libexec/"]
        .iter()
        .any(|d| path.contains(d))
    {
        return true;
    }
    let Some(rest) = path
        .strip_prefix("/usr/lib/")
        .or_else(|| path.strip_prefix("/lib/"))
    else {
        return false;
    };
    // A dot in the file name means a library or a data file.
    rest.split('/').count() <= 3 && !rest.rsplit('/').next().unwrap_or(rest).contains('.')
}

/// Which package each program belongs to, and that package's one-line description.
#[derive(Default)]
pub struct PackageIndex {
    programs: HashMap<String, u32>,
    descriptions: Vec<String>,
    stamp: Option<(SystemTime, SystemTime)>,
}

impl PackageIndex {
    /// When dpkg last changed. None if there is no dpkg here.
    fn stamp_of(paths: &Paths) -> Option<(SystemTime, SystemTime)> {
        let changed = |name: &str| fs::metadata(paths.dpkg.join(name)).ok()?.modified().ok();
        Some((changed("info")?, changed("status")?))
    }

    pub fn build(paths: &Paths) -> PackageIndex {
        let stamp = Self::stamp_of(paths);
        let mut programs = HashMap::new();
        let mut packages: HashMap<String, u32> = HashMap::new();
        let mut line = String::new();
        for entry in fs::read_dir(paths.dpkg.join("info"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let file = entry.file_name();
            let Some(package) = file.to_str().and_then(|n| n.strip_suffix(".list")) else {
                continue;
            };
            // "name:amd64.list"
            let package = package.split(':').next().unwrap_or(package);
            let Ok(list) = fs::File::open(entry.path()) else {
                continue;
            };
            let mut list = BufReader::new(list);
            loop {
                line.clear();
                if !list.read_line(&mut line).is_ok_and(|n| n > 0) {
                    break;
                }
                let path = line.trim_end_matches('\n');
                let on_disk = paths.root.join(path.trim_start_matches('/'));
                if may_be_program(path)
                    && fs::metadata(on_disk)
                        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                {
                    let next = packages.len() as u32;
                    let number = *packages.entry(package.to_string()).or_insert(next);
                    programs.insert(path.to_string(), number);
                }
            }
        }

        let mut descriptions = vec![String::new(); packages.len()];
        if let Ok(status) = fs::File::open(paths.dpkg.join("status")) {
            let mut current = None;
            for line in BufReader::new(status).lines().map_while(Result::ok) {
                if let Some(package) = line.strip_prefix("Package: ") {
                    current = packages.get(package).copied();
                } else if let (Some(number), Some(text)) =
                    (current, line.strip_prefix("Description: "))
                {
                    descriptions[number as usize] = text.to_string();
                }
            }
        }
        PackageIndex {
            programs,
            descriptions,
            stamp,
        }
    }

    /// The saved index if dpkg has not changed since, else a new one, saved.
    pub fn load_or_build(paths: &Paths) -> PackageIndex {
        let stamp = Self::stamp_of(paths);
        let saved = paths.saved_index.as_deref();
        if let Some(index) = saved
            .and_then(|file| fs::read_to_string(file).ok())
            .and_then(|text| Self::parse(&text, stamp))
        {
            return index;
        }
        let index = Self::build(paths);
        if let Some(file) = saved {
            // Only a shortcut for next time: failing to save it costs nothing else.
            let _ = index.save(file);
        }
        index
    }

    /// "1 <dpkg times>", a "D" line per package, a "P" line per program, then the
    /// number of programs, so that a cut-off file is noticed.
    fn save(&self, file: &Path) -> io::Result<()> {
        let Some(stamp) = self.stamp else {
            return Ok(());
        };
        let mut text = format!("{}\n", header(stamp));
        for description in &self.descriptions {
            text += &format!("D\t{description}\n");
        }
        for (path, number) in &self.programs {
            text += &format!("P\t{number}\t{path}\n");
        }
        text += &format!("END\t{}\n", self.programs.len());

        if let Some(folder) = file.parent() {
            private_dir(folder)?;
        }
        // Leftovers from a run that was killed while saving.
        for entry in file
            .parent()
            .and_then(|f| fs::read_dir(f).ok())
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.path().extension().is_some_and(|e| e == "new") {
                let _ = fs::remove_file(entry.path());
            }
        }
        // Written beside it and renamed, so a reader never sees half a file.
        let new = file.with_extension(format!("{}.new", std::process::id()));
        let _ = fs::remove_file(&new);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?
            .write_all(text.as_bytes())?;
        fs::rename(new, file)
    }

    fn parse(text: &str, stamp: Option<(SystemTime, SystemTime)>) -> Option<PackageIndex> {
        let mut lines = text.lines();
        if lines.next()? != header(stamp?) {
            return None;
        }
        let mut index = PackageIndex {
            stamp,
            ..PackageIndex::default()
        };
        for line in lines {
            match line.split_once('\t')? {
                ("D", description) => index.descriptions.push(description.to_string()),
                ("P", rest) => {
                    let (number, path) = rest.split_once('\t')?;
                    let number: u32 = number.parse().ok()?;
                    index.descriptions.get(number as usize)?;
                    index.programs.insert(path.to_string(), number);
                }
                ("END", count) => {
                    return (count.parse() == Ok(index.programs.len())).then_some(index);
                }
                _ => return None,
            }
        }
        None
    }

    pub fn programs(&self) -> usize {
        self.programs.len()
    }

    pub fn description(&self, exe: &str) -> Option<&str> {
        // With merged /usr, dpkg may have recorded /bin/x for /usr/bin/x, or the reverse.
        let number = self
            .programs
            .get(exe)
            .or_else(|| self.programs.get(exe.strip_prefix("/usr")?))
            .or_else(|| self.programs.get(&format!("/usr{exe}")))?;
        Some(self.descriptions[*number as usize].as_str()).filter(|d| !d.is_empty())
    }
}

/// The first line of a saved index. A new format gets a new first number.
fn header(stamp: (SystemTime, SystemTime)) -> String {
    let nanos = |t: SystemTime| {
        t.duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    };
    format!("1\t{}\t{}", nanos(stamp.0), nanos(stamp.1))
}

/// The value of `key=` inside `[section]` of a .desktop or unit file.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with('[') {
            inside = line.trim_end() == section;
        } else if inside
            && let Some(value) = line.strip_prefix(key).and_then(|v| v.strip_prefix('='))
        {
            return Some(value.trim().to_string()).filter(|v| !v.is_empty());
        }
    }
    None
}

/// The name in an app's launcher file. `app_id` has no ".desktop".
fn launcher(paths: &Paths, app_id: &str) -> Option<String> {
    // An ID comes from a unit name: never let it leave the folder.
    if app_id.contains('/') {
        return None;
    }
    paths.desktop.iter().find_map(|folder| {
        let text = fs::read_to_string(folder.join(format!("{app_id}.desktop"))).ok()?;
        ini_value(&text, "[Desktop Entry]", "Name")
    })
}

/// An app's plain name, from a desktop ID such as "org.gnome.Calculator.desktop".
pub fn launcher_name(paths: &Paths, desktop_id: &str) -> Option<String> {
    launcher(
        paths,
        desktop_id.strip_suffix(".desktop").unwrap_or(desktop_id),
    )
}

/// The lookups, remembered until dpkg changes.
struct SystemCatalog {
    paths: Paths,
    index: Option<PackageIndex>,
    desktop: HashMap<String, Option<String>>,
    units: HashMap<String, Option<UnitInfo>>,
}

impl SystemCatalog {
    /// Drops everything if packages were installed or removed. Built again at next use.
    fn refresh(&mut self) {
        // shortcut: launcher and unit files you edit by hand show up after a package
        // change or a restart; watch their folders if that matters.
        if let Some(index) = &self.index
            && index.stamp != PackageIndex::stamp_of(&self.paths)
        {
            self.index = None;
            self.desktop.clear();
            self.units.clear();
        }
    }

    fn index(&mut self) -> &PackageIndex {
        self.index
            .get_or_insert_with(|| PackageIndex::load_or_build(&self.paths))
    }
}

impl Catalog for SystemCatalog {
    fn desktop_name(&mut self, app_id: &str) -> Option<String> {
        if let Some(known) = self.desktop.get(app_id) {
            return known.clone();
        }
        let found = launcher(&self.paths, app_id);
        self.desktop.insert(app_id.to_string(), found.clone());
        found
    }

    fn unit(&mut self, unit: &str) -> Option<UnitInfo> {
        if let Some(known) = self.units.get(unit) {
            return known.clone();
        }
        let read = |file: &str| {
            self.paths
                .units
                .iter()
                .find_map(|folder| fs::read_to_string(folder.join(file)).ok())
        };
        let described = |text: String| ini_value(&text, "[Unit]", "Description");
        let found = if self.paths.transient.join(unit).exists() {
            Some(UnitInfo {
                description: None,
                transient: true,
            })
        } else if let Some(text) = read(unit) {
            Some(UnitInfo {
                // "%i" and friends would need systemd to fill them in.
                description: described(text).filter(|d| !d.contains('%')),
                transient: false,
            })
        } else {
            // "name@instance.service" is described by "name@.service".
            unit.strip_suffix(".service")
                .and_then(|plain| plain.split_once('@'))
                .and_then(|(name, instance)| {
                    let text = read(&format!("{name}@.service"))?;
                    Some(UnitInfo {
                        description: described(text).and_then(|d| fill_instance(&d, instance)),
                        transient: false,
                    })
                })
        };
        self.units.insert(unit.to_string(), found.clone());
        found
    }

    fn package_description(&mut self, exe: &str) -> Option<String> {
        if exe.is_empty() {
            return None;
        }
        self.index().description(exe).map(str::to_string)
    }
}

/// A description for `instance` of a template ("name@.service"). None if it needs
/// anything else that only systemd can fill in.
fn fill_instance(description: &str, instance: &str) -> Option<String> {
    let instance = unescape_unit(instance);
    let mut filled = description
        .split("%%")
        .map(|part| part.replace("%i", &instance).replace("%I", &instance))
        .collect::<Vec<_>>();
    if filled
        .iter()
        .any(|part| part.contains('%') && !instance.contains('%'))
    {
        return None;
    }
    // Say which instance, even if the template does not.
    if !description.contains("%i") && !description.contains("%I") {
        filled.last_mut()?.push_str(&format!(" ({instance})"));
    }
    Some(filled.join("%"))
}

/// The nearest project above a script: its package.json name, or a marked folder's.
fn project_name(script: &Path, home: &Path) -> Option<String> {
    for folder in script.ancestors().skip(1) {
        if folder == home || folder.parent().is_none() {
            break;
        }
        let manifest = folder.join("package.json");
        let own = || folder.file_name()?.to_str().map(str::to_string);
        if manifest.is_file() {
            // A size limit keeps a strange file from filling memory.
            let name = fs::metadata(&manifest)
                .ok()
                .filter(|m| m.len() < 1024 * 1024)
                .and_then(|_| fs::read(&manifest).ok())
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                .and_then(|json| Some(json.get("name")?.as_str()?.to_string()))
                .filter(|name| !name.is_empty());
            return name.or_else(own);
        }
        if ["pyproject.toml", "setup.py", ".git"]
            .iter()
            .any(|marker| folder.join(marker).exists())
        {
            return own();
        }
    }
    None
}

fn read_facts(paths: &Paths, pid: u32) -> Option<Facts> {
    let dir = paths.proc.join(pid.to_string());
    let stat = read_stat(&dir).ok()?;
    let exe = fs::read_link(dir.join("exe"))
        .ok()
        .and_then(|p| Some(p.to_str()?.trim_end_matches(" (deleted)").to_string()))
        .unwrap_or_default();
    let cgroup = fs::read_to_string(dir.join("cgroup")).unwrap_or_default();
    let cgroup = cgroup.trim().rsplit("::").next().unwrap_or_default();
    let bytes = fs::read(dir.join("cmdline")).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let argv: Vec<&str> = text.split('\0').filter(|a| !a.is_empty()).collect();

    let mut facts = Facts {
        pid,
        ppid: stat.ppid,
        start_time: stat.start_time,
        comm: stat.name,
        exe,
        argv0: argv
            .first()
            .and_then(|a| a.split_whitespace().next())
            .unwrap_or_default()
            .to_string(),
        unit: cgroup.rsplit('/').next().unwrap_or_default().to_string(),
        user_unit: cgroup.contains("/user@"),
        script: None,
        app_arg: None,
    };
    let program = facts.program().to_string();
    if program.starts_with("gjs") {
        facts.app_arg = app_id_argument(&argv).map(str::to_string);
    } else if is_shell(&program) || is_interpreter(&program) {
        facts.script = match script_argument(&argv) {
            Some(ScriptArgument::Module(module)) => Some(Script::Module(module.to_string())),
            // Only a file that exists counts, so a stray secret cannot become a name.
            Some(ScriptArgument::Path(path)) => {
                let cwd = fs::read_link(dir.join("cwd")).unwrap_or_else(|_| "/".into());
                fs::canonicalize(cwd.join(path))
                    .ok()
                    .filter(|p| p.is_file())
                    .and_then(|p| {
                        Some(Script::File {
                            project: project_name(&p, &paths.home),
                            path: p.to_str()?.to_string(),
                        })
                    })
            }
            None => None,
        };
    }
    Some(facts)
}

/// Names processes and remembers the answers, keyed by PID and start time.
pub struct Namer {
    catalog: SystemCatalog,
    facts: HashMap<u32, Facts>,
    names: HashMap<u32, Named>,
    /// Given by the user, by key. The store keeps them between runs.
    user_names: HashMap<String, String>,
    pub use_rules: bool,
}

impl Namer {
    pub fn new(paths: Paths) -> Namer {
        Namer {
            catalog: SystemCatalog {
                paths,
                index: None,
                desktop: HashMap::new(),
                units: HashMap::new(),
            },
            facts: HashMap::new(),
            names: HashMap::new(),
            user_names: HashMap::new(),
            use_rules: true,
        }
    }

    /// Builds the package index now. Returns how many programs it holds.
    pub fn load_index(&mut self) -> usize {
        self.catalog.index().programs()
    }

    /// Names every process not named yet. `processes` is the whole current list.
    /// Returns how many were named.
    pub fn update(&mut self, processes: &[Process]) -> usize {
        self.catalog.refresh();
        let alive: HashSet<u32> = processes.iter().map(|p| p.id.pid).collect();
        self.facts.retain(|pid, _| alive.contains(pid));
        self.names.retain(|pid, _| alive.contains(pid));
        for process in processes {
            let pid = process.id.pid;
            // A new start time is a reused PID; a new comm means it ran another program.
            let known = self
                .facts
                .get(&pid)
                .is_some_and(|f| f.start_time == process.id.start_time && f.comm == process.name);
            if known {
                continue;
            }
            self.facts.remove(&pid);
            self.names.remove(&pid);
            if let Some(facts) = read_facts(&self.catalog.paths, pid) {
                self.facts.insert(pid, facts);
            }
        }
        let mut named = 0;
        for (pid, facts) in &self.facts {
            if !self.names.contains_key(pid) {
                let answer = name(
                    facts,
                    &self.facts,
                    &mut self.catalog,
                    &self.user_names,
                    self.use_rules,
                );
                self.names.insert(*pid, answer);
                named += 1;
            }
        }
        named
    }

    pub fn get(&self, id: ProcessId) -> Option<&Named> {
        let facts = self.facts.get(&id.pid)?;
        (facts.start_time == id.start_time).then(|| self.names.get(&id.pid))?
    }

    /// The program's file name, for listings.
    pub fn program(&self, id: ProcessId) -> Option<&str> {
        self.facts.get(&id.pid).map(Facts::program)
    }

    /// The names the user has given, by key.
    pub fn set_user_names(&mut self, user_names: HashMap<String, String>) {
        if self.user_names == user_names {
            return;
        }
        self.user_names = user_names;
        self.names.clear();
    }

    /// What a name for this process would be saved under.
    pub fn key(&self, id: ProcessId) -> Option<String> {
        self.facts.get(&id.pid).map(Facts::user_key)
    }

    /// Forgets one process and every lookup except the package index, to time how
    /// long a new process takes.
    pub fn forget(&mut self, id: ProcessId) {
        self.facts.remove(&id.pid);
        self.names.remove(&id.pid);
        self.catalog.desktop.clear();
        self.catalog.units.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::parse_stat;
    use agorpa_core::names::Source;
    use std::os::unix::fs::symlink;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn program(root: &Path, path: &str) {
        write(root, path, "");
        fs::set_permissions(root.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A throwaway system: dpkg, launchers, units and /proc under one folder.
    fn fake(name: &str) -> (PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("agorpa-names-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths = Paths {
            proc: root.join("proc"),
            dpkg: root.join("dpkg"),
            root: root.clone(),
            home: root.join("home"),
            desktop: vec![root.join("apps")],
            units: vec![root.join("units")],
            transient: root.join("transient"),
            saved_index: Some(root.join("data/package-index")),
        };
        (root, paths)
    }

    #[test]
    fn index_holds_programs_only_and_follows_merged_usr() {
        let (root, paths) = fake("index");
        program(&root, "bin/dash");
        program(&root, "usr/lib/claude-desktop/claude-desktop");
        write(&root, "usr/bin/not-executable", "");
        program(&root, "usr/lib/x/libthing.so");
        write(
            &root,
            "dpkg/info/dash:amd64.list",
            "/.\n/bin\n/bin/dash\n/usr/bin/not-executable\n/usr/lib/x/libthing.so\n",
        );
        write(
            &root,
            "dpkg/info/claude.list",
            "/usr/lib/claude-desktop/claude-desktop\n",
        );
        write(
            &root,
            "dpkg/status",
            "Package: dash\nDescription: POSIX shell\n long text\n\nPackage: other\nDescription: no\n",
        );
        let index = PackageIndex::build(&paths);
        assert_eq!(index.programs(), 2);
        assert_eq!(index.description("/usr/bin/dash"), Some("POSIX shell"));
        assert_eq!(index.description("/bin/dash"), Some("POSIX shell"));
        // Listed but with no description in status.
        assert_eq!(
            index.description("/usr/lib/claude-desktop/claude-desktop"),
            None
        );
        assert_eq!(index.description("/usr/bin/not-executable"), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_saved_index_is_reused_until_dpkg_changes() {
        let (root, paths) = fake("saved");
        program(&root, "usr/bin/a");
        program(&root, "usr/bin/b");
        write(&root, "dpkg/info/one.list", "/usr/bin/a\n");
        write(&root, "dpkg/status", "Package: one\nDescription: first\n");
        assert_eq!(PackageIndex::load_or_build(&paths).programs(), 1);
        let file = paths.saved_index.clone().unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // A save that was killed half way leaves a file; the next save removes it.
        let leftover = file.with_extension("999.new");
        fs::write(&leftover, "half").unwrap();
        fs::remove_file(&file).unwrap();
        assert_eq!(PackageIndex::load_or_build(&paths).programs(), 1);
        assert!(!leftover.exists());

        // Same dpkg times: the file is believed, not the lists.
        let saved = fs::read_to_string(&file).unwrap();
        fs::write(&file, saved.replace("first", "from the file")).unwrap();
        let index = PackageIndex::load_or_build(&paths);
        assert_eq!(index.description("/usr/bin/a"), Some("from the file"));

        // Damaged or cut short: built again.
        for bad in [
            "",
            "1\tx\ty\n",
            &saved[..saved.len() - 8],
            &saved.replace("P\t0", "P\t9"),
        ] {
            fs::write(&file, bad).unwrap();
            let index = PackageIndex::load_or_build(&paths);
            assert_eq!(index.description("/usr/bin/a"), Some("first"), "{bad:?}");
        }

        // dpkg changes: built again.
        write(&root, "dpkg/info/one.list", "/usr/bin/a\n/usr/bin/b\n");
        let later = fs::FileTimes::new()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(5));
        fs::File::open(root.join("dpkg/status"))
            .unwrap()
            .set_times(later)
            .unwrap();
        assert_eq!(PackageIndex::load_or_build(&paths).programs(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn launcher_and_unit_files_are_read() {
        let (root, paths) = fake("files");
        write(
            &root,
            "apps/x.desktop",
            "[Desktop Action a]\nName=No\n[Desktop Entry]\nName[fr]=Non\nName=Yes\n",
        );
        write(&root, "units/a.service", "[Unit]\nDescription=A service\n");
        write(&root, "units/t@.service", "[Unit]\nDescription=Runs %i\n");
        write(
            &root,
            "units/s@.service",
            "[Unit]\nDescription=Seat 100%%\n",
        );
        write(
            &root,
            "units/h@.service",
            "[Unit]\nDescription=On %H for %i\n",
        );
        write(&root, "units/b.service", "[Unit]\nDescription=Hidden\n");
        write(
            &root,
            "transient/b.service",
            "[Unit]\nDescription=/bin/x --key abc\n",
        );
        let mut catalog = Namer::new(paths).catalog;
        assert_eq!(catalog.desktop_name("x"), Some("Yes".into()));
        assert_eq!(catalog.desktop_name("../x"), None);
        assert_eq!(
            catalog.unit("a.service").unwrap().description.as_deref(),
            Some("A service")
        );
        let of = |catalog: &mut SystemCatalog, unit| catalog.unit(unit).unwrap().description;
        assert_eq!(of(&mut catalog, "t@7.service").as_deref(), Some("Runs 7"));
        assert_eq!(
            of(&mut catalog, r"s@my\x2dseat.service").as_deref(),
            Some("Seat 100% (my-seat)")
        );
        assert_eq!(of(&mut catalog, "h@x.service"), None);
        let transient = catalog.unit("b.service").unwrap();
        assert!(transient.transient && transient.description.is_none());
        assert!(catalog.unit("none.service").is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn project_comes_from_package_json_or_a_marked_folder() {
        let (root, paths) = fake("project");
        write(
            &root,
            "w/node_modules/@playwright/mcp/package.json",
            r#"{"author":{"name":"Someone"},"name":"@playwright/mcp"}"#,
        );
        write(&root, "w/node_modules/@playwright/mcp/cli.js", "");
        write(&root, "tool/pyproject.toml", "");
        write(&root, "tool/src/go.py", "");
        write(&root, "bad/package.json", "{not json");
        write(&root, "bad/x.js", "");
        let of = |p: &str| project_name(&root.join(p), &paths.home);
        assert_eq!(
            of("w/node_modules/@playwright/mcp/cli.js").as_deref(),
            Some("@playwright/mcp")
        );
        assert_eq!(of("tool/src/go.py").as_deref(), Some("tool"));
        assert_eq!(of("bad/x.js").as_deref(), Some("bad"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn processes_are_named_once_and_again_after_a_change() {
        let (root, paths) = fake("namer");
        let stat = |comm: &str, ppid: u32| {
            format!("10 ({comm}) S {ppid} 1 1 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 555 0 0")
        };
        write(&root, "proc/10/stat", &stat("python3", 1));
        write(
            &root,
            "proc/10/cgroup",
            "0::/user.slice/user@1000.service/x.scope\n",
        );
        write(&root, "work/job.py", "");
        fs::write(
            root.join("proc/10/cmdline"),
            "python3\0job.py\0--key\0abc\0",
        )
        .unwrap();
        symlink("/usr/bin/python3.10", root.join("proc/10/exe")).unwrap();
        symlink(root.join("work"), root.join("proc/10/cwd")).unwrap();

        let id = ProcessId {
            pid: 10,
            start_time: parse_stat(&stat("python3", 1)).unwrap().start_time,
        };
        let process = |name: &str| Process {
            id,
            name: name.into(),
            rss: 1,
            detail: None,
        };
        let mut namer = Namer::new(paths);
        assert_eq!(namer.update(&[process("python3")]), 1);
        let got = namer.get(id).unwrap();
        assert_eq!((got.name.as_str(), got.source), ("Job", Source::Script));
        assert_eq!(namer.update(&[process("python3")]), 0);

        assert_eq!(namer.key(id).as_deref(), Some("script:job.py"));
        namer.set_user_names(HashMap::from([(namer.key(id).unwrap(), "Nightly".into())]));
        namer.update(&[process("python3")]);
        assert_eq!(namer.get(id).unwrap().source, Source::User);

        // Same process, different program.
        write(&root, "proc/10/stat", &stat("other", 1));
        assert_eq!(namer.update(&[process("other")]), 1);

        // A reused PID is not the old process.
        let reused = ProcessId {
            start_time: 9,
            ..id
        };
        assert!(namer.get(reused).is_none());
        namer.update(&[]);
        assert!(namer.get(id).is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
