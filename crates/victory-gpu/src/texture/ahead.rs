//! First uploads of textures on a copy queue of their own
//! (`VICTORY_UPLOAD_AHEAD`): copied by threads of ours, and the slots that
//! wait for them shown when the copy has run and its bytes are found to be
//! still the title's. Recorded into the pass's list, as every other upload
//! is, the copy ran with the frame that needs it, so a slot that shows its
//! texture only after its upload
//! ([`crate::descriptor::host::show_after`]) was black or grey in that
//! frame, and in the next.
//!
//! Only a texture that no list has used is taken: made in the last second,
//! in the common state, and never asked for an upload before
//! ([`crate::resource::HostTexture::ahead`], [`claims`]). It stays in the
//! common state (a copy queue's copies leave it there), from which the
//! card's shaders read it as any texture. Two ways in:
//!
//! - picked by index at the texture pass ([`take`], with
//!   `VICTORY_SHOW_AFTER`): read by the copy queue's threads at once, as
//!   before;
//! - first named by a slot shaders pick by index, where its host slot is
//!   made (the texture pass: [`plan`], `VICTORY_UPLOAD_AHEAD_BINDLESS=1`):
//!   read at the submission of the list that named it, in the order of that
//!   list's steps, as the list's own upload would have been.
//!
//! Either way the copy queue's threads get the bytes frozen
//! ([`StagedCopy`]): they record and run the copy, nothing else. What
//! landed ([`HostTexture::ahead_ready`]) is shown only after the mapping it
//! was read from is found the same and a fingerprint of its bytes unchanged
//! ([`verify`]); a newer revision is discarded and the slot goes back to the
//! lists, which read in command order.
//!
//! Bound: upload bytes held for copies on their way, read or not yet read,
//! at most [`MOST`] (32 MiB on a PC with 32 GiB or less,
//! `crate::residency::limited_host_ram`), in batches of [`BATCH`]; nothing is
//! taken while the staging pool may not grow
//! (`crate::residency::allow_staging_growth`) or while
//! `VICTORY_HEADROOM_SPARES` finds the card's headroom tight
//! (`crate::pool::headroom_tight`). Per host texture one [`claims::Ready`]
//! (a mapping ticket and three words) until it is shown or the lists take
//! it.

mod claims;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

pub(crate) use claims::{Ready, Status, Verdict};

use super::Staging;
use crate::host::HostList;
use crate::object::This;
use crate::resource::HostTexture;

/// [`HostTexture::ahead`] of a host copy no upload was asked for yet, and of
/// one the lists upload ([`claims`] has the rest).
pub(crate) const NONE: u8 = claims::NONE;
pub(crate) const LISTED: u8 = claims::LISTED;

/// Upload bytes held for copies on their way at most: past it uploads go
/// into the lists, as before.
const MOST: u64 = 96 << 20;
/// Bytes and textures of one submission at most.
const BATCH: (u64, usize) = (16 << 20, 64);

/// Whether it is on (`VICTORY_UPLOAD_AHEAD`; off).
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if ON_IN_TEST.get() {
        return true;
    }
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_UPLOAD_AHEAD") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_AHEAD").is_some_and(|v| v != "0"))
}

