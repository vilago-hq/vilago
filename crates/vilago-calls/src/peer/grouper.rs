//! Timed transcripts have no "done". Keep a run per speaker, queued by
//! first arrival until their clocks have been measured (#2216).
use super::{Heard, Who};
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::Instant;

const GAP_MS: u64 = 1200;

struct Run {
    who: Who,
    text: String,
    start: i128,
    end_ms: u64,
    quiet_at: Instant,
}

pub(super) struct Grouper {
    /// Caller, agent, in ms. None means zero offsets but no evidence yet
    /// that a start on one stream can be compared with the other.
    offsets: Option<[i64; 2]>,
    runs: VecDeque<Run>,
}

impl Grouper {
    pub fn new(offsets: Option<[i64; 2]>) -> Self {
        Self {
            offsets,
            runs: VecDeque::new(),
        }
    }

    pub fn next(&self) -> Option<Instant> {
        self.runs.front().map(|r| r.quiet_at)
    }

    pub fn push(&mut self, now: Instant, who: Who, text: String, start_ms: u64, end_ms: u64) {
        let quiet_at = now + Duration::from_millis(GAP_MS);
        if let Some(last) = self.runs.iter_mut().rev().find(|r| r.who == who) {
            if last.quiet_at > now && start_ms.saturating_sub(last.end_ms) < GAP_MS {
                last.text.push_str(&text);
                last.end_ms = last.end_ms.max(end_ms);
                last.quiet_at = quiet_at;
                return;
            }
            last.quiet_at = now;
        }
        let stream = usize::from(who == Who::Agent);
        let start = i128::from(start_ms) + i128::from(self.offsets.unwrap_or_default()[stream]);
        let run = Run {
            who,
            text,
            start,
            end_ms,
            quiet_at,
        };
        if self.offsets.is_some() {
            let i = self.runs.partition_point(|r| r.start <= start);
            self.runs.insert(i, run);
        } else {
            self.runs.push_back(run);
        }
    }

    /// Drain only a completed prefix. If speakers overlap, the one who
    /// began first still goes into the record first. None flushes at close.
    pub fn pop(&mut self, now: Option<Instant>) -> Option<Heard> {
        if now.is_some_and(|t| self.next().is_some_and(|at| at > t)) {
            return None;
        }
        let r = self.runs.pop_front()?;
        Some(Heard::Utterance {
            who: r.who,
            text: r.text,
            item: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_calibrated_streams_use_corrected_starts() {
        let mut g = Grouper::new(Some([50, -200]));
        let now = Instant::now();
        g.push(now, Who::Caller, "a".into(), 10, 40);
        g.push(now, Who::Agent, "b".into(), 200, 300);
        assert!(matches!(
            g.pop(None),
            Some(Heard::Utterance {
                who: Who::Agent,
                ..
            })
        ));
    }
}
