//! Plain names for processes. Pure rules: the platform layer supplies the facts
//! and the lookups. The source order is the one S4 settled on.

use std::collections::{HashMap, HashSet};

/// What an interpreter or shell is running. Inline code is never kept.
#[derive(Clone, Debug, PartialEq)]
pub enum Script {
    File {
        path: String,
        project: Option<String>,
    },
    Module(String),
}

/// What is known about one process. No command line is kept.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub pid: u32,
    pub ppid: u32,
    pub start_time: u64,
    /// The kernel's short name, cut at 15 characters.
    pub comm: String,
    /// Empty if the process does not allow reading it.
    pub exe: String,
    /// The first word of the first argument, for the shipped rules only.
    pub argv0: String,
    /// The last part of the cgroup path.
    pub unit: String,
    /// Inside the user's own service manager.
    pub user_unit: bool,
    /// Interpreters and shells only.
    pub script: Option<Script>,
    /// gjs-console only: a reverse-domain app ID.
    pub app_arg: Option<String>,
}

#[derive(Clone, Debug)]
pub struct UnitInfo {
    pub description: Option<String>,
    pub transient: bool,
}

/// Lookups that need the operating system.
pub trait Catalog {
    fn desktop_name(&mut self, app_id: &str) -> Option<String>;
    fn unit(&mut self, unit: &str) -> Option<UnitInfo>;
    fn package_description(&mut self, exe: &str) -> Option<String>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    User,
    App,
    Override,
    Unit,
    Script,
    Parent,
    AppArg,
    Package,
    Rule,
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub source: Source,
}

#[derive(Debug, PartialEq)]
pub enum ScriptArgument<'a> {
    Path(&'a str),
    Module(&'a str),
}

pub fn is_shell(program: &str) -> bool {
    matches!(program, "sh" | "bash" | "dash" | "zsh" | "fish")
}

pub fn is_interpreter(program: &str) -> bool {
    let python = program
        .strip_prefix("python")
        .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'));
    python || matches!(program, "node" | "nodejs" | "bun" | "deno")
}

pub fn script_argument<'a>(argv: &[&'a str]) -> Option<ScriptArgument<'a>> {
    let shell = argv
        .first()
        .is_some_and(|a| is_shell(a.rsplit('/').next().unwrap_or(a).trim_start_matches('-')));
    let mut arguments = argv.iter().skip(1).copied();
    while let Some(argument) = arguments.next() {
        // "-c" and friends mean the program text itself follows.
        let inline = matches!(argument, "-c" | "-e" | "-p" | "--eval" | "--print")
            || (shell
                && argument.starts_with('-')
                && !argument.starts_with("--")
                && argument.contains('c'));
        if inline {
            return None;
        }
        match argument {
            "-m" => {
                let module = arguments.next()?;
                let plain = module
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
                return (plain && !module.is_empty()).then_some(ScriptArgument::Module(module));
            }
            "-r" | "--require" | "--import" | "--loader" | "-W" | "-X" => {
                arguments.next();
            }
            _ if argument.starts_with('-') => {}
            _ => return Some(ScriptArgument::Path(argument)),
        }
    }
    None
}

pub fn app_id_argument<'a>(argv: &[&'a str]) -> Option<&'a str> {
    argv.iter().skip(1).find_map(|argument| {
        let id = argument.rsplit('/').next()?;
        let parts: Vec<&str> = id.split('.').collect();
        let reverse_domain = parts.len() >= 3
            && matches!(parts[0], "org" | "com" | "io" | "net")
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            });
        reverse_domain.then_some(id)
    })
}