/// Whether a texture first named by a slot shaders pick by index is
/// uploaded here too ([`plan`]; `VICTORY_UPLOAD_AHEAD_BINDLESS=1`, with
/// `VICTORY_UPLOAD_AHEAD`; off).
pub(crate) fn bindless() -> bool {
    #[cfg(test)]
    if ON_IN_TEST.get() {
        return true;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    on() && *ON.get_or_init(|| std::env::var_os("VICTORY_UPLOAD_AHEAD_BINDLESS").is_some_and(|v| v == "1"))
}

/// The bytes of a first upload, frozen: what the copy queue's threads
/// record from, and all they get. The staging buffer is read once, before
/// this is made, and only leased here: its piece of the pool stays ours
/// until the copy's fence; nothing reads, detiles or refreshes it again
/// (a list that wants the texture meanwhile waits for the landing:
/// [`listed`]).
pub(crate) struct StagedCopy {
    texture: ID3D12Resource,
    buffer: ID3D12Resource,
    /// The destination subresource of each part and where in `buffer` it is.
    parts: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
    _lease: Arc<Staging>,
    /// What to check before it is shown.
    ready: Ready,
    /// What the host copy holds once it has run: its first level and the
    /// digest of the bytes read (as `Staging::note_held`).
    holds: Option<(u32, super::Digest)>,
}

// SAFETY: the resources are free-threaded; the lease is only held.
unsafe impl Send for StagedCopy {}

impl StagedCopy {
    /// Reads `staging` (as a refresh does) into the bytes of `copy`'s
    /// first upload, between two fingerprints of the title's bytes under a
    /// ticket of their mapping. `None`: nothing was read, or the bytes or
    /// their mapping changed meanwhile: the lists'.
    fn read(staging: Arc<Staging>, copy: &HostTexture) -> Option<StagedCopy> {
        let (at, len) = staging.memory();
        let ticket = TICKETS.track(at, len)?;
        let print = super::fingerprint(at as u64, len as u64);
        staging.refresh();
        let hash = staging.last.lock().unwrap_or_else(|e| e.into_inner()).hash?;
        if !ticket.live() || super::fingerprint(at as u64, len as u64) != print {
            REVISIONS[5].fetch_add(1, Relaxed);
            return None;
        }
        let parts = staging
            .footprints
            .iter()
            .enumerate()
            .map(|(i, f)| {
                (staging.first - staging.level0 + i as u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: staging.base + f.Offset, ..*f })
            })
            .collect();
        Some(StagedCopy {
            texture: copy.texture.clone(),
            buffer: staging.buffer.clone(),
            parts,
            holds: Some((staging.first, hash)),
            ready: Ready { ticket, at: at as u64, len: len as u64, print },
            _lease: staging,
        })
    }

    /// # Safety
    /// `list` is an open copy list, and this lives until it has run.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList) {
        for (subresource, footprint) in &self.parts {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(&self.texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: *subresource },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(&self.buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
            };
            // SAFETY: the caller's.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
}

/// An upload on its way.
pub(crate) struct Job {
    copy: Arc<HostTexture>,
    asked: std::time::Instant,
    /// What to do when it has run; `None`: it has.
    then: Mutex<Option<Vec<Box<dyn FnOnce() + Send>>>>,
    /// Picked by index: the staging the copy queue's threads read before
    /// the copy, as before. `None` once read, and for one planned in a
    /// list (read at its submission: [`stage`]).
    read: Mutex<Option<Arc<Staging>>>,
    /// The bytes to copy.
    staged: Mutex<Option<StagedCopy>>,
    /// Upload bytes held for it (in [`BYTES`] until it is settled).
    bytes: u64,
    /// On the copy queue's threads ([`drain`] waits for these only).
    sent: AtomicBool,
    /// Its planned read ran (a list executed twice reads once).
    stepped: AtomicBool,
    /// Landed or given up.
    settled: AtomicBool,
}

impl Job {
    /// Calls `f` when the copy has run or was given up: now if it has. What
    /// it shows is checked first ([`verify`]).
    pub(crate) fn then(&self, f: impl FnOnce() + Send + 'static) {
        let mut then = self.then.lock().unwrap_or_else(|e| e.into_inner());
        match then.as_mut() {
            Some(then) => then.push(Box::new(f)),
            None => {
                drop(then);
                f();
            }
        }
    }

    /// The host copy it fills.
    pub(crate) fn copy(&self) -> &Arc<HostTexture> {
        &self.copy
    }

    fn new(copy: Arc<HostTexture>, read: Option<Arc<Staging>>, bytes: u64) -> Arc<Job> {
        Arc::new(Job {
            copy,
            asked: std::time::Instant::now(),
            then: Mutex::new(Some(Vec::new())),
            read: Mutex::new(read),
            staged: Mutex::new(None),
            bytes,
            sent: AtomicBool::new(false),
            stepped: AtomicBool::new(false),
            settled: AtomicBool::new(false),
        })
    }

    /// Picked by index: the read before the copy, on the copy queue's
    /// thread, as before.
    fn read_now(&self) {
        let staging = self.read.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(staging) = staging {
            *self.staged.lock().unwrap_or_else(|e| e.into_inner()) = StagedCopy::read(staging, &self.copy);
        }
    }

    /// The copy ran: what it holds is noted, and what to check before it is
    /// shown.
    fn land(&self, staged: StagedCopy) {
        if let Some(holds) = staged.holds {
            *self.copy.holds.lock().unwrap_or_else(|e| e.into_inner()) = Some(holds);
        }
        let mut ready = self.copy.ahead_ready.lock().unwrap_or_else(|e| e.into_inner());
        let shown = claims::landed(&self.copy.ahead);
        if shown && staged.ready.ticket.live() {
            *ready = Some(staged.ready);
            REVISIONS[0].fetch_add(1, Relaxed);
        } else {
            *ready = None;
            if shown {
                claims::discard(&self.copy.ahead);
            }
            REVISIONS[2].fetch_add(1, Relaxed);
        }
    }

    /// Nothing of it lands: the lists'.
    fn give_up(&self) {
        let _ready = self.copy.ahead_ready.lock().unwrap_or_else(|e| e.into_inner());
        claims::failed(&self.copy.ahead);
        REVISIONS[4].fetch_add(1, Relaxed);
    }
}

/// What a texture asked for here gets.
pub(crate) enum Taken {
    /// A job of its own, to be [`send`] once what follows it is added.
    New(Arc<Job>),
    /// One already on its way, or that has run.
    Known(Arc<Job>),
    /// One planned in the list ([`plan`]): sent by the list's submission.
    Planned(Arc<Job>),
}

static QUEUE: (Mutex<VecDeque<Arc<Job>>>, Condvar) = (Mutex::new(VecDeque::new()), Condvar::new());
/// Those on their way, by host copy ([`HostTexture::serial`]): planned,
/// read or copying.
static ON_THEIR_WAY: Mutex<Vec<(u64, Arc<Job>)>> = Mutex::new(Vec::new());
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
static LANDED: Condvar = Condvar::new();
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Since the start: uploads, bytes, microseconds from the asking until the
/// copy had run, the longest; askings turned down; waits of lists.
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// Since the start, of the revisions: landed to be checked; shown after the
/// check; found stale (at the check, or their mapping went before they
/// landed); asked again (the runtime was remapping); given up (no read, no
/// copy, or a list took the texture first); changed while being read; planned
/// in a list (`VICTORY_UPLOAD_AHEAD_BINDLESS`); read at a submission.
static REVISIONS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// The mappings what landed was read from.
static TICKETS: claims::Tickets = claims::Tickets::new();

/// What title memory `[at, at + len)` shows changed (mapped, unmapped or
/// freed): what was read from there is not shown.
pub(crate) fn remapped(at: usize, len: usize) {
    TICKETS.changed(at, len);
}

/// Whether a claim may hold `bytes` more, and if so they are held.
fn hold(bytes: u64) -> bool {
    if crate::pool::headroom_tight() || !crate::residency::allow_staging_growth(false) {
        return false;
    }
    let most = if crate::residency::limited_host_ram() { 32 << 20 } else { MOST };
    let before = BYTES.fetch_add(bytes, Relaxed);
    if before + bytes > most {
        BYTES.fetch_sub(bytes, Relaxed);
        return false;
    }
    true
}

/// Whether `copy` (of `resource`) is a texture a first upload here may
/// fill: one the title fills, unused, whole, of its own memory.
fn eligible(resource: This, copy: &HostTexture) -> bool {
    copy.flags() & 0x7 == 0
        && copy.state.load(Relaxed) == 0
        && !copy.grown.load(Relaxed)
        && copy.tiled.is_none()
        && copy.holds.lock().unwrap_or_else(|e| e.into_inner()).is_none()
        && crate::pool::fresh(&copy.texture)
        && !super::host_wrote(resource as usize)
        && crate::resource::alias_of(resource).is_none()
}

/// The staging of a first upload of `resource`'s levels from `first` on,
/// `there` of whose bytes are mapped: made for this one upload.
fn first_staging(resource: This, copy: &HostTexture, first: u32, there: u64) -> Option<Arc<Staging>> {
    super::PICKING.set(Some(there));
    let staging = super::staging(resource, copy, first);
    super::PICKING.set(None);
    let staging = staging.filter(|s| !s.on_demand && s.first == s.level0 && !s.uploaded.load(Relaxed) && s.once.load(Relaxed))?;
    if super::no_wait() && super::fill_unlocked() {
        staging.expected.store(if there == u64::MAX { super::mapped_bytes(staging.memory, staging.read) } else { there }, Relaxed);
    }
    Some(staging)
}

fn on_its_way(job: &Arc<Job>) {
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    way.push((job.copy.serial, job.clone()));
    IN_FLIGHT.store(way.len(), std::sync::atomic::Ordering::Release);
}

/// Takes the first upload of `resource`'s levels from `first` on, `there` of
/// whose bytes are mapped (`u64::MAX`: not known). `None`: the list's.
pub(crate) fn take(resource: This, first: u32, there: u64) -> Option<Taken> {
    if on() { claim(resource, first, there) } else { None }
}

fn claim(resource: This, first: u32, there: u64) -> Option<Taken> {
    workers()?;
    let turned_down = || {
        STATS[4].fetch_add(1, Relaxed);
        None
    };
    let copy = crate::resource::host_copy(resource)?;
    if copy.ahead.load(Relaxed) == claims::PENDING {
        let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        return way.iter().find(|(serial, _)| *serial == copy.serial).map(|(_, job)| Taken::Known(job.clone()));
    }
    if crate::pool::headroom_tight()
        || !crate::residency::allow_staging_growth(false)
        || BYTES.load(Relaxed) >= if crate::residency::limited_host_ram() { 32 << 20 } else { MOST }
        || !eligible(resource, &copy)
    {
        return turned_down();
    }
    if !claims::take(&copy.ahead) {
        return turned_down();
    }
    let staging = first_staging(resource, &copy, first, there).filter(|s| hold(s.bytes));
    let Some(staging) = staging else {
        copy.ahead.store(LISTED, Relaxed);
        return turned_down();
    };
    let bytes = staging.bytes;
    let job = Job::new(copy, Some(staging), bytes);
    on_its_way(&job);
    Some(Taken::New(job))
}

/// Sends a job of [`take`] on its way.
pub(crate) fn send(job: &Arc<Job>) {
    job.sent.store(true, Relaxed);
    QUEUE.0.lock().unwrap_or_else(|e| e.into_inner()).push_back(job.clone());
    QUEUE.1.notify_one();
}

/// The state of a texture's first upload here.
pub(crate) fn status(copy: &HostTexture) -> Status {
    claims::status(copy.ahead.load(Relaxed))
}

/// Bindless first use: whether `resource`'s host copy, first named by a
/// slot now, is armed for an upload here, `bytes` of it held. Unarmed it
/// stays as it was (the texture pass's own [`take`] may still take it).
pub(crate) fn request(resource: This, copy: &HostTexture, bytes: u64) -> Status {
    if !bindless() || copy.ahead.load(Relaxed) != NONE || bytes > BATCH.0 || !eligible(resource, copy) || !hold(bytes) {
        return status(copy);
    }
    if !claims::arm(&copy.ahead) {
        BYTES.fetch_sub(bytes, Relaxed);
        return status(copy);
    }
    Status::Pending
}

/// Bindless first use (`VICTORY_UPLOAD_AHEAD_BINDLESS`): `resource`'s host
/// copy, never used and first named by a slot of the texture pass, is
/// uploaded here: its read is planned as a step of `list`, taken at the
/// list's submission in the order of its steps ([`stage`]), and the list
/// records no copy of it. `None`: the list's, as before.
pub(crate) fn plan(list: &HostList, resource: This, first: u32, there: u64) -> Option<Taken> {
    if !bindless() {
        return None;
    }
    workers()?;
    let copy = crate::resource::host_copy(resource)?;
    if copy.ahead.load(Relaxed) != NONE || !eligible(resource, &copy) {
        return None;
    }
    let staging = first_staging(resource, &copy, first, there)?;
    let bytes = staging.bytes;
    if request(resource, &copy, bytes) != Status::Pending {
        return None;
    }
    let job = Job::new(copy, None, bytes);
    on_its_way(&job);
    REVISIONS[6].fetch_add(1, Relaxed);
    list.defer_ahead(Planned(job.clone()), staging);
    Some(Taken::Planned(job))
}

/// A job planned in a list's steps ([`plan`]): given up if the list goes
/// without its submission reading it.
pub(crate) struct Planned(Arc<Job>);

impl Drop for Planned {
    fn drop(&mut self) {
        if !self.0.stepped.swap(true, Relaxed) {
            self.0.give_up();
            settle(std::slice::from_ref(&self.0));
        }
    }
}

/// The planned read of a first upload, at its list's submission: in the
/// order of the list's steps, as the list's own upload would have been
/// read. Then the copy queue's threads get the bytes. If a list or a newer
/// revision took the texture first, nothing.
pub(crate) fn stage(planned: &Planned, staging: &Arc<Staging>) {
    let job = &planned.0;
    if job.stepped.swap(true, Relaxed) {
        return;
    }
    if !claims::stage(&job.copy.ahead) {
        job.give_up();
        settle(std::slice::from_ref(job));
        return;
    }
    let staged = StagedCopy::read(staging.clone(), &job.copy);
    match staged {
        Some(staged) => {
            REVISIONS[7].fetch_add(1, Relaxed);
            *job.staged.lock().unwrap_or_else(|e| e.into_inner()) = Some(staged);
            send(job);
        }
        None => {
            job.give_up();
            settle(std::slice::from_ref(job));
        }
    }
}

/// Planned reads not yet taken (lists not yet submitted) are given to the
/// lists: a one-shot bake is about to sample what it can have now.
pub(crate) fn unplan() {
    if IN_FLIGHT.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return;
    }
    let planned: Vec<Arc<Job>> = {
        let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.iter().filter(|(_, job)| !job.sent.load(Relaxed) && !job.stepped.load(Relaxed)).map(|(_, job)| job.clone()).collect()
    };
    let taken: Vec<Arc<Job>> = planned
        .into_iter()
        .filter(|job| !job.stepped.swap(true, Relaxed))
        .inspect(|job| {
            let _ = claims::listed(&job.copy.ahead);
            job.give_up();
        })
        .collect();
    settle(&taken);
}

