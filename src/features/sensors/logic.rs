//! Coverage and state closing for one sensor (contract S5). Pure: rows come in, the
//! changes to write come out.

use std::collections::BTreeMap;

/// One `sensor_coverage` row; `dirty` when it must be written back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cov {
    pub boot: String,
    pub start: i64,
    pub end: i64,
    pub dirty: bool,
}

/// The open (unclosed) state of one stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub ext_id: String,
    pub ts: i64,
    pub off: i32,
}

/// A state row to close with this duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub ext_id: String,
    pub dur: i64,
    pub ts: i64,
    pub off: i32,
}

/// Open states and known coverage of one sensor while its files are read.
#[derive(Debug)]
pub struct Pass {
    timeout_ms: i64,
    open: BTreeMap<String, Open>,
    covs: Vec<Cov>,
}

impl Pass {
    /// `pulse_s` from the sensor's manifest; no pulse for twice that is a timeout.
    #[must_use]
    pub fn new(pulse_s: u32, open: BTreeMap<String, Open>) -> Pass {
        Pass {
            timeout_ms: 2 * i64::from(pulse_s) * 1000,
            open,
            covs: Vec::new(),
        }
    }

    /// Earliest start of an open state, so the caller loads the coverage around it.
    #[must_use]
    pub fn oldest_open(&self) -> Option<i64> {
        self.open.values().map(|o| o.ts).min()
    }

    /// Add coverage rows read from the DB; ones already known are kept as they are.
    pub fn add_covs(&mut self, rows: Vec<Cov>) {
        for r in rows {
            if !self.covs.iter().any(|c| c.start == r.start) {
                self.covs.push(r);
            }
        }
    }

    /// The coverage row a state starting at `ts` lives in.
    fn row_of(&self, ts: i64) -> Option<&Cov> {
        self.covs
            .iter()
            .filter(|c| c.start <= ts)
            .max_by_key(|c| c.start)
    }

    /// End of a state starting at `ts` that is closed at `at`: `at`, or the end of its
    /// coverage row when a pulse timeout lies in between.
    fn end_for(&self, ts: i64, at: i64) -> i64 {
        match self.row_of(ts) {
            Some(r) if at - r.end > self.timeout_ms => r.end.max(ts),
            _ => at,
        }
    }

    fn close(&mut self, stream: &str, at: i64) -> Option<Close> {
        let prev = self.open.remove(stream)?;
        let end = self.end_for(prev.ts, at);
        Some(Close {
            dur: (end - prev.ts).max(0),
            ext_id: prev.ext_id,
            ts: prev.ts,
            off: prev.off,
        })
    }

    fn close_all(&mut self, at: i64) -> Vec<Close> {
        let streams: Vec<String> = self.open.keys().cloned().collect();
        streams.iter().filter_map(|s| self.close(s, at)).collect()
    }

    /// A pulse extends its boot's newest row when within the timeout, else starts one.
    pub fn pulse(&mut self, boot: &str, ts: i64) {
        if self
            .covs
            .iter()
            .any(|c| c.boot == boot && c.start <= ts && ts <= c.end)
        {
            return;
        }
        let timeout = self.timeout_ms;
        let newest = self
            .covs
            .iter_mut()
            .filter(|c| c.boot == boot && c.start <= ts)
            .max_by_key(|c| c.start);
        match newest {
            Some(c) if ts - c.end <= timeout => {
                c.end = c.end.max(ts);
                c.dirty = true;
            }
            _ => self.covs.push(Cov {
                boot: boot.to_owned(),
                start: ts,
                end: ts,
                dirty: true,
            }),
        }
    }

    /// A new writer started: every earlier state ends, and coverage restarts here.
    pub fn start(&mut self, boot: &str, ts: i64) -> Vec<Close> {
        let closed = self.close_all(ts);
        if !self.covs.iter().any(|c| c.start == ts) {
            self.covs.push(Cov {
                boot: boot.to_owned(),
                start: ts,
                end: ts,
                dirty: true,
            });
        }
        closed
    }

    /// The writer stopped: coverage reaches `ts`, every open state ends there.
    pub fn stop(&mut self, boot: &str, ts: i64) -> Vec<Close> {
        self.pulse(boot, ts);
        self.close_all(ts)
    }

    /// A new state of `stream` closes the previous one and becomes the open one.
    pub fn state(&mut self, stream: &str, open: Open) -> Option<Close> {
        let closed = self.close(stream, open.ts);
        self.open.insert(stream.to_owned(), open);
        closed
    }

    /// After all lines: close every open state whose coverage timed out by `now`, at
    /// the end of that coverage.
    pub fn finish(&mut self, now: i64) -> Vec<Close> {
        let due: Vec<String> = self
            .open
            .iter()
            .filter(|(_, o)| {
                self.row_of(o.ts)
                    .is_some_and(|r| now - r.end > self.timeout_ms)
            })
            .map(|(s, _)| s.clone())
            .collect();
        due.iter().filter_map(|s| self.close(s, now)).collect()
    }

    /// Rows changed since the last call.
    pub fn take_dirty(&mut self) -> Vec<Cov> {
        self.covs
            .iter_mut()
            .filter(|c| c.dirty)
            .map(|c| {
                c.dirty = false;
                c.clone()
            })
            .collect()
    }
}
