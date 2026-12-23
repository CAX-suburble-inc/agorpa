//! Chrome tabs as the Chrome host reports them. Held in memory only: domains, never
//! URLs or titles.

use crate::store::is_domain;
use std::collections::HashMap;

/// (tab ID, domain, active, playing audio, asleep, last used in ms since 1970)
pub type TabRow = (i64, String, bool, bool, bool, u64);

/// Fixed words the host may answer with; anything else is dropped.
pub const TAB_OUTCOMES: [&str; 9] = [
    "slept",
    "gone",
    "failed",
    "refused-active",
    "refused-audible",
    "refused-asleep",
    "refused-protected",
    "refused-changed",
    "refused-recent",
];

const MOST_HOSTS: usize = 8;
const MOST_TABS: usize = 1000;
const RECENT_MS: u64 = 60_000;

struct Tab {
    domain: String,
    active: bool,
    audible: bool,
    asleep: bool,
    last_used: u64,
}

/// Why a tab may not be slept, or the domain to send with the command.
#[derive(Debug, PartialEq)]
pub enum TabTarget {
    Ready(String),
    UnknownTab,
    /// Not a web page, or a domain the store would not accept.
    NoDomain,
    Active,
    Audible,
    Asleep,
    Recent,
}

/// One connected host, which is one running Chrome.
#[derive(Default)]
struct Browser {
    tabs: HashMap<i64, Tab>,
    /// When a tab was left. Chrome's own "last used" is when it became active.
    used: HashMap<i64, u64>,
}

#[derive(Default)]
pub struct Tabs {
    /// Keyed by the host's bus name.
    browsers: HashMap<String, Browser>,
}

impl Tabs {
    fn browser(&mut self, host: &str) -> Option<&mut Browser> {
        if !self.browsers.contains_key(host) && self.browsers.len() >= MOST_HOSTS {
            return None;
        }
        Some(self.browsers.entry(host.to_owned()).or_default())
    }

    pub fn hello(&mut self, host: &str) {
        self.browser(host);
    }

    /// The whole list, replacing what this host said before.
    pub fn report(&mut self, host: &str, rows: Vec<TabRow>, now_ms: u64) {
        let Some(browser) = self.browser(host) else {
            return;
        };
        for row in &rows {
            let left = !row.2 && browser.tabs.get(&row.0).is_some_and(|t| t.active);
            if left {
                browser.used.insert(row.0, now_ms);
            }
        }
        browser.tabs = rows
            .into_iter()
            .take(MOST_TABS)
            .map(|(id, domain, active, audible, asleep, last_used)| {
                let domain = if is_domain(&domain) {
                    domain
                } else {
                    String::new()
                };
                let tab = Tab {
                    domain,
                    active,
                    audible,
                    asleep,
                    last_used,
                };
                (id, tab)
            })
            .collect();
        browser.used.retain(|id, _| browser.tabs.contains_key(id));
    }

    /// Chrome gives a sleeping tab a new ID.
    pub fn replaced(&mut self, host: &str, old: i64, new: i64) {
        let Some(browser) = self.browsers.get_mut(host) else {
            return;
        };
        if let Some(tab) = browser.tabs.remove(&old) {
            browser.tabs.insert(new, tab);
        }
        if let Some(when) = browser.used.remove(&old) {
            browser.used.insert(new, when);
        }
    }

    pub fn gone(&mut self, host: &str) {
        self.browsers.remove(host);
    }

    pub fn hosts(&self) -> Vec<String> {
        self.browsers.keys().cloned().collect()
    }

    /// (host, then the row as reported), for tests to read.
    pub fn rows(&self) -> Vec<(String, i64, String, bool, bool, bool, u64)> {
        self.browsers
            .iter()
            .flat_map(|(host, b)| {
                b.tabs.iter().map(move |(&id, t)| {
                    (
                        host.clone(),
                        id,
                        t.domain.clone(),
                        t.active,
                        t.audible,
                        t.asleep,
                        t.last_used,
                    )
                })
            })
            .collect()
    }