/// Before a slot shows what landed here for `copy`: [`Verdict::Fresh`],
/// the mapping and the bytes are what was copied (the claim is retired);
/// [`Verdict::Stale`], they are not, or nothing landed to be shown (back to
/// the lists); [`Verdict::Busy`], ask again later.
pub(crate) fn verify(copy: &HostTexture) -> Verdict {
    let mut ready = copy.ahead_ready.lock().unwrap_or_else(|e| e.into_inner());
    let Some(landed) = ready.as_ref() else {
        // Nothing landed to show, or another slot showed it already, or a
        // list took it: the lists'.
        return Verdict::Stale;
    };
    let verdict = claims::check(landed, |at, len| {
        let _mapped = crate::watch::title_memory_reading_now()?;
        Some(super::fingerprint(at, len))
    });
    match verdict {
        Verdict::Fresh => {
            *ready = None;
            claims::retire(&copy.ahead);
            REVISIONS[1].fetch_add(1, Relaxed);
        }
        Verdict::Stale => {
            *ready = None;
            claims::discard(&copy.ahead);
            REVISIONS[2].fetch_add(1, Relaxed);
        }
        Verdict::Busy => {
            REVISIONS[3].fetch_add(1, Relaxed);
        }
    }
    verdict
}

/// Waits until every upload currently on the copy queue's threads has
/// finished copying and run its completion callbacks (queuing slot flips
/// into `FLIPS`). Returns how many jobs were waited for. (Ones planned in
/// lists not yet submitted are not: [`unplan`].)
pub(crate) fn drain() -> usize {
    if IN_FLIGHT.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return 0;
    }
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let sent = |way: &Vec<(u64, Arc<Job>)>| way.iter().filter(|(_, job)| job.sent.load(Relaxed)).count();
    let waiting = sent(&way);
    let started = std::time::Instant::now();
    while sent(&way) != 0 && started.elapsed().as_millis() < 2000 {
        way = LANDED
            .wait_timeout(way, std::time::Duration::from_millis(50))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    waiting
}

