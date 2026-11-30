//! Who makes a host texture's first upload, and which revision of the
//! title's bytes a copy made ahead of the lists holds ([`super`]).
//!
//! One state per host copy ([`crate::resource::HostTexture::ahead`]), moved
//! only by compare-and-swap, so the two ways a first upload is taken ahead
//! (a texture picked by index at the texture pass, [`take`]; one first named
//! by a slot shaders pick by index, [`arm`]) and a list that records an
//! upload of the texture ([`listed`]) can never both copy it:
//!
//! - [`NONE`]: no upload was asked for yet (fresh).
//! - [`PENDING`] → [`DONE`]: picked by index; read and copied by the copy
//!   queue's threads; landed.
//! - [`ARMED`] → [`COPYING`] → [`READY`]: named by a slot first; read in
//!   command order at the submission of the list that planned it; landed.
//! - [`CANCELED`]: a newer revision was found while it was copying; the copy
//!   still lands, and is never shown.
//! - [`LISTED`]: the lists' from now on (normal).
//!
//! What landed is shown only after [`check`] found the bytes it was read from
//! unchanged and their mapping the same ([`Ticket`]); anything else goes
//! back to the lists, which read in command order.

use std::sync::atomic::{
    AtomicBool, AtomicU8,
    Ordering::{AcqRel, Acquire, Release},
};
use std::sync::{Arc, Mutex, Weak};

/// No upload was asked for yet.
pub(crate) const NONE: u8 = 0;
/// Picked by index: on its way on the copy queue.
pub(crate) const PENDING: u8 = 1;
/// Picked by index: landed.
pub(crate) const DONE: u8 = 2;
/// A list recorded an upload: the lists' from now on.
pub(crate) const LISTED: u8 = 3;
/// First named by a slot: its read is planned in a list's steps.
pub(crate) const ARMED: u8 = 4;
/// Read at that list's submission, on the copy queue.
pub(crate) const COPYING: u8 = 5;
/// Landed.
pub(crate) const READY: u8 = 6;
/// Found stale while copying: lands, and is not shown.
pub(crate) const CANCELED: u8 = 7;

/// What a texture's first upload looks like from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// The lists' (or nobody's yet).
    Unavailable,
    /// On its way here.
    Pending,
    /// Landed here, not yet shown or handed to the lists.
    Ready,
}

/// [`Status`] of a state.
pub(crate) fn status(phase: u8) -> Status {
    match phase {
        PENDING | ARMED | COPYING | CANCELED => Status::Pending,
        DONE | READY => Status::Ready,
        _ => Status::Unavailable,
    }
}

/// Picked by index at the texture pass: fresh → [`PENDING`].
pub(crate) fn take(phase: &AtomicU8) -> bool {
    phase.compare_exchange(NONE, PENDING, AcqRel, Acquire).is_ok()
}

/// First named by a slot: fresh → [`ARMED`].
pub(crate) fn arm(phase: &AtomicU8) -> bool {
    phase.compare_exchange(NONE, ARMED, AcqRel, Acquire).is_ok()
}

/// The planned read, at the submission: [`ARMED`] → [`COPYING`]. False: a
/// list or a newer revision took it first.
pub(crate) fn stage(phase: &AtomicU8) -> bool {
    phase.compare_exchange(ARMED, COPYING, AcqRel, Acquire).is_ok()
}

/// The copy ran: [`PENDING`] → [`DONE`], [`COPYING`] → [`READY`]. A
/// canceled one goes to the lists. True: it may be shown once checked.
pub(crate) fn landed(phase: &AtomicU8) -> bool {
    let mut seen = phase.load(Acquire);
    loop {
        let next = match seen {
            PENDING => DONE,
            COPYING => READY,
            CANCELED => LISTED,
            _ => return false,
        };
        match phase.compare_exchange(seen, next, AcqRel, Acquire) {
            Ok(_) => return next != LISTED,
            Err(now) => seen = now,
        }
    }
}

/// A claim that came to nothing (no read, no copy, a lost mapping): to the
/// lists. Landed and listed states stay.
pub(crate) fn failed(phase: &AtomicU8) {
    let _ = phase.fetch_update(AcqRel, Acquire, |p| matches!(p, PENDING | ARMED | COPYING | CANCELED).then_some(LISTED));
}

/// Shown, its revision checked: [`READY`] → [`LISTED`] (later revisions
/// are the lists'); [`DONE`] stays, as before. True if it was landed.
pub(crate) fn retire(phase: &AtomicU8) -> bool {
    phase.compare_exchange(READY, LISTED, AcqRel, Acquire).is_ok() || phase.load(Acquire) == DONE
}

/// A newer revision of the title's bytes, or another mapping: nothing of
/// this claim is shown. [`ARMED`] and landed states go to the lists,
/// [`COPYING`] is canceled (its copy lands unseen). Returns what it found.
pub(crate) fn discard(phase: &AtomicU8) -> u8 {
    match phase.fetch_update(AcqRel, Acquire, |p| match p {
        ARMED | DONE | READY => Some(LISTED),
        COPYING => Some(CANCELED),
        _ => None,
    }) {
        Ok(p) | Err(p) => p,
    }
}

