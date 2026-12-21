//! Bounded in-memory log ring surfaced through the dashboard.
//!
//! The subscriber writes each formatted event BOTH to stderr (console
//! behavior unchanged) and into a fixed-capacity ring. The dashboard's
//! `/api/logs` endpoint tails the ring incrementally (`since=<seq>`), so
//! the UI never polls the whole buffer and the daemon never grows memory
//! with debug verbosity — the ring drops oldest lines past the cap.

use std::collections::VecDeque;
#[cfg(feature = "full")]
use std::io::{self, Write};
use std::sync::{Mutex, OnceLock};

/// Ring capacity in lines. At debug verbosity this holds a useful tail
/// (minutes to hours of history) while bounding memory to ~hundreds of KB.
pub const RING_CAPACITY: usize = 2000;

struct Ring {
    entries: VecDeque<(u64, String)>,
    next_seq: u64,
    dropped_total: u64,
}

impl Ring {
    // Used by RingWriter (full build) and the unit test below; dead in a
    // default-feature lib build where the subscriber is never installed.
    #[allow(dead_code)]
    fn push(&mut self, line: String) {
        if self.entries.len() >= RING_CAPACITY {
            self.entries.pop_front();
            self.dropped_total += 1;
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.entries.push_back((seq, line));
    }
}

fn ring() -> &'static Mutex<Ring> {
    static RING: OnceLock<Mutex<Ring>> = OnceLock::new();
    RING.get_or_init(|| {
        Mutex::new(Ring {
            entries: VecDeque::new(),
            next_seq: 0,
            dropped_total: 0,
        })
    })
}

/// Ring-only writer: pushes formatted events into the in-memory ring WITHOUT
/// touching stderr. Used by the DEBUG layer of the tiered split — journald
/// stays cheap while full detail stays queryable via /api/logs.
/// Gated on the `full` feature — the daemon binary requires it anyway
/// (required-features on [[bin]]), and the lib-only default build has no
/// fmt subscriber to install.
#[cfg(feature = "full")]
struct RingOnly;

#[cfg(feature = "full")]
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RingOnly {
    type Writer = RingOnly;
    fn make_writer(&'a self) -> Self::Writer {
        RingOnly
    }
}

#[cfg(feature = "full")]
impl Write for RingOnly {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let line = String::from_utf8_lossy(buf);
        push_ring(&line);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// Dead in a default-feature lib build (RingOnly is `full`-gated); same
// pattern as ring() above.
#[cfg_attr(not(feature = "full"), allow(dead_code))]
fn push_ring(line: &str) {
    let line = line.trim_end_matches('\n');
    if line.is_empty() {
        return;
    }
    // Poison recovery: a panicking holder must not take the log
    // tail down with it (same pattern as the metrics seq caches).
    ring()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(line.to_string());
}

/// Install the global subscriber. Tiered sinks (owner directive 2026-12-21):
/// stderr/journald carries INFO+ — DEBUG there burned measurable CPU under
/// load (896 lines/20s on the qualification host). The in-memory ring keeps
/// the full DEBUG tail, bounded by RING_CAPACITY, queryable via /api/logs.
/// `RUST_LOG` still overrides the stderr layer (ring stays at debug).
/// Trace remains opt-in.
#[cfg(feature = "full")]
pub fn init() {
    use tracing_subscriber::prelude::*;
    let stderr_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("ramshield=info"));
    let ring_filter = tracing_subscriber::EnvFilter::new("ramshield=debug");
    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(io::stderr)
        .with_filter(stderr_filter);
    let ring_layer = tracing_subscriber::fmt::layer()
        .with_writer(RingOnly)
        .with_filter(ring_filter);
    tracing_subscriber::registry()
        .with(stderr_layer)
        .with(ring_layer)
        .init();
}

/// Tail of the ring: entries with `seq > since`, oldest first, capped at
/// `max` (defaults to the whole remainder). `level` filters by the level
/// token the fmt layer writes into every line (WARN, ERROR, ...).
pub fn tail(since_seq: u64, max: usize, level: Option<&str>) -> Vec<(u64, String)> {
    let guard = ring()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut out = Vec::new();
    for (seq, line) in guard.entries.iter().rev() {
        if *seq <= since_seq {
            break;
        }
        if let Some(want) = level {
            let token = format!(" {} ", want.to_uppercase());
            if !line.contains(&token) {
                continue;
            }
        }
        out.push((*seq, line.clone()));
        if out.len() >= max {
            break;
        }
    }
    out.reverse();
    out
}

/// Total lines evicted by the cap — surfaced in /api/logs so the operator
/// can tell a quiet system from a truncated tail.
pub fn dropped_total() -> u64 {
    ring()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .dropped_total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_caps_drops_oldest_and_tail_filters_by_seq_and_level() {
        // Fill past capacity: 2200 lines, oldest 200 evicted.
        for i in 0..2200 {
            ring().lock().unwrap().push(format!(
                "2026-12-17T00:00:00Z {} INFO line {i}",
                if i % 2 == 0 { "DEBUG" } else { " INFO " }
            ));
        }
        let g = ring().lock().unwrap();
        assert_eq!(g.entries.len(), RING_CAPACITY);
        assert_eq!(g.dropped_total, 200);
        let first = g.entries.front().unwrap().0;
        drop(g);
        // tail(since=first-1) returns the full window oldest-first.
        let all = tail(first - 1, RING_CAPACITY, None);
        assert_eq!(all.len(), RING_CAPACITY);
        assert_eq!(all[0].0, first);
        assert!(all.windows(2).all(|w| w[0].0 < w[1].0), "seqs ascend");
        // incremental: nothing new after the last seq.
        let last = all.last().unwrap().0;
        assert!(tail(last, 10, None).is_empty());
        // level filter matches only WARN-bearing lines.
        let warns = tail(first - 1, 10, Some("warn"));
        assert!(
            warns
                .iter()
                .all(|(_, l)| l.contains(" WARN ") || l.contains("WARN "))
        );
    }
}
