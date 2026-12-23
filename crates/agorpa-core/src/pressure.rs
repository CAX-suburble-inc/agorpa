//! When is memory under pressure? Hysteresis plus a time-until-full trend.

use crate::memory::MemorySnapshot;
use std::collections::VecDeque;
use std::time::Duration;

/// Starting values from the TRD; the Settings screen will change them later.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub enter_used_percent: f64,
    pub leave_used_percent: f64,
    pub enter_psi: f32,
    pub leave_psi: f32,
    /// Predicted to fill up sooner than this counts as pressure.
    pub full_within: Duration,
    pub trend_window: Duration,
    /// Shorter histories give no prediction, so one spike cannot.
    pub trend_min_span: Duration,
    /// Time between scans.
    pub calm_interval: Duration,
    /// Under pressure but memory is steady (or filling slowly): no need to rush.
    pub steady_pressure_interval: Duration,
    /// Under pressure and filling: predicted full within `climbing_within`.
    pub pressure_interval: Duration,
    pub climbing_within: Duration,
    pub detail_every: Duration,
    pub detail_rss_change: u64,
    pub detail_max_age: Duration,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enter_used_percent: 85.0,
            leave_used_percent: 75.0,
            enter_psi: 10.0,
            leave_psi: 5.0,
            full_within: Duration::from_secs(60),
            trend_window: Duration::from_secs(60),
            trend_min_span: Duration::from_secs(10),
            calm_interval: Duration::from_secs(6),
            steady_pressure_interval: Duration::from_secs(5),
            pressure_interval: Duration::from_secs(2),
            climbing_within: Duration::from_secs(5 * 60),
            detail_every: Duration::from_secs(30),
            detail_rss_change: 4 * 1024 * 1024,
            detail_max_age: Duration::from_secs(300),
        }
    }
}

impl Settings {
    /// How long to wait before the next scan.
    pub fn interval(&self, under_pressure: bool, time_until_full: Option<Duration>) -> Duration {
        if !under_pressure {
            self.calm_interval
        } else if time_until_full.is_some_and(|t| t < self.climbing_within) {
            self.pressure_interval
        } else {
            self.steady_pressure_interval
        }
    }

    /// Should a process's detail figures be read again?
    pub fn detail_is_stale(&self, rss_then: u64, rss_now: u64, age: Duration) -> bool {
        rss_then.abs_diff(rss_now) > self.detail_rss_change || age > self.detail_max_age
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub under_pressure: bool,
    pub time_until_full: Option<Duration>,
}

#[derive(Debug, Default)]
pub struct Monitor {
    pub settings: Settings,
    samples: VecDeque<(Duration, u64)>,
    under_pressure: bool,
}

impl Monitor {
    /// `at` is time since any fixed start, from a clock that never goes back.
    pub fn update(&mut self, at: Duration, snapshot: &MemorySnapshot) -> Reading {
        self.samples.push_back((at, snapshot.available));
        let window = self.settings.trend_window;
        while self.samples.front().is_some_and(|&(t, _)| t + window < at) {
            self.samples.pop_front();
        }

        let s = &self.settings;
        let time_until_full = self.time_until_full();
        let filling = time_until_full.is_some_and(|t| t < s.full_within);
        let used = snapshot.used_percent();
        let psi = snapshot.psi_some_avg10;

        self.under_pressure = if self.under_pressure {
            filling || used >= s.leave_used_percent || psi.is_some_and(|p| p >= s.leave_psi)
        } else {
            filling || used >= s.enter_used_percent || psi.is_some_and(|p| p > s.enter_psi)
        };
        Reading {
            under_pressure: self.under_pressure,
            time_until_full,
        }
    }