pub fn tidy_description(text: &str) -> String {
    let mut short = text.trim();
    for end in [" (", " - ", " -- ", "; ", ", ", ": "] {
        short = short.split(end).next().unwrap_or(short);
    }
    let mut out = String::new();
    for word in short.trim_end_matches('.').split_whitespace() {
        if !out.is_empty() && out.len() + 1 + word.len() > 40 {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    // A cut must not end on a word that leads nowhere ("... accounts for").
    while let Some((kept, last)) = out.rsplit_once(' ') {
        if !matches!(
            last,
            "a" | "an" | "and" | "for" | "in" | "of" | "on" | "or" | "the" | "to" | "with"
        ) {
            break;
        }
        out.truncate(kept.len());
    }
    capital(&out)
}

pub fn tidy_project(name: &str) -> String {
    name.split(['@', '/', '-', '_', ' '])
        .filter(|word| !word.is_empty())
        .map(|word| match word {
            "mcp" | "cli" | "api" | "ui" | "ai" | "db" => word.to_uppercase(),
            _ => capital(word),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl Facts {
    /// The program's file name; `comm` if that says nothing (versioned binaries).
    pub fn program(&self) -> &str {
        let base = self.exe.rsplit('/').next().unwrap_or_default();
        // Versioned binaries (.../versions/2.1.0) say nothing; comm does.
        if base.is_empty() || base.starts_with(|c: char| c.is_ascii_digit()) {
            &self.comm
        } else {
            base
        }
    }

    /// What a user-given name sticks to, and what is saved. Never a path or a
    /// command line. Arguments count only for interpreters, shells and gjs.
    pub fn user_key(&self) -> String {
        if let Some(script) = &self.script {
            return match script {
                Script::Module(module) => format!("module:{module}"),
                // The project's name, never its path, keeps two index.js apart.
                // shortcut: files of one name outside any project share a name.
                Script::File { path, project } => {
                    let file = path.rsplit('/').next().unwrap_or(path);
                    match project {
                        Some(project) => format!("script:{project}/{file}"),
                        None => format!("script:{file}"),
                    }
                }
            };
        }
        match &self.app_arg {
            Some(id) => format!("app:{id}"),
            None => format!("program:{}", self.program()),
        }
    }
}

/// Names one process. `all` holds the facts of every process, for parent chains.
pub fn name(
    facts: &Facts,
    all: &HashMap<u32, Facts>,
    catalog: &mut dyn Catalog,
    user_names: &HashMap<String, String>,
    use_rules: bool,
) -> Named {
    let named = |source, name: String| Named { name, source };
    let program = facts.program();
    if let Some(name) = user_names.get(&facts.user_key()) {
        return named(Source::User, name.clone());
    }
    if let Some(name) = app_name(facts, all, catalog) {
        return named(Source::App, name);
    }
    if use_rules && let Some(name) = override_name(facts) {
        return named(Source::Override, name.into());
    }
    if let Some(name) = unit_name(facts, catalog) {
        return named(Source::Unit, name);
    }
    if is_shell(program) || is_interpreter(program) {
        if let Some(script) = &facts.script {
            return named(Source::Script, script_name(script));
        }
        if let Some(name) = parent_name(facts, all, catalog, use_rules) {
            return named(Source::Parent, name);
        }
    }
    if program.starts_with("gjs") {
        if let Some(id) = &facts.app_arg {
            return named(Source::AppArg, app_id_name(id, catalog));
        }
        // The package only describes the JavaScript runtime, so ask the parent first.
        if let Some(name) = parent_name(facts, all, catalog, use_rules) {
            return named(Source::Parent, name);
        }
    }
    if let Some(text) = catalog.package_description(&facts.exe) {
        return named(Source::Package, tidy_description(&text));
    }
    if use_rules && let Some(name) = rule_name(facts) {
        return named(Source::Rule, name.into());
    }
    if let Some(name) = parent_name(facts, all, catalog, use_rules) {
        return named(Source::Parent, name);
    }
    named(Source::Unknown, format!("Unknown: {program}"))
}

/// A capital first letter, unless the first word is written that way on purpose:
/// it has a digit or a later capital (n8n, iBus).
fn capital(text: &str) -> String {
    let first_word = text.split_whitespace().next().unwrap_or_default();
    if first_word
        .chars()
        .skip(1)
        .any(|c| c.is_ascii_digit() || c.is_uppercase())
    {
        return text.to_string();
    }
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    }
}

/// systemd writes "-" as "\\x2d" in unit names.
pub fn unescape_unit(text: &str) -> String {
    let mut parts = text.split("\\x");
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        match part
            .get(..2)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            Some(byte) => {
                out.push(byte as char);
                out.push_str(&part[2..]);
            }
            None => {
                out.push_str("\\x");
                out.push_str(part);
            }
        }
    }
    out
}

/// "app-gnome-<id>-<pid>.scope" and its variants.
fn app_id(unit: &str) -> Option<String> {
    let rest = unit.strip_prefix("app-")?.strip_suffix(".scope")?;
    let rest = rest
        .strip_prefix("gnome-")
        .or_else(|| rest.strip_prefix("flatpak-"))
        .unwrap_or(rest);
    let (id, number) = rest.rsplit_once('-')?;
    number
        .chars()
        .all(|c| c.is_ascii_digit())
        .then(|| unescape_unit(id))
}

/// The processes above this one, nearest first.
fn ancestors<'a>(facts: &Facts, all: &'a HashMap<u32, Facts>) -> impl Iterator<Item = &'a Facts> {
    let mut seen = HashSet::from([facts.pid]);
    std::iter::successors(all.get(&facts.ppid), |f| all.get(&f.ppid))
        .take_while(move |f| seen.insert(f.pid))
}