/// A list is about to record an upload into `copy`: one on its way here runs
/// first, and no other is taken after it. One armed and not yet read is the
/// list's; what landed and was not shown yet is not shown (the list's
/// upload, in command order, follows it).
pub(crate) fn listed(copy: &HostTexture) {
    let mut listing = claims::listed(&copy.ahead);
    if listing == claims::Listing::Wait {
        STATS[5].fetch_add(1, Relaxed);
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        let started = std::time::Instant::now();
        while way.iter().any(|(serial, _)| *serial == copy.serial) && started.elapsed().as_millis() < 1000 {
            way = LANDED.wait_timeout(way, std::time::Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(way);
        listing = claims::listed(&copy.ahead);
    }
    if matches!(listing, claims::Listing::Took | claims::Listing::Landed) {
        *copy.ahead_ready.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// The copy queue and its threads, made on first use.
fn workers() -> Option<&'static ID3D12CommandQueue> {
    /// Free-threaded.
    struct Queue(ID3D12CommandQueue);
    // SAFETY: a command queue is free-threaded.
    unsafe impl Send for Queue {}
    // SAFETY: as above.
    unsafe impl Sync for Queue {}
    static WORKERS: OnceLock<Option<Queue>> = OnceLock::new();
    WORKERS
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation.
            let queue: ID3D12CommandQueue = unsafe {
                host.device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .ok()?
            };
            for n in 0..2 {
                let worker = Worker::new(&host.device, queue.clone()).ok()?;
                std::thread::Builder::new().name(format!("uploads ahead {n}")).spawn(move || worker.work()).ok()?;
            }
            Some(Queue(queue))
        })
        .as_ref()
        .map(|q| &q.0)
}

struct Worker {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
}

// SAFETY: a worker's objects are its thread's own; the queue is free-threaded.
unsafe impl Send for Worker {}

/// How a batch's copy went.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copied {
    /// It ran: its fence was reached.
    Ran,
    /// It was not sent.
    NotSent,
    /// It was sent and no fence tells when it is done: what it reads is
    /// kept for good.
    Unknown,
}

