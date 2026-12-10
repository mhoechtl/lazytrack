//! Focus state machine: which window is focused, and when a focus has held long enough
//! to be written (`MIN_DWELL_MS`). Pure: times are passed in.

use super::hypr::{HyprEvent, Seed};

/// A focus is written only after it held this long; its `ts` is when it started.
pub const MIN_DWELL_MS: i64 = 1500;

/// A focused window as written. All-empty class and title = nothing focused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Window {
    pub class: String,
    pub title: String,
    pub domain: Option<String>,
    /// Workspace name.
    pub workspace: Option<String>,
}

/// Same window, maybe another title.
fn same_window(a: &Window, b: &Window) -> bool {
    a.class == b.class && a.domain == b.domain && a.workspace == b.workspace
}

/// Tracks the focused window and debounces commits.
#[derive(Debug, Default)]
pub struct Focus {
    /// Last written window.
    committed: Option<Window>,
    /// Window waiting out the dwell, with the time it got focus.
    candidate: Option<(i64, Window)>,
    /// Latest observed focus.
    current: Window,
    focused_addr: String,
    workspace: Option<String>,
}

impl Focus {
    /// Focus as reported right after a (re)connect.
    pub fn seed(&mut self, s: Seed, now_ms: i64) {
        self.focused_addr = s.addr;
        self.workspace = s.workspace;
        self.current = Window {
            class: s.class,
            title: s.title,
            domain: s.domain,
            workspace: self.workspace.clone(),
        };
        self.propose(now_ms);
    }

    pub fn on_event(&mut self, e: HyprEvent, now_ms: i64) {
        match e {
            HyprEvent::ActiveWindow {
                class,
                title,
                domain,
            } => {
                self.current = Window {
                    class,
                    title,
                    domain,
                    workspace: self.workspace.clone(),
                };
                self.propose(now_ms);
            }
            HyprEvent::ActiveWindowV2 { addr } => self.focused_addr = addr,
            HyprEvent::WindowTitleV2 { addr, title } => {
                if !addr.is_empty() && addr == self.focused_addr {
                    self.current.title = title;
                    self.propose(now_ms);
                }
            }
            HyprEvent::Workspace { name, .. } => self.workspace = Some(name),
        }
    }

    /// The latest observed focus becomes the candidate, unless it already is one or is
    /// the committed window (a switch back within the dwell writes nothing). A title
    /// change of the candidate's window keeps the candidate's start, so a title that
    /// changes faster than the dwell (a timer in a tab) still gets written.
    fn propose(&mut self, now_ms: i64) {
        if self
            .candidate
            .as_ref()
            .is_some_and(|(_, w)| *w == self.current)
        {
            return;
        }
        if self.committed.as_ref() == Some(&self.current) {
            self.candidate = None;
            return;
        }
        let start = match &self.candidate {
            Some((start, w)) if same_window(w, &self.current) => *start,
            _ => now_ms,
        };
        self.candidate = Some((start, self.current.clone()));
    }

    /// Due commit: the candidate that held [`MIN_DWELL_MS`], with its start time. Call
    /// on every wakeup.
    pub fn poll(&mut self, now_ms: i64) -> Option<(i64, Window)> {
        let due = self
            .candidate
            .as_ref()
            .is_some_and(|(start, _)| now_ms - start >= MIN_DWELL_MS);
        if !due {
            return None;
        }
        let (start, w) = self.candidate.take()?;
        self.committed = Some(w.clone());
        Some((start, w))
    }

    /// When the current candidate is due; `None` without one.
    #[must_use]
    pub fn next_deadline(&self) -> Option<i64> {
        self.candidate.as_ref().map(|(s, _)| s + MIN_DWELL_MS)
    }