/// The launcher name of an app scope. A scope with no launcher file takes the name
/// of the app scope its processes are linked to, parent to child (S5).
fn app_name(facts: &Facts, all: &HashMap<u32, Facts>, catalog: &mut dyn Catalog) -> Option<String> {
    let mut of = |unit: &str| Some(capital(&catalog.desktop_name(&app_id(unit)?)?));
    app_id(&facts.unit)?;
    if let Some(name) = of(&facts.unit) {
        return Some(name);
    }
    let mut others: Vec<&Facts> = all.values().collect();
    others.sort_by_key(|f| f.pid);
    for member in others.iter().filter(|f| f.unit == facts.unit) {
        if let Some(name) = ancestors(member, all).find_map(|a| of(&a.unit)) {
            return Some(name);
        }
    }
    others.iter().find_map(|other| {
        ancestors(other, all)
            .any(|a| a.unit == facts.unit)
            .then(|| of(&other.unit))
            .flatten()
    })
}

fn override_name(facts: &Facts) -> Option<&'static str> {
    match (facts.comm.as_str(), facts.program()) {
        ("(sd-pam)", _) => Some("Login session helper"),
        (_, "gnome-shell-calendar-server") => Some("GNOME calendar helper"),
        _ => None,
    }
}

fn unit_name(facts: &Facts, catalog: &mut dyn Catalog) -> Option<String> {
    let unit = facts.unit.as_str();
    let catch_all = matches!(unit, "dbus.service" | "gnome-terminal-server.service")
        || unit.starts_with("run-")
        || unit.starts_with("user@");
    let plain = unit.strip_suffix(".service")?;
    if !facts.user_unit || catch_all {
        return None;
    }
    let description = catalog
        .unit(unit)
        // A temporary unit's description can be a whole command line.
        .filter(|info| !info.transient)
        .and_then(|info| info.description);
    Some(match description {
        // Unit descriptions are titles already; only a long one loses its aside.
        Some(text) => {
            let text = text.trim();
            let aside = text.find(" (").filter(|_| text.chars().count() > 60);
            capital(&text[..aside.unwrap_or(text.len())])
        }
        None => unescape_unit(plain),
    })
}

fn script_name(script: &Script) -> String {
    let (path, project) = match script {
        Script::Module(module) => return format!("Python module {module}"),
        Script::File { path, project } => (path, project),
    };
    if let Some(project) = project {
        return tidy_project(project);
    }
    let mut parts = path.rsplit('/');
    let file = parts.next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let generic = matches!(
        stem,
        "index" | "main" | "cli" | "server" | "app" | "run" | "__main__"
    );
    match parts.next() {
        Some(folder) if generic && !folder.is_empty() => tidy_project(folder),
        _ => tidy_project(stem),
    }
}

fn app_id_name(id: &str, catalog: &mut dyn Catalog) -> String {
    if let Some(name) = catalog.desktop_name(id) {
        return capital(&name);
    }
    let last = id.rsplit('.').next().unwrap_or(id);
    match id {
        "org.gnome.Shell.Notifications" => "GNOME notifications helper".into(),
        "org.gnome.ScreenSaver" => "GNOME screen saver helper".into(),
        _ if id.starts_with("org.gnome.") => format!("GNOME {last}"),
        _ => last.into(),
    }
}