impl Worker {
    fn new(device: &ID3D12Device, queue: ID3D12CommandQueue) -> windows::core::Result<Worker> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
            list.Close()?;
            Ok(Worker { queue, allocator, list, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? })
        }
    }

    fn work(self) {
        let mut value = 0;
        loop {
            let mut jobs = Vec::new();
            {
                let mut queue = QUEUE.0.lock().unwrap_or_else(|e| e.into_inner());
                while queue.is_empty() {
                    queue = QUEUE.1.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
                let mut bytes = 0;
                while bytes < BATCH.0 && jobs.len() < BATCH.1
                    && let Some(job) = queue.pop_front()
                {
                    bytes += job.bytes;
                    jobs.push(job);
                }
            }
            value += 1;
            let copied = self.copy(&jobs, value);
            finish(jobs, copied);
        }
    }

    fn copy(&self, jobs: &[Arc<Job>], value: u64) -> Copied {
        // Picked by index: read here, as before. From here on only the
        // frozen bytes.
        for job in jobs {
            job.read_now();
        }
        let staged: Vec<_> = jobs.iter().map(|job| job.staged.lock().unwrap_or_else(|e| e.into_inner())).collect();
        if staged.iter().all(|s| s.is_none()) {
            return Copied::NotSent;
        }
        // SAFETY: this worker's allocator and list, whose last submission has
        // run; the jobs hold what the list names until after the wait.
        let recorded = unsafe {
            (|| -> windows::core::Result<ID3D12CommandList> {
                self.allocator.Reset()?;
                self.list.Reset(&self.allocator, None)?;
                for s in staged.iter().flat_map(|s| s.as_ref()) {
                    s.record(&self.list);
                }
                self.list.Close()?;
                self.list.cast()
            })()
        };
        let list = match recorded {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(error = %e, "uploads ahead did not run");
                return Copied::NotSent;
            }
        };
        // SAFETY: a closed list of this worker; the fence is its own.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list)]);
            // (Without an event: this waits.)
            let waited = self.queue.Signal(&self.fence, value).and_then(|()| self.fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default()));
            let seen = self.fence.GetCompletedValue();
            if waited.is_ok() && seen != u64::MAX && seen >= value {
                Copied::Ran
            } else {
                tracing::error!(error = ?waited.err(), "uploads ahead lost their fence; what they read is kept");
                Copied::Unknown
            }
        }
    }
}

