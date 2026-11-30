//! The claim swap of `VICTORY_PRELUDE_UPLOADS` (DP6 item 17): a list that
//! samples a texture whose host copy is up to date records no copy of it
//! and leaves a claim ([`super::upload_from`]); at its submission, once
//! every refresh of the submission is done, a claim whose texture the check
//! found changed is taken, exactly once a submission, and its copy is
//! recorded on an upload prelude that runs before that list's commands in
//! the same submission (`crate::host`): the change lands in the frame that
//! samples it, not in the next list. A claim not taken (no change, a list of
//! the submission carried a copy already, another claim of the submission
//! took it) is today's path: the next list that samples the texture copies
//! it.

use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{AcqRel, Acquire},
};

/// What a claim looks at, of a texture's staging.
pub(crate) struct Claim<'a> {
    /// A submitted list has uploaded it.
    pub(crate) uploaded: &'a AtomicBool,
    /// A check found the title's bytes changed since that upload.
    pub(crate) dirty: &'a AtomicBool,
    /// The submission whose preparing carried a list's copy of it.
    pub(crate) carried_in: &'a AtomicU64,
    /// The submission whose prelude took it.
    pub(crate) taken_in: &'a AtomicU64,
}

impl Claim<'_> {
    /// At the claim point of submission `n` (all its refreshes done):
    /// whether this claim is taken. Exactly once a submission; a claim lost
    /// to another, or with nothing to bring, is not.
    pub(crate) fn take(&self, n: u64) -> bool {
        self.uploaded.load(Acquire)
            && self.dirty.load(Acquire)
            && self.carried_in.load(Acquire) != n
            && self.taken_in.swap(n, AcqRel) != n
    }
}

/// Of `claims`, in the submission's list order, those taken at the claim
/// point of submission `n`.
pub(crate) fn take_all<'a>(claims: impl IntoIterator<Item = Claim<'a>>, n: u64) -> Vec<usize> {
    claims.into_iter().enumerate().filter(|(_, c)| c.take(n)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Release;

    struct S {
        uploaded: AtomicBool,
        dirty: AtomicBool,
        carried_in: AtomicU64,
        taken_in: AtomicU64,
    }

    fn staging(uploaded: bool, dirty: bool) -> S {
        S {
            uploaded: AtomicBool::new(uploaded),
            dirty: AtomicBool::new(dirty),
            carried_in: AtomicU64::new(0),
            taken_in: AtomicU64::new(0),
        }
    }

    fn claim(s: &S) -> Claim<'_> {
        Claim { uploaded: &s.uploaded, dirty: &s.dirty, carried_in: &s.carried_in, taken_in: &s.taken_in }
    }

    #[test]
    fn a_changed_texture_is_copied_once_on_its_claim() {
        let s = staging(true, true);
        assert_eq!(take_all([claim(&s)], 5), [0]);
    }

    #[test]
    fn an_unchanged_or_never_uploaded_texture_is_not_copied() {
        let unchanged = staging(true, false);
        let never = staging(false, true);
        assert!(take_all([claim(&unchanged), claim(&never)], 5).is_empty());
    }

    #[test]
    fn two_claims_of_one_texture_copy_it_once_before_the_first() {
        let s = staging(true, true);
        let other = staging(true, true);
        assert_eq!(take_all([claim(&s), claim(&other), claim(&s)], 9), [0, 1]);
        // The next submission may take it again.
        assert_eq!(take_all([claim(&s)], 10), [0]);
    }

    #[test]
    fn a_copy_a_list_of_the_submission_carried_is_not_made_again() {
        let s = staging(true, true);
        s.carried_in.store(7, Release);
        assert!(take_all([claim(&s)], 7).is_empty());
        assert_eq!(take_all([claim(&s)], 8), [0]);
    }

    #[test]
    fn a_texture_found_changed_after_the_claim_point_stays_a_frame_late() {
        let s = staging(true, false);
        // The claim point: nothing to bring.
        assert!(take_all([claim(&s)], 3).is_empty());
        // A check after it finds the change: it stays for the next list.
        s.dirty.store(true, Release);
        assert!(s.dirty.load(Acquire));
        assert_eq!(s.taken_in.load(Acquire), 0, "not taken by submission 3");
    }
}