/// The shipped rule list, for programs no other source knows.
fn rule_name(facts: &Facts) -> Option<&'static str> {
    let program = facts.program();
    let script = match &facts.script {
        Some(Script::File { path, .. }) => path,
        _ => "",
    };
    let anywhere = [facts.exe.as_str(), program, &facts.argv0, script]
        .join(" ")
        .to_lowercase();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| program.starts_with(p));
    Some(
        if facts.exe.contains("/claude/versions/")
            || facts.exe.contains("/claude-code/")
            || program == "claude"
        {
            "Claude Code agent"
        } else if starts(&["claude-desktop", "cowork-linux"]) {
            "Claude desktop"
        } else if anywhere.contains("omniroute") {
            "Part of OmniRoute"
        } else if starts(&["ollama"]) {
            "Ollama"
        } else if starts(&["chrome_crashpad", "chrome-sandbox"]) {
            "Chrome helper"
        } else if starts(&["gnome-shell"]) {
            "GNOME Shell"
        } else if starts(&["pipewire", "wireplumber", "pulseaudio"]) {
            "Sound system"
        } else if starts(&["ibus"]) {
            "Keyboard input (IBus)"
        } else if starts(&["gvfs"]) {
            "File access helper (GVfs)"
        } else if starts(&["xdg-"]) {
            "Desktop integration helper"
        } else if anywhere.contains("mempalace") {
            "MemPalace memory server"
        } else {
            return None;
        },
    )
}