/// The jobs' copies have run (or not).
fn finish(jobs: Vec<Arc<Job>>, copied: Copied) {
    for job in &jobs {
        let staged = job.staged.lock().unwrap_or_else(|e| e.into_inner()).take();
        match (copied, staged) {
            (Copied::Ran, Some(staged)) => job.land(staged),
            (Copied::Unknown, Some(staged)) => {
                std::mem::forget(staged);
                job.give_up();
            }
            _ => job.give_up(),
        }
    }
    for job in jobs.iter().filter(|job| claims::status(job.copy.ahead.load(Relaxed)) == Status::Ready) {
        let us = job.asked.elapsed().as_micros() as u64;
        let n = STATS[0].fetch_add(1, Relaxed) + 1;
        let bytes = STATS[1].fetch_add(job.bytes, Relaxed) + job.bytes;
        let all = STATS[2].fetch_add(us, Relaxed) + us;
        let most = STATS[3].fetch_max(us, Relaxed).max(us);
        if n == 1 || n.is_multiple_of(5000) {
            tracing::info!(
                "textures uploaded ahead of the lists (VICTORY_UPLOAD_AHEAD=1), since the start: {n}, {} MB, {:.1} ms from the asking until they were there, the longest {:.0}; {} turned down, {} waited for by lists",
                bytes >> 20,
                all as f64 / n as f64 / 1e3,
                most as f64 / 1e3,
                STATS[4].load(Relaxed),
                STATS[5].load(Relaxed)
            );
        }
    }
    settle(&jobs);
    crate::descriptor::host::flip_now();
}