/// What a list that records an upload of the texture finds
/// ([`listed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listing {
    /// Nobody's yet: the lists' now.
    Fresh,
    /// The lists' already.
    Listed,
    /// Armed, not yet read: the list takes it (the planned read finds it
    /// gone and does nothing).
    Took,
    /// Landed: the list's upload, in command order, follows it.
    Landed,
    /// On its way: wait until it lands, then ask again.
    Wait,
}

/// A list is about to record an upload of the texture.
pub(crate) fn listed(phase: &AtomicU8) -> Listing {
    let mut seen = phase.load(Acquire);
    loop {
        let (next, listing) = match seen {
            NONE => (LISTED, Listing::Fresh),
            ARMED => (LISTED, Listing::Took),
            READY => (LISTED, Listing::Landed),
            DONE => return Listing::Landed,
            PENDING | COPYING | CANCELED => return Listing::Wait,
            _ => return Listing::Listed,
        };
        match phase.compare_exchange(seen, next, AcqRel, Acquire) {
            Ok(_) => return listing,
            Err(now) => seen = now,
        }
    }
}

/// The mapping of title memory a read was taken from: dead once the runtime
/// maps, unmaps or frees anything over it ([`Tickets::changed`]). The title
/// can put other pages at the same address without one byte of the old ones
/// or a descriptor changing.
pub(crate) struct Ticket {
    at: usize,
    end: usize,
    live: AtomicBool,
}

impl Ticket {
    pub(crate) fn live(&self) -> bool {
        self.live.load(Acquire)
    }
}

/// The live [`Ticket`]s.
pub(crate) struct Tickets {
    list: Mutex<Vec<Weak<Ticket>>>,
    any: AtomicBool,
}

impl Tickets {
    pub(crate) const fn new() -> Tickets {
        Tickets { list: Mutex::new(Vec::new()), any: AtomicBool::new(false) }
    }

    /// A ticket for `[at, at + len)`. `None` for an empty or wrapping range.
    pub(crate) fn track(&self, at: usize, len: usize) -> Option<Arc<Ticket>> {
        let end = at.checked_add(len).filter(|&end| at != 0 && end > at)?;
        let ticket = Arc::new(Ticket { at, end, live: AtomicBool::new(true) });
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|weak| weak.strong_count() != 0);
        list.push(Arc::downgrade(&ticket));
        self.any.store(true, Release);
        Some(ticket)
    }

    /// What title memory `[at, at + len)` shows changed: the tickets over
    /// any of it die. (Nothing to do, and no lock, while none was taken.)
    pub(crate) fn changed(&self, at: usize, len: usize) {
        if !self.any.load(Acquire) {
            return;
        }
        let end = at.saturating_add(len.max(1));
        let mut list = self.list.lock().unwrap_or_else(|e| e.into_inner());
        list.retain(|weak| {
            let Some(ticket) = weak.upgrade() else { return false };
            if at < ticket.end && ticket.at < end {
                ticket.live.store(false, Release);
            }
            true
        });
    }

    /// Tickets held (for tests and the stats line).
    pub(crate) fn held(&self) -> usize {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|w| w.strong_count() != 0).count()
    }
}

/// What a landed copy holds, to be checked before it is shown: the mapping
/// it was read from, where, and a fingerprint of the bytes then.
pub(crate) struct Ready {
    pub(crate) ticket: Arc<Ticket>,
    pub(crate) at: u64,
    pub(crate) len: u64,
    pub(crate) print: u64,
}

/// What [`check`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The bytes and their mapping are what was copied: show it.
    Fresh,
    /// Another revision or another mapping: back to the lists.
    Stale,
    /// The fingerprint could not be taken now (the runtime is remapping):
    /// ask again later.
    Busy,
}