    /// Least-squares line through the available-memory samples, extended to zero.
    /// None while memory is not falling.
    fn time_until_full(&self) -> Option<Duration> {
        let &(first, _) = self.samples.front()?;
        let &(last, available) = self.samples.back()?;
        if last - first < self.settings.trend_min_span {
            return None;
        }
        let n = self.samples.len() as f64;
        let points = || {
            self.samples
                .iter()
                .map(|&(t, a)| ((t - first).as_secs_f64(), a as f64))
        };
        let mean_t = points().map(|(t, _)| t).sum::<f64>() / n;
        let mean_a = points().map(|(_, a)| a).sum::<f64>() / n;
        let slope = points()
            .map(|(t, a)| (t - mean_t) * (a - mean_a))
            .sum::<f64>()
            / points().map(|(t, _)| (t - mean_t).powi(2)).sum::<f64>();
        // A nearly flat line gives a time too large for Duration: no prediction.
        if slope >= 0.0 {
            return None;
        }
        Duration::try_from_secs_f64(available as f64 / -slope).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(used: u64, psi: Option<f32>) -> MemorySnapshot {
        MemorySnapshot {
            total: 100_000,
            available: 100_000 - used * 1000,
            swap_total: 0,
            swap_used: 0,
            psi_some_avg10: psi,
        }
    }

    /// Feeds one reading every 2 s and returns the pressure state after each.
    fn states(readings: &[(u64, Option<f32>)]) -> Vec<bool> {
        let mut monitor = Monitor::default();
        // Flat trend: every step starts a new history.
        monitor.settings.trend_min_span = Duration::from_secs(3600);
        readings
            .iter()
            .enumerate()
            .map(|(i, &(used, psi))| {
                monitor
                    .update(Duration::from_secs(2 * i as u64), &snapshot(used, psi))
                    .under_pressure
            })
            .collect()
    }

    #[test]
    fn crosses_up_stays_in_the_gap_and_crosses_down() {
        let used = [70, 84, 85, 80, 75, 74, 80];
        let got = states(&used.map(|u| (u, Some(0.0))));
        assert_eq!(got, [false, false, true, true, true, false, false]);
    }

    #[test]
    fn psi_enters_and_must_drop_below_the_leave_level() {
        let psi = [10.0, 10.1, 7.0, 5.0, 4.9];
        let got = states(&psi.map(|p| (50, Some(p))));
        assert_eq!(got, [false, true, true, true, false]);
    }

    #[test]
    fn missing_psi_neither_starts_nor_holds_pressure() {
        let got = states(&[(50, None), (90, None), (70, None)]);
        assert_eq!(got, [false, true, false]);
    }

    #[test]
    fn rising_trend_counts_as_pressure_before_85_percent() {
        let mut monitor = Monitor::default();
        let mut readings = Vec::new();
        // Used climbs 1 point a second from 20%.
        for second in (0..=30).step_by(2) {
            readings.push(monitor.update(
                Duration::from_secs(second),
                &snapshot(20 + second, Some(0.0)),
            ));
        }
        // Under 10 s of history there is no prediction.
        assert_eq!(readings[4].time_until_full, None);
        // At 30 s: 50% available, falling 1% a second.
        let last = readings[15];
        assert_eq!(last.time_until_full.map(|d| d.as_secs()), Some(50));
        assert!(last.under_pressure);
        // At 16 s: 64 s left, not yet pressure.
        assert!(!readings[8].under_pressure);

        // Once the climb stops and old samples leave the window, pressure ends.
        let mut reading = last;
        for second in (32..=100).step_by(2) {
            reading = monitor.update(Duration::from_secs(second), &snapshot(50, Some(0.0)));
        }
        assert_eq!(reading.time_until_full, None);
        assert!(!reading.under_pressure);
    }

    #[test]
    fn scans_faster_only_while_memory_is_climbing() {
        let s = Settings::default();
        let secs = |n| Some(Duration::from_secs(n));
        let (calm, steady, climbing) = (6, 5, 2);
        assert_eq!(s.interval(false, None), Duration::from_secs(calm));
        // Calm stays calm even when a trend is predicted.
        assert_eq!(s.interval(false, secs(30)), Duration::from_secs(calm));
        // Pressure without a falling trend, or one that is far off: steady.
        assert_eq!(s.interval(true, None), Duration::from_secs(steady));
        assert_eq!(s.interval(true, secs(300)), Duration::from_secs(steady));
        assert_eq!(s.interval(true, secs(3600)), Duration::from_secs(steady));
        // Full within five minutes: fast.
        assert_eq!(s.interval(true, secs(299)), Duration::from_secs(climbing));
        assert_eq!(s.interval(true, secs(10)), Duration::from_secs(climbing));
    }

    #[test]
    fn detail_is_reread_on_change_or_age() {
        let s = Settings::default();
        let mb = 1024 * 1024;
        let age = Duration::from_secs;
        assert!(!s.detail_is_stale(100 * mb, 104 * mb, age(30)));
        assert!(s.detail_is_stale(100 * mb, 105 * mb, age(30)));
        assert!(s.detail_is_stale(100 * mb, 95 * mb, age(30)));
        assert!(s.detail_is_stale(100 * mb, 100 * mb, age(301)));
    }
}