    /// Forget the committed window, so the next focus is written even if unchanged
    /// (after a suspend or reconnect gap, the state must be restated).
    pub fn forget_committed(&mut self) {
        self.committed = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn active(class: &str, title: &str) -> HyprEvent {
        HyprEvent::ActiveWindow {
            class: class.to_owned(),
            title: title.to_owned(),
            domain: None,
        }
    }

    fn win(class: &str, title: &str) -> Window {
        Window {
            class: class.to_owned(),
            title: title.to_owned(),
            domain: None,
            workspace: None,
        }
    }

    fn committed_a() -> Focus {
        let mut f = Focus::default();
        f.on_event(active("a", "A"), 0);
        assert!(f.poll(MIN_DWELL_MS).is_some());
        f
    }

    #[test]
    fn rapid_switch_writes_nothing() {
        let mut f = committed_a();
        let t = 10_000;
        f.on_event(active("b", "B"), t);
        f.on_event(active("a", "A"), t + 500);
        assert_eq!(f.poll(t + 3000), None);
        assert_eq!(f.next_deadline(), None);
    }

    #[test]
    fn dwell_commits_with_start_time() {
        let mut f = committed_a();
        f.on_event(active("b", "B"), 10_000);
        assert_eq!(f.next_deadline(), Some(10_000 + MIN_DWELL_MS));
        assert_eq!(f.poll(10_000 + MIN_DWELL_MS - 1), None);
        assert_eq!(f.poll(10_000 + MIN_DWELL_MS), Some((10_000, win("b", "B"))));
        assert_eq!(f.poll(20_000), None, "committed once");
    }

    #[test]
    fn title_change_of_other_window_ignored() {
        let mut f = Focus::default();
        f.on_event(active("a", "A"), 0);
        f.on_event(
            HyprEvent::ActiveWindowV2 {
                addr: "aa".to_owned(),
            },
            0,
        );
        f.poll(MIN_DWELL_MS).unwrap();
        f.on_event(
            HyprEvent::WindowTitleV2 {
                addr: "bb".to_owned(),
                title: "other".to_owned(),
            },
            5000,
        );
        assert_eq!(f.poll(9000), None);
        f.on_event(
            HyprEvent::WindowTitleV2 {
                addr: "aa".to_owned(),
                title: "A2".to_owned(),
            },
            10_000,
        );
        assert_eq!(f.poll(12_000), Some((10_000, win("a", "A2"))));
    }

    #[test]
    fn churning_title_commits_from_first_change() {
        let mut f = committed_a();
        f.on_event(
            HyprEvent::ActiveWindowV2 {
                addr: "bb".to_owned(),
            },
            10_000,
        );
        f.on_event(active("b", "0:01"), 10_000);
        for (i, t) in [(1, 11_000), (2, 12_000)] {
            f.on_event(
                HyprEvent::WindowTitleV2 {
                    addr: "bb".to_owned(),
                    title: format!("0:0{}", i + 1),
                },
                t,
            );
        }
        assert_eq!(f.poll(12_000), Some((10_000, win("b", "0:03"))));
    }

    #[test]
    fn reconnect_seed_same_window_no_duplicate() {
        let mut f = committed_a();
        f.seed(
            Seed {
                addr: "aa".to_owned(),
                class: "a".to_owned(),
                title: "A".to_owned(),
                ..Seed::default()
            },
            10_000,
        );
        assert_eq!(f.poll(20_000), None);
    }

    #[test]
    fn seed_after_suspend_restates_same_window() {
        let mut f = committed_a();
        f.forget_committed();
        f.seed(
            Seed {
                class: "a".to_owned(),
                title: "A".to_owned(),
                ..Seed::default()
            },
            10_000,
        );
        assert_eq!(f.poll(20_000), Some((10_000, win("a", "A"))));
    }

    #[test]
    fn workspace_name_rides_on_the_next_focus() {
        let mut f = Focus::default();
        f.on_event(
            HyprEvent::Workspace {
                id: 2,
                name: "web".to_owned(),
            },
            0,
        );
        f.on_event(active("a", "A"), 0);
        let (_, w) = f.poll(MIN_DWELL_MS).unwrap();
        assert_eq!(w.workspace.as_deref(), Some("web"));
    }
}