/// Checks `ready` against the title's bytes now; `print` takes a
/// fingerprint of `(at, len)` (`None`: not now).
pub(crate) fn check(ready: &Ready, print: impl FnOnce(u64, u64) -> Option<u64>) -> Verdict {
    if !ready.ticket.live() {
        return Verdict::Stale;
    }
    match print(ready.at, ready.len) {
        None => Verdict::Busy,
        Some(now) if now == ready.print && ready.ticket.live() => Verdict::Fresh,
        Some(_) => Verdict::Stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(p: u8) -> AtomicU8 {
        AtomicU8::new(p)
    }

    #[test]
    fn a_fresh_texture_is_taken_once_whichever_way_comes_first() {
        let p = at(NONE);
        assert!(take(&p));
        assert!(!arm(&p) && !take(&p));
        assert_eq!(listed(&p), Listing::Wait);
        let p = at(NONE);
        assert!(arm(&p));
        assert!(!take(&p) && !arm(&p));
        let p = at(NONE);
        assert_eq!(listed(&p), Listing::Fresh);
        assert!(!take(&p) && !arm(&p));
        assert_eq!(p.load(Acquire), LISTED);
    }

    #[test]
    fn a_list_that_comes_before_the_planned_read_takes_the_texture() {
        let p = at(NONE);
        assert!(arm(&p));
        assert_eq!(listed(&p), Listing::Took);
        assert!(!stage(&p), "the planned read finds it gone");
        assert_eq!(p.load(Acquire), LISTED);
    }

    #[test]
    fn a_bindless_claim_lands_ready_and_retires_to_the_lists() {
        let p = at(NONE);
        assert!(arm(&p) && stage(&p));
        assert_eq!(status(p.load(Acquire)), Status::Pending);
        assert_eq!(listed(&p), Listing::Wait);
        assert!(landed(&p));
        assert_eq!(status(p.load(Acquire)), Status::Ready);
        assert!(retire(&p));
        assert_eq!(p.load(Acquire), LISTED);
        assert!(!retire(&p));
    }

    #[test]
    fn a_picked_claim_lands_done_and_stays_done() {
        let p = at(NONE);
        assert!(take(&p) && landed(&p));
        assert_eq!(p.load(Acquire), DONE);
        assert!(retire(&p));
        assert_eq!(p.load(Acquire), DONE);
        assert_eq!(listed(&p), Listing::Landed);
        assert_eq!(p.load(Acquire), DONE);
    }

    #[test]
    fn a_discard_while_copying_cancels_and_the_landing_goes_to_the_lists() {
        let p = at(NONE);
        assert!(arm(&p) && stage(&p));
        assert_eq!(discard(&p), COPYING);
        assert_eq!(p.load(Acquire), CANCELED);
        assert_eq!(status(p.load(Acquire)), Status::Pending);
        assert!(!landed(&p), "a canceled copy is never shown");
        assert_eq!(p.load(Acquire), LISTED);
    }

    #[test]
    fn a_discard_of_a_landed_or_armed_claim_goes_to_the_lists() {
        for start in [ARMED, READY, DONE] {
            let p = at(start);
            assert_eq!(discard(&p), start);
            assert_eq!(p.load(Acquire), LISTED);
        }
        for start in [NONE, LISTED, PENDING] {
            let p = at(start);
            assert_eq!(discard(&p), start);
            assert_eq!(p.load(Acquire), start, "nothing of it to discard");
        }
    }

    #[test]
    fn a_failed_claim_goes_to_the_lists_and_landed_ones_stay() {
        for start in [PENDING, ARMED, COPYING, CANCELED] {
            let p = at(start);
            failed(&p);
            assert_eq!(p.load(Acquire), LISTED);
        }
        for start in [NONE, DONE, READY, LISTED] {
            let p = at(start);
            failed(&p);
            assert_eq!(p.load(Acquire), start);
        }
    }

    #[test]
    fn a_list_after_a_bindless_landing_takes_over() {
        let p = at(NONE);
        assert!(arm(&p) && stage(&p) && landed(&p));
        assert_eq!(listed(&p), Listing::Landed);
        assert_eq!(p.load(Acquire), LISTED);
        assert_eq!(listed(&p), Listing::Listed);
    }

    #[test]
    fn racing_claims_copy_once() {
        for _ in 0..200 {
            let p = at(NONE);
            let won: usize = std::thread::scope(|s| {
                let a = s.spawn(|| usize::from(take(&p)));
                let b = s.spawn(|| usize::from(arm(&p)));
                let c = s.spawn(|| usize::from(listed(&p) == Listing::Fresh));
                a.join().unwrap() + b.join().unwrap() + c.join().unwrap()
            });
            assert_eq!(won, 1);
        }
    }

    #[test]
    fn tickets_die_with_any_change_over_their_range() {
        let t = Tickets::new();
        let a = t.track(0x10000, 0x1000).unwrap();
        let b = t.track(0x20000, 0x1000).unwrap();
        assert!(t.track(0, 4).is_none() && t.track(5, 0).is_none() && t.track(usize::MAX, 2).is_none());
        t.changed(0x11000, 0x1000);
        assert!(a.live() && b.live(), "touching the end only");
        t.changed(0x10fff, 1);
        assert!(!a.live() && b.live());
        t.changed(0x1f000, 0x2000);
        assert!(!b.live());
        drop((a, b));
        let _c = t.track(0x30000, 1).unwrap();
        assert_eq!(t.held(), 1, "dead tickets go");
    }

    #[test]
    fn a_landing_is_shown_only_with_its_bytes_and_mapping() {
        let t = Tickets::new();
        let ready = Ready { ticket: t.track(0x40000, 0x8000).unwrap(), at: 0x40000, len: 0x8000, print: 77 };
        assert_eq!(check(&ready, |at, len| Some(at + len - 0x48000 + 77)), Verdict::Fresh);
        assert_eq!(check(&ready, |_, _| Some(78)), Verdict::Stale);
        assert_eq!(check(&ready, |_, _| None), Verdict::Busy);
        t.changed(0x47000, 0x1000);
        assert_eq!(check(&ready, |_, _| panic!("not read again")), Verdict::Stale);
    }
}