/// The jobs are done here, landed or given up (each once): their bytes go,
/// what waits for them is called (it checks what landed before it shows
/// it), and they are off their way.
fn settle(jobs: &[Arc<Job>]) {
    let mine: Vec<&Arc<Job>> = jobs.iter().filter(|job| !job.settled.swap(true, Relaxed)).collect();
    if mine.is_empty() {
        return;
    }
    for job in &mine {
        BYTES.fetch_sub(job.bytes, Relaxed);
        let then = job.then.lock().unwrap_or_else(|e| e.into_inner()).take();
        for f in then.into_iter().flatten() {
            f();
        }
    }
    let n = REVISIONS[0].load(Relaxed) + REVISIONS[4].load(Relaxed);
    if n.is_power_of_two() {
        let [landed, shown, stale, busy, given_up, changed, planned, read] = REVISIONS.each_ref().map(|r| r.load(Relaxed));
        tracing::info!(
            "revisions of textures uploaded ahead, since the start: {landed} landed, {shown} shown after their bytes were checked, {stale} found stale, {busy} checks asked again, {given_up} given up to the lists ({changed} changed while read); bindless (VICTORY_UPLOAD_AHEAD_BINDLESS=1): {planned} planned in lists, {read} read at their submission; {} mappings held",
            TICKETS.held()
        );
    }
    // Off their way only after the callbacks have queued their `FLIPS`
    // entries, so `drain()` observes every flip ready to apply.
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    way.retain(|(_, job)| !mine.iter().any(|m| Arc::ptr_eq(m, job)));
    IN_FLIGHT.store(way.len(), std::sync::atomic::Ordering::Release);
    LANDED.notify_all();
}

/// Whether `resource`'s host copy was filled here and shown: no list still
/// brings what it shows.
pub(crate) fn there(resource: This) -> bool {
    crate::resource::made_copy(resource).is_some_and(|copy| {
        copy.ahead.load(Relaxed) == claims::DONE && copy.ahead_ready.lock().unwrap_or_else(|e| e.into_inner()).is_none()
    })
}

/// The state of [`HostTexture::ahead`] of a new host copy.
pub(crate) fn fresh() -> AtomicU8 {
    AtomicU8::new(NONE)
}

