//! Diagnostics: texture uploads a frame late (`VICTORY_PRELUDE_UPLOADS`'
//! Step 0, Data Pack 8 item 2). A list that samples a texture whose host
//! copy is up to date records no copy (the defer branch of
//! [`super::upload_from`]); the check at its submission may find the title's
//! bytes changed, and then the copy waits for the next list that samples the
//! texture: the frame already sent sampled the old bytes. Each such copy is
//! counted when that later list records it ([`Stamps::charge`]), with how
//! the change was found:
//!
//! - ring: blind, by the hash, no write seen: written through another view,
//!   the signature of a video's frames in a ring (fx-flicker run 1441);
//! - streamed: reading a texture only partly mapped (its mips streaming in);
//! - other: a write the watch or the guard saw, or a read while remapping.
//!
//! Since the start, never reset ([`TOTALS`]); [`line`] gives what came since
//! its last call, per frame, beside the texture lines of about every 5 s.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Since the start: late copies, their staging bytes, and of them ring,
/// streamed, other.
pub(crate) static TOTALS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// How a change was found (an index into [`TOTALS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Ring = 2,
    Streamed = 3,
    Other = 4,
}

/// The submissions (`crate::host::submissions`, counted at the start of
/// their preparing) a texture's staging was last seen in: one whose
/// preparing carried a copy of it, one whose check found it changed, and
/// whether that check found it blind or partly mapped.
#[derive(Default)]
pub(crate) struct Stamps {
    copied_in: AtomicU64,
    changed_in: AtomicU64,
    blind_in: AtomicU64,
    partly_in: AtomicU64,
}

impl Stamps {
    /// The preparing of submission `n` carries a copy of it.
    pub(crate) fn copied(&self, n: u64) {
        self.copied_in.store(n, Relaxed);
    }

    /// The check of submission `n` found it changed (it is detiled).
    pub(crate) fn changed(&self, n: u64) {
        self.changed_in.store(n, Relaxed);
    }

    /// ... and found it blind.
    pub(crate) fn blind(&self, n: u64) {
        self.blind_in.store(n, Relaxed);
    }

    /// ... and read it partly mapped.
    pub(crate) fn partly(&self, n: u64) {
        self.partly_in.store(n, Relaxed);
    }

    /// A list records a copy of a staging that a check found changed
    /// (dirty) since a copy was last carried: counted if that check's
    /// submission carried none. `bytes`: the staging's.
    pub(crate) fn charge(&self, bytes: u64) {
        let stamps = [&self.copied_in, &self.changed_in, &self.blind_in, &self.partly_in].map(|s| s.load(Relaxed));
        if let Some(class) = class(stamps) {
            TOTALS[0].fetch_add(1, Relaxed);
            TOTALS[1].fetch_add(bytes, Relaxed);
            TOTALS[class as usize].fetch_add(1, Relaxed);
            // Counted once per change found: the next copy is not late.
            self.copied_in.store(stamps[1], Relaxed);
        }
    }
}

/// Of stamps `[copied, changed, blind, partly]`: whether the copy recorded
/// now is a frame late, and the class of the change it brings.
pub(crate) fn class([copied, changed, blind, partly]: [u64; 4]) -> Option<Class> {
    if changed == 0 || changed <= copied {
        return None;
    }
    Some(if blind == changed {
        Class::Ring
    } else if partly == changed {
        Class::Streamed
    } else {
        Class::Other
    })
}

/// What came since `last` (totals and the frame then): the totals' deltas
/// and the frames.
pub(crate) fn window(now: [u64; 5], frame: u64, last: Option<([u64; 5], u64)>) -> ([u64; 5], u64) {
    let (was, then) = last.unwrap_or(([0; 5], 0));
    (std::array::from_fn(|i| now[i].saturating_sub(was[i])), frame.saturating_sub(then))
}

/// The line: late copies since the last call (the first: since the start),
/// per frame, by class; then since the start.
pub(crate) fn line(frame: u64) -> String {
    static LAST: Mutex<Option<([u64; 5], u64)>> = Mutex::new(None);
    let now: [u64; 5] = std::array::from_fn(|i| TOTALS[i].load(Relaxed));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let ([n, bytes, ring, streamed, other], frames) = window(now, frame, *last);
    *last = Some((now, frame));
    format!(
        "{n} in {frames} frames ({:.2} a frame, {} MB): ring {ring}, streamed {streamed}, other {other}; since the start {} ({:.3} a frame)",
        n as f64 / frames.max(1) as f64,
        bytes >> 20,
        now[0],
        now[0] as f64 / frame.max(1) as f64
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_late_only_for_a_change_its_check_did_not_carry() {
        // Copied in 7, changed in 7 (the same preparing carried it): not late.
        assert_eq!(class([7, 7, 0, 0]), None);
        assert_eq!(class([0, 0, 0, 0]), None);
        // Changed in 9 with no copy carried since 7: late, by how it was found.
        assert_eq!(class([7, 9, 0, 0]), Some(Class::Other));
        assert_eq!(class([7, 9, 9, 9]), Some(Class::Ring));
        assert_eq!(class([7, 9, 8, 9]), Some(Class::Streamed));
        assert_eq!(class([7, 9, 8, 8]), Some(Class::Other));
        // A copy carried after the change: not late.
        assert_eq!(class([10, 9, 9, 0]), None);
    }

    #[test]
    fn a_change_is_charged_once() {
        let s = Stamps::default();
        let before: [u64; 5] = std::array::from_fn(|i| TOTALS[i].load(Relaxed));
        s.copied(3);
        s.changed(5);
        s.blind(5);
        s.charge(4096);
        s.charge(4096);
        let after: [u64; 5] = std::array::from_fn(|i| TOTALS[i].load(Relaxed));
        assert!(after[0] > before[0] && after[1] >= before[1] + 4096 && after[2] > before[2]);
        assert_eq!(class([s.copied_in.load(Relaxed), 5, 5, 0]), None, "the next copy is not late");
    }

    #[test]
    fn a_window_is_what_came_since_the_last_line() {
        let (d, f) = window([4, 4096, 1, 2, 1], 120, None);
        assert_eq!((d, f), ([4, 4096, 1, 2, 1], 120));
        let (d, f) = window([6, 8192, 1, 4, 1], 420, Some(([4, 4096, 1, 2, 1], 120)));
        assert_eq!((d, f), ([2, 4096, 0, 2, 0], 300));
        let (d, f) = window([6, 8192, 1, 4, 1], 420, Some(([6, 8192, 1, 4, 1], 420)));
        assert_eq!((d, f), ([0; 5], 0));
    }
}
