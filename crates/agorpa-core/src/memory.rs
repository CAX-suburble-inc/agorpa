//! Memory figures, all in bytes. RAM and swap are never added together (S3).

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MemorySnapshot {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// PSI "some" 10 s average, in percent. None if the kernel does not report it.
    pub psi_some_avg10: Option<f32>,
}

impl MemorySnapshot {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    pub fn used_percent(&self) -> f64 {
        if self.total == 0 {
            return 0.0;
        }
        self.used() as f64 * 100.0 / self.total as f64
    }
}

/// A process ID can be reused; the start time makes it unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessId {
    pub pid: u32,
    pub start_time: u64,
}

/// The expensive figures. `unique` is memory no other process shares.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProcessDetail {
    pub pss: u64,
    pub unique: u64,
    pub swap: u64,
    pub swap_pss: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Process {
    pub id: ProcessId,
    pub name: String,
    pub rss: u64,
    /// None if not read yet, or the process does not allow it.
    pub detail: Option<ProcessDetail>,
}

/// Sums for a group of processes. PSS, not unique, is the group's size (S5).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GroupMemory {
    pub processes: usize,
    pub without_detail: usize,
    pub rss: u64,
    pub detail: ProcessDetail,
}

impl<'a> FromIterator<&'a Process> for GroupMemory {
    fn from_iter<T: IntoIterator<Item = &'a Process>>(processes: T) -> Self {
        let mut g = GroupMemory::default();
        for p in processes {
            g.processes += 1;
            g.rss += p.rss;
            match p.detail {
                Some(d) => {
                    g.detail.pss += d.pss;
                    g.detail.unique += d.unique;
                    g.detail.swap += d.swap;
                    g.detail.swap_pss += d.swap_pss;
                }
                None => g.without_detail += 1,
            }
        }
        g
    }
}

/// A cgroup's own accounting. `current` includes file cache.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CgroupMemory {
    pub current: u64,
    pub anon: u64,
    pub file: u64,
    /// None if swap accounting is off.
    pub swap: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_keeps_ram_and_swap_apart_and_counts_missing_detail() {
        let process = |detail| Process {
            id: ProcessId {
                pid: 1,
                start_time: 1,
            },
            name: "a".into(),
            rss: 10,
            detail,
        };
        let detail = ProcessDetail {
            pss: 7,
            unique: 5,
            swap: 3,
            swap_pss: 2,
        };
        let group: GroupMemory = [process(Some(detail)), process(None)].iter().collect();
        assert_eq!(
            group,
            GroupMemory {
                processes: 2,
                without_detail: 1,
                rss: 20,
                detail
            }
        );
    }
}