/// Who started this process, by the nearest ancestor that means something.
fn parent_name(
    facts: &Facts,
    all: &HashMap<u32, Facts>,
    catalog: &mut dyn Catalog,
    use_rules: bool,
) -> Option<String> {
    for ancestor in ancestors(facts, all) {
        let owner = app_name(ancestor, all, catalog).or_else(|| {
            let shipped = override_name(ancestor).or_else(|| rule_name(ancestor));
            shipped.filter(|_| use_rules).map(Into::into)
        });
        if let Some(owner) = owner {
            return Some(if owner.starts_with("Part of ") {
                owner
            } else {
                format!("Part of {owner}")
            });
        }
        if ancestor.program().starts_with("gnome-terminal") {
            return Some("Started from Terminal".into());
        }
    }
    facts
        .unit
        .starts_with("vte-spawn-")
        .then(|| "Started from Terminal".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        desktop: Vec<(&'static str, &'static str)>,
        units: Vec<(&'static str, Option<&'static str>, bool)>,
        packages: Vec<(&'static str, &'static str)>,
    }

    impl Catalog for Fake {
        fn desktop_name(&mut self, app_id: &str) -> Option<String> {
            let found = self.desktop.iter().find(|(id, _)| *id == app_id)?;
            Some(found.1.into())
        }
        fn unit(&mut self, unit: &str) -> Option<UnitInfo> {
            let found = self.units.iter().find(|(u, ..)| *u == unit)?;
            Some(UnitInfo {
                description: found.1.map(Into::into),
                transient: found.2,
            })
        }
        fn package_description(&mut self, exe: &str) -> Option<String> {
            let found = self.packages.iter().find(|(e, _)| *e == exe)?;
            Some(found.1.into())
        }
    }

    fn process(pid: u32, ppid: u32, exe: &str, unit: &str) -> Facts {
        Facts {
            pid,
            ppid,
            comm: exe.rsplit('/').next().unwrap().chars().take(15).collect(),
            exe: exe.into(),
            unit: unit.into(),
            user_unit: true,
            ..Facts::default()
        }
    }

    fn file(path: &str, project: Option<&str>) -> Option<Script> {
        Some(Script::File {
            path: path.into(),
            project: project.map(Into::into),
        })
    }

    /// Names the first process given; the others are its relatives.
    fn run(fake: &mut Fake, processes: &[Facts], use_rules: bool) -> (String, Source) {
        let all = processes.iter().map(|f| (f.pid, f.clone())).collect();
        let named = name(&processes[0], &all, fake, &HashMap::new(), use_rules);
        (named.name, named.source)
    }

    fn one(fake: &mut Fake, facts: Facts) -> (String, Source) {
        run(fake, &[facts], true)
    }

    const VTE: &str = "vte-spawn-ab.scope";

    #[test]
    fn app_scope_uses_the_desktop_name() {
        let mut fake = Fake {
            desktop: vec![("google-chrome", "Google Chrome")],
            ..Fake::default()
        };
        let got = one(
            &mut fake,
            process(
                2,
                1,
                "/opt/google/chrome/chrome",
                r"app-gnome-google\x2dchrome-42.scope",
            ),
        );
        assert_eq!(got, ("Google Chrome".into(), Source::App));
    }

    #[test]
    fn launcher_names_start_with_a_capital() {
        let mut fake = Fake {
            desktop: vec![("x", "gnome-disk-utility notifier")],
            ..Fake::default()
        };
        let got = one(
            &mut fake,
            process(2, 1, "/usr/libexec/x", "app-gnome-x-4.scope"),
        );
        assert_eq!(got.0, "Gnome-disk-utility notifier");
    }

    #[test]
    fn an_app_split_across_scopes_is_one_app() {
        let mut fake = Fake {
            desktop: vec![("com.anthropic.Claude", "Claude")],
            ..Fake::default()
        };
        let parent = process(
            2,
            1,
            "/usr/lib/claude-desktop/claude-desktop",
            r"app-gnome-claude\x2ddesktop-7.scope",
        );
        let child = process(
            3,
            2,
            "/usr/lib/claude-desktop/claude-desktop",
            "app-com.anthropic.Claude-9.scope",
        );
        // Either side of the link may be the one without a launcher file.
        let got = run(&mut fake, &[parent.clone(), child.clone()], true);
        assert_eq!(got, ("Claude".into(), Source::App));
        let mut fake = Fake {
            desktop: vec![("claude-desktop", "Claude desktop")],
            ..Fake::default()
        };
        let got = run(&mut fake, &[child, parent], true);
        assert_eq!(got, ("Claude desktop".into(), Source::App));
    }

    #[test]
    fn override_list_beats_unit_and_package() {
        let mut fake = Fake {
            packages: vec![(
                "/usr/libexec/gnome-shell-calendar-server",
                "graphical shell for GNOME",
            )],
            ..Fake::default()
        };
        let got = one(
            &mut fake,
            process(
                2,
                1,
                "/usr/libexec/gnome-shell-calendar-server",
                "dbus.service",
            ),
        );
        assert_eq!(got, ("GNOME calendar helper".into(), Source::Override));
        let pam = Facts {
            comm: "(sd-pam)".into(),
            ..process(3, 1, "", "init.scope")
        };
        assert_eq!(
            one(&mut fake, pam),
            ("Login session helper".into(), Source::Override)
        );
    }

    #[test]
    fn user_units_but_not_catch_all_ones() {
        let mut fake = Fake {
            units: vec![
                ("omniroute.service", Some("OmniRoute gateway"), false),
                ("run-u7.service", Some("/bin/x --token abc"), true),
                (r"my\x2dtool.service", Some("secret command line"), true),
                ("dbus.service", Some("D-Bus User Message Bus"), false),
            ],
            ..Fake::default()
        };
        let node = "/usr/bin/node";
        assert_eq!(
            one(&mut fake, process(2, 1, node, "omniroute.service")),
            ("OmniRoute gateway".into(), Source::Unit)
        );
        // A temporary unit's description can be a whole command line.
        assert_eq!(
            one(&mut fake, process(2, 1, node, r"my\x2dtool.service")),
            ("my-tool".into(), Source::Unit)
        );
        for catch_all in [
            "dbus.service",
            "run-u7.service",
            "gnome-terminal-server.service",
        ] {
            assert_eq!(
                one(&mut fake, process(2, 1, "/opt/x", catch_all)).1,
                Source::Unknown
            );
        }
    }

    #[test]
    fn only_a_long_unit_description_loses_its_aside() {
        let mut fake = Fake {
            units: vec![
                (
                    "a.service",
                    Some("Portal service (GTK/GNOME implementation)"),
                    false,
                ),
                (
                    "b.service",
                    Some("ydotoold, a virtual input daemon (needed for typing on Wayland)"),
                    false,
                ),
            ],
            ..Fake::default()
        };
        let mut of = |unit| one(&mut fake, process(2, 1, "/opt/x", unit)).0;
        assert_eq!(of("a.service"), "Portal service (GTK/GNOME implementation)");
        assert_eq!(of("b.service"), "Ydotoold, a virtual input daemon");
    }

    #[test]
    fn scripts_are_named_by_project_or_file() {
        let mut fake = Fake::default();
        let node = |script| Facts {
            script,
            ..process(2, 1, "/usr/bin/node", VTE)
        };
        let got = one(
            &mut fake,
            node(file(
                "/a/node_modules/@playwright/mcp/cli.js",
                Some("@playwright/mcp"),
            )),
        );
        assert_eq!(got, ("Playwright MCP".into(), Source::Script));
        let got = one(&mut fake, node(file("/a/start_server.py", None)));
        assert_eq!(got, ("Start Server".into(), Source::Script));
        let got = one(&mut fake, node(file("/a/watcher/index.js", None)));
        assert_eq!(got, ("Watcher".into(), Source::Script));
        let got = one(&mut fake, node(Some(Script::Module("http.server".into()))));
        assert_eq!(got, ("Python module http.server".into(), Source::Script));
    }

    #[test]
    fn shells_and_interpreters_use_the_parent_chain_before_the_package() {
        let mut fake = Fake {
            packages: vec![
                ("/usr/bin/bash", "GNU Bourne Again SHell"),
                ("/usr/bin/dash", "POSIX-compliant shell"),
            ],
            desktop: vec![("com.anthropic.Claude", "Claude")],
            ..Fake::default()
        };
        let shell = process(2, 1, "/usr/bin/bash", VTE);
        assert_eq!(
            one(&mut fake, shell),
            ("Started from Terminal".into(), Source::Parent)
        );

        let dash = process(3, 2, "/usr/bin/dash", "x.scope");
        let owner = process(
            2,
            1,
            "/usr/lib/claude-desktop/claude-desktop",
            "app-com.anthropic.Claude-9.scope",
        );
        assert_eq!(
            run(&mut fake, &[dash.clone(), owner], true),
            ("Part of Claude".into(), Source::Parent)
        );

        // With no parent to speak of, the package is still better than nothing.
        let lone = process(3, 1, "/usr/bin/dash", "x.scope");
        assert_eq!(
            one(&mut fake, lone),
            ("POSIX-compliant shell".into(), Source::Package)
        );
    }

    #[test]
    fn gjs_is_named_by_its_app_id() {
        let mut fake = Fake {
            packages: vec![(
                "/usr/bin/gjs-console",
                "Mozilla-based javascript bindings for GNOME",
            )],
            ..Fake::default()
        };
        let gjs = |id: &str| Facts {
            app_arg: Some(id.into()),
            ..process(2, 1, "/usr/bin/gjs-console", "dbus.service")
        };
        assert_eq!(
            one(&mut fake, gjs("org.gnome.Shell.Notifications")),
            ("GNOME notifications helper".into(), Source::AppArg)
        );
        assert_eq!(
            one(&mut fake, gjs("org.gnome.ScreenSaver")).0,
            "GNOME screen saver helper"
        );
        assert_eq!(one(&mut fake, gjs("com.example.Weather")).0, "Weather");
    }

    #[test]
    fn package_then_rules_then_parent_then_unknown() {
        let mut fake = Fake {
            packages: vec![(
                "/usr/libexec/goa-daemon",
                "online accounts service (daemon) - background part",
            )],
            ..Fake::default()
        };
        let got = one(
            &mut fake,
            process(2, 1, "/usr/libexec/goa-daemon", "dbus.service"),
        );
        assert_eq!(got, ("Online accounts service".into(), Source::Package));

        // A Claude Code agent in a terminal: the rule beats the parent chain.
        let claude = Facts {
            comm: "claude".into(),
            ..process(3, 1, "/home/u/.local/share/claude/versions/2.1.0", VTE)
        };
        assert_eq!(
            one(&mut fake, claude.clone()),
            ("Claude Code agent".into(), Source::Rule)
        );
        assert_eq!(
            run(&mut fake, std::slice::from_ref(&claude), false),
            ("Started from Terminal".into(), Source::Parent)
        );

        let helper = process(4, 3, "/home/u/bin/helper", "x.scope");
        assert_eq!(
            run(&mut fake, &[helper, claude], true).0,
            "Part of Claude Code agent"
        );

        let got = one(&mut fake, process(5, 1, "/opt/thing", "x.scope"));
        assert_eq!(got, ("Unknown: thing".into(), Source::Unknown));
    }

    #[test]
    fn a_user_given_name_wins() {
        let facts = Facts {
            script: file("/a/b/job.py", None),
            ..process(2, 1, "/usr/bin/python3.10", VTE)
        };
        let user = HashMap::from([(facts.user_key(), "Nightly job".to_string())]);
        let got = name(&facts, &HashMap::new(), &mut Fake::default(), &user, true);
        assert_eq!(
            (got.name.as_str(), got.source),
            ("Nightly job", Source::User)
        );
    }

    #[test]
    fn name_keys_hold_no_path_or_argument() {
        // No interpreter in the key, so an upgrade keeps the name.
        let script = |path, project| Facts {
            script: file(path, project),
            ..process(2, 1, "/usr/bin/python3.10", VTE)
        };
        assert_eq!(script("/a/b/job.py", None).user_key(), "script:job.py");
        assert_eq!(
            script("/a/x/index.js", Some("alpha")).user_key(),
            "script:alpha/index.js"
        );
        // Moving a project keeps the name; another project does not share it.
        assert_eq!(
            script("/b/index.js", Some("alpha")).user_key(),
            "script:alpha/index.js"
        );
        assert_ne!(
            script("/a/y/index.js", Some("beta")).user_key(),
            "script:alpha/index.js"
        );
        let editor = process(3, 1, "/usr/bin/gedit", VTE);
        assert_eq!(editor.user_key(), "program:gedit");
        let gjs = Facts {
            app_arg: Some("org.gnome.ScreenSaver".into()),
            ..process(4, 1, "/usr/bin/gjs-console", VTE)
        };
        assert_eq!(gjs.user_key(), "app:org.gnome.ScreenSaver");
    }

    #[test]
    fn script_arguments_never_include_inline_code() {
        use ScriptArgument::{Module, Path};
        assert_eq!(
            script_argument(&["python3", "-u", "a.py", "x"]),
            Some(Path("a.py"))
        );
        assert_eq!(
            script_argument(&["node", "--require", "r.js", "s.js"]),
            Some(Path("s.js"))
        );
        assert_eq!(
            script_argument(&["python3", "-m", "http.server"]),
            Some(Module("http.server"))
        );
        for inline in [
            &["python3", "-c", "password='x'"][..],
            &["bash", "-lc", "echo secret"],
            &["node", "-e", "x()"],
            &["python3", "-m", "bad module"],
            &["node"],
        ] {
            assert_eq!(script_argument(inline), None, "{inline:?}");
        }
    }

    #[test]
    fn only_reverse_domain_app_ids_are_accepted() {
        assert_eq!(
            app_id_argument(&[
                "gjs-console",
                "/usr/share/gnome-shell/org.gnome.ScreenSaver"
            ]),
            Some("org.gnome.ScreenSaver")
        );
        for other in [
            "ding.extension.js",
            "/home/u/report.final.pdf",
            "--token=abc",
            "org.x",
            "org.a b.c",
        ] {
            assert_eq!(app_id_argument(&["gjs-console", other]), None, "{other}");
        }
    }

    #[test]
    fn text_is_tidied() {
        assert_eq!(
            tidy_description("evolution data server (private)"),
            "Evolution data server"
        );
        assert_eq!(
            tidy_description("PipeWire Media Session Manager."),
            "PipeWire Media Session Manager"
        );
        assert_eq!(
            tidy_description("a very long description of something that goes on and on forever"),
            "A very long description of something"
        );
        assert_eq!(
            tidy_description("service to manage online accounts for the desktop"),
            "Service to manage online accounts"
        );
        assert_eq!(tidy_project("@playwright/mcp"), "Playwright MCP");
        // Lowercase on purpose stays; an ordinary lowercase word gets a capital.
        assert_eq!(tidy_project("n8n"), "n8n");
        assert_eq!(tidy_description("n8n automation"), "n8n automation");
        assert_eq!(tidy_description("iBus daemon"), "iBus daemon");
        assert_eq!(
            tidy_description("gnome-disk-utility plugin"),
            "Gnome-disk-utility plugin"
        );
        assert_eq!(tidy_project("claude-code"), "Claude Code");
    }

    #[test]
    fn programs_and_kinds() {
        let versioned = Facts {
            comm: "claude".into(),
            ..process(1, 0, "/x/versions/2.1.0", "")
        };
        assert_eq!(versioned.program(), "claude");
        assert!(is_shell("bash") && is_shell("dash") && !is_shell("ssh"));
        assert!(is_interpreter("python3.10") && is_interpreter("node"));
        assert!(!is_interpreter("python-helper") && !is_interpreter("gjs-console"));
    }
}