    /// Checked just before asking for a sleep. The extension checks again.
    pub fn target(&self, host: &str, id: i64, now_ms: u64) -> TabTarget {
        let Some(browser) = self.browsers.get(host) else {
            return TabTarget::UnknownTab;
        };
        let Some(tab) = browser.tabs.get(&id) else {
            return TabTarget::UnknownTab;
        };
        let used = browser
            .used
            .get(&id)
            .copied()
            .unwrap_or(0)
            .max(tab.last_used);
        if tab.domain.is_empty() {
            TabTarget::NoDomain
        } else if tab.active {
            TabTarget::Active
        } else if tab.audible {
            TabTarget::Audible
        } else if tab.asleep {
            TabTarget::Asleep
        } else if now_ms.saturating_sub(used) < RECENT_MS {
            TabTarget::Recent
        } else {
            TabTarget::Ready(tab.domain.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 10_000_000;

    fn row(id: i64, domain: &str) -> TabRow {
        (id, domain.into(), false, false, false, NOW - RECENT_MS)
    }

    fn one(row: TabRow) -> Tabs {
        let mut tabs = Tabs::default();
        tabs.report(":1.7", vec![row], NOW);
        tabs
    }

    #[test]
    fn only_an_idle_web_tab_may_be_slept() {
        let ready = one(row(1, "example.com"));
        assert_eq!(
            ready.target(":1.7", 1, NOW),
            TabTarget::Ready("example.com".into())
        );
        assert_eq!(ready.target(":1.7", 2, NOW), TabTarget::UnknownTab);
        assert_eq!(ready.target(":1.8", 1, NOW), TabTarget::UnknownTab);
        let mut active = row(1, "example.com");
        active.2 = true;
        let mut audible = row(1, "example.com");
        audible.3 = true;
        let mut asleep = row(1, "example.com");
        asleep.4 = true;
        let mut recent = row(1, "example.com");
        recent.5 = NOW - RECENT_MS + 1;
        for (tab, why) in [
            (active, TabTarget::Active),
            (audible, TabTarget::Audible),
            (asleep, TabTarget::Asleep),
            (recent, TabTarget::Recent),
            (row(1, ""), TabTarget::NoDomain),
        ] {
            assert_eq!(one(tab).target(":1.7", 1, NOW), why);
        }
    }

    #[test]
    fn nothing_but_a_domain_is_kept() {
        for text in [
            "https://example.com/private",
            "example.com/private",
            "Secret report - Google Chrome",
            "/home/x/plans.html",
            "user@example.com",
        ] {
            let tabs = one(row(1, text));
            assert_eq!(tabs.rows()[0].2, "", "{text}");
        }
    }

    #[test]
    fn a_tab_just_left_counts_as_used() {
        let mut front = row(1, "example.com");
        front.2 = true;
        let mut tabs = one(front);
        tabs.report(":1.7", vec![row(1, "example.com")], NOW);
        assert_eq!(tabs.target(":1.7", 1, NOW + 1), TabTarget::Recent);
        tabs.report(":1.7", vec![row(1, "example.com")], NOW + RECENT_MS);
        assert!(matches!(
            tabs.target(":1.7", 1, NOW + RECENT_MS),
            TabTarget::Ready(_)
        ));
    }

    #[test]
    fn a_tab_keeps_its_record_under_a_new_id() {
        let mut front = row(1, "example.com");
        front.2 = true;
        let mut tabs = one(front);
        tabs.report(":1.7", vec![row(1, "example.com")], NOW);
        tabs.replaced(":1.7", 1, 9);
        assert_eq!(tabs.target(":1.7", 1, NOW), TabTarget::UnknownTab);
        assert_eq!(tabs.target(":1.7", 9, NOW + 1), TabTarget::Recent);
    }

    #[test]
    fn a_host_that_leaves_takes_its_tabs_and_hosts_are_limited() {
        let mut tabs = one(row(1, "example.com"));
        tabs.gone(":1.7");
        assert!(tabs.rows().is_empty());
        for n in 0..MOST_HOSTS + 3 {
            tabs.report(&format!(":2.{n}"), vec![row(1, "example.com")], NOW);
        }
        assert_eq!(tabs.hosts().len(), MOST_HOSTS);
    }
}