#[cfg(test)]
thread_local! {
    /// Tests turn both switches on for their own thread.
    static ON_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A placed `size`x`size` BC7 texture of all its levels in memory of our
    /// own, filled with a pattern: its title texture, its memory and bytes.
    /// `None`: its host copy is not a fresh one.
    fn placed(size: u32) -> Option<(This, *mut u8, usize)> {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let levels = 32 - size.leading_zeros();
        let desc = [3u32, 0, 0, 0, size, 0, size, levels << 16 | 1, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays for the test.
        let at = unsafe { VirtualAlloc(std::ptr::null(), whole, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { (0..whole).for_each(|i| at.add(i).write((i * 13 + i / 509) as u8)) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        let copy = crate::resource::host_copy(texture).unwrap();
        crate::pool::fresh(&copy.texture).then_some((texture, at, whole))
    }

    /// Level 0 of `texture`'s host copy is what its memory at `at` holds,
    /// detiled as the layout says.
    fn level0_is_the_titles(host: &crate::host::Host, texture: This, at: *mut u8, whole: usize) {
        let copy = crate::resource::host_copy(texture).unwrap();
        let layout = crate::resource::texture_memory(texture)
            .and_then(|(_, d)| crate::resource::texture_layout(&d).map(|t| t.planes[0].layout.clone()))
            .unwrap();
        let (pitch, rows) = (1024usize, 64usize);
        let mut expected = vec![0u8; pitch * rows];
        // SAFETY: the memory of the texture.
        let tiled = unsafe { std::slice::from_raw_parts(at, whole) };
        layout.detile(tiled, 0, 0, &mut expected, pitch, pitch * rows).unwrap();
        let back = host.read_back_buffer((pitch * rows) as u64).unwrap();
        let list = host.new_list().unwrap();
        list.close();
        list.reset();
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(98),
                Width: 256,
                Height: 256,
                Depth: 1,
                RowPitch: pitch as u32,
            },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&back) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        // SAFETY: an open list, live resources; the mapping spans the buffer.
        unsafe {
            list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.close();
            host.execute(&[&list]);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            let seen = std::slice::from_raw_parts(data.cast::<u8>(), pitch * rows);
            assert!(seen == expected.as_slice(), "level 0's blocks");
            back.Unmap(0, None);
        }
    }

    /// The texels of a placed texture arrive by the copy queue, all levels of
    /// them, and what waits for them is called then; a second asking finds the
    /// first on its way, and a later one is the list's. It is there once its
    /// bytes were found unchanged.
    #[test]
    fn a_placed_texture_is_filled_ahead_of_the_lists() {
        let Some(host) = crate::host::host() else { return };
        let Some((texture, at, whole)) = placed(256) else { return };
        let copy = crate::resource::host_copy(texture).unwrap();
        assert!(!there(texture));
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else { panic!("not taken") };
        let (told, heard) = std::sync::mpsc::channel();
        let also = told.clone();
        let Some(Taken::Known(same)) = claim(texture, 0, u64::MAX) else { panic!("not known") };
        assert!(Arc::ptr_eq(&job, &same));
        job.then(move || told.send(1).unwrap());
        same.then(move || also.send(2).unwrap());
        send(&job);
        let wait = std::time::Duration::from_secs(20);
        assert_eq!((heard.recv_timeout(wait), heard.recv_timeout(wait)), (Ok(1), Ok(2)));
        assert_eq!(status(&copy), Status::Ready);
        assert!(!there(texture), "not shown before its bytes are checked");
        assert_eq!(verify(&copy), Verdict::Fresh);
        assert!(there(texture) && claim(texture, 0, u64::MAX).is_none());
        level0_is_the_titles(host, texture, at, whole);
    }

    #[test]
    fn drain_waits_until_then_callbacks_have_run() {
        let Some(_host) = crate::host::host() else { return };
        let Some((texture, _, _)) = placed(128) else { return };
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else { panic!("not taken") };
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        job.then(move || flag.store(true, std::sync::atomic::Ordering::Release));
        send(&job);
        assert!(drain() >= 1);
        assert!(ran.load(std::sync::atomic::Ordering::Acquire), "job.then callback must run before drain() returns");
        assert_eq!(drain(), 0);
    }

    /// A texture first named by a slot is read at the submission of the list
    /// that planned it, copied by the copy queue, and shown once checked; then
    /// it is the lists'. A list's own upload of it is recorded nowhere.
    #[test]
    fn a_texture_first_named_by_a_slot_is_read_at_its_lists_submission() {
        let Some(host) = crate::host::host() else { return };
        ON_IN_TEST.set(true);
        let Some((texture, at, whole)) = placed(256) else { return };
        let copy = crate::resource::host_copy(texture).unwrap();
        let list = host.new_list().unwrap();
        let Some(Taken::Planned(job)) = plan(&list, texture, 0, u64::MAX) else { panic!("not planned") };
        assert_eq!(status(&copy), Status::Pending);
        assert!(plan(&list, texture, 0, u64::MAX).is_none() && claim(texture, 0, u64::MAX).is_none(), "once");
        assert_eq!(list.texture_binding(&copy).1, None, "no copy in the list: no state of the texture recorded");
        let (told, heard) = std::sync::mpsc::channel();
        job.then(move || told.send(()).unwrap());
        list.close();
        host.execute(&[&list]);
        assert_eq!(heard.recv_timeout(std::time::Duration::from_secs(20)), Ok(()));
        assert_eq!(status(&copy), Status::Ready);
        assert_eq!(verify(&copy), Verdict::Fresh);
        assert_eq!(copy.ahead.load(Relaxed), LISTED, "later revisions are the lists'");
        level0_is_the_titles(host, texture, at, whole);
        ON_IN_TEST.set(false);
    }

    /// What landed is not shown once the title's bytes changed after the
    /// read; a planned read a list took first reads nothing.
    #[test]
    fn a_newer_revision_is_discarded_and_a_list_first_takes_the_texture() {
        let Some(host) = crate::host::host() else { return };
        ON_IN_TEST.set(true);
        let wait = std::time::Duration::from_secs(20);
        if let Some((texture, at, _)) = placed(256) {
            let copy = crate::resource::host_copy(texture).unwrap();
            let list = host.new_list().unwrap();
            let Some(Taken::Planned(job)) = plan(&list, texture, 0, u64::MAX) else { panic!("not planned") };
            let (told, heard) = std::sync::mpsc::channel();
            job.then(move || told.send(()).unwrap());
            list.close();
            host.execute(&[&list]);
            assert_eq!(heard.recv_timeout(wait), Ok(()));
            // SAFETY: memory of the test's own: a byte the fingerprint reads.
            unsafe { at.write(at.read() ^ 0xff) };
            assert_eq!(verify(&copy), Verdict::Stale);
            assert_eq!((status(&copy), copy.ahead.load(Relaxed)), (Status::Unavailable, LISTED));
            assert!(!there(texture));
        }
        if let Some((texture, _, _)) = placed(128) {
            let copy = crate::resource::host_copy(texture).unwrap();
            let list = host.new_list().unwrap();
            let Some(Taken::Planned(job)) = plan(&list, texture, 0, u64::MAX) else { panic!("not planned") };
            let (told, heard) = std::sync::mpsc::channel();
            job.then(move || told.send(()).unwrap());
            listed(&copy);
            assert_eq!(copy.ahead.load(Relaxed), LISTED);
            list.close();
            host.execute(&[&list]);
            assert_eq!(heard.recv_timeout(wait), Ok(()), "given up at the submission");
            assert!(!job.sent.load(Relaxed));
            assert_eq!(verify(&copy), Verdict::Stale, "nothing landed to show");
        }
        ON_IN_TEST.set(false);
    }
}
