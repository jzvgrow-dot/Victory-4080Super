//! How long textures take to be shown as the title asks (always counted; a
//! line every few seconds with the memory lines): from the moment a title
//! slot of a texture picked by index is written (or its memory is mapped or
//! written) to the moment the pass brought it up to date, apart for slots
//! whose memory was there at the first look and those that waited for it
//! (the title's streaming, or ours of its files); and from an upload's
//! recording to the slot that shows it being made from it, for a slot that
//! showed another level of the texture meanwhile (a sharper level arriving)
//! and for one that showed nothing of it (a texture new to the slot).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What is timed.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Slot written to brought up to date, its memory there at once.
    Ready = 0,
    /// The same, after waiting for its memory.
    Waited = 1,
    /// Upload recorded to the slot showing its sharper level.
    Sharper = 2,
    /// Upload recorded to the slot showing a texture new to it.
    New = 3,
    /// A texture first viewed from a smaller level to its first view of its
    /// whole level 0 (the title's streaming, ours of its files, and ours),
    /// or to a list that copied its larger levels from the store being sent.
    Full = 4,
    /// The last look that found a slot's memory away to its upload: how
    /// late its memory's arrival was noticed, at most.
    Noticed = 5,
    /// The part of a waited slot's wait before its memory was there (a
    /// landing or any other notice made it due): the title's time.
    WaitedBytes = 6,
    /// The part of a waited slot's wait after its memory was there, to
    /// its upload: our time. Per sample, WaitedBytes + WaitedUs = Waited.
    WaitedUs = 7,
    /// Waited samples with no upload yet in this wait (Brief 52 Spec A).
    First = 8,
    /// The Brief 46 split of First, before its memory was there.
    FirstBytes = 9,
    /// The Brief 46 split of First, after its memory was there.
    FirstUs = 10,
    /// Waited samples already uploaded once in this wait.
    Again = 11,
}

const KINDS: usize = 12;
/// Upper bounds of the buckets, in ms (the last is open).
const BOUNDS: [u64; 16] = [16, 33, 66, 100, 166, 250, 500, 1000, 2000, 4000, 8000, 16000, 32000, 64000, 128000, u64::MAX];

static COUNTS: [[AtomicU64; BOUNDS.len()]; KINDS] =
    [const { [const { AtomicU64::new(0) }; BOUNDS.len()] }; KINDS];
static SUMS: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// One of `kind` that took from `since` (`crate::host::now_ms`) to now.
pub(crate) fn note(kind: Kind, since: u64) {
    if since == 0 {
        return;
    }
    let ms = crate::host::now_ms().saturating_sub(since);
    note_ms(kind, ms);
}

/// One of `kind` that took `ms` milliseconds.
pub(crate) fn note_ms(kind: Kind, ms: u64) {
    let bucket = BOUNDS.iter().position(|&b| ms < b).unwrap_or(BOUNDS.len() - 1);
    COUNTS[kind as usize][bucket].fetch_add(1, Relaxed);
    SUMS[kind as usize].fetch_add(ms, Relaxed);
}

/// Whether the stream log is on (`VICTORY_DSTORAGE_LOG` set): the same
/// switch the HLE stream log uses, read here because victory-gpu cannot
/// call the HLE log (the dependency runs the other way).
fn stream_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_DSTORAGE_LOG").is_some())
}

type TLog = std::sync::Mutex<std::io::BufWriter<std::fs::File>>;

fn tlog() -> Option<&'static TLog> {
    static LOG: std::sync::OnceLock<TLog> = std::sync::OnceLock::new();
    if let Some(log) = LOG.get() {
        return Some(log);
    }
    let mut path = std::env::var_os("VICTORY_DSTORAGE_LOG")?;
    // T lines go to their OWN file (the stream path plus ".t"). Sharing
    // the HLE stream log's file does not work: that log is a File::create
    // handle behind a buffered writer whose stored offset lags every
    // append made through this handle, so its next flush overwrites the
    // T lines in the region it covers - in runs 15/17/19 the only T lines
    // that survived sat at end-of-file after the HLE writer's last flush
    // (run 19: 0 of 12k+ waited samples). A separate file has no shared
    // offset at all. Append + create, and a failed open is NOT cached:
    // LOG stays unset and the next call retries, instead of one early
    // failure muting every T line for the process's life.
    path.push(".t");
    let file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .ok()?;
    let log = std::sync::Mutex::new(std::io::BufWriter::with_capacity(1 << 16, file));
    // A racing thread may have set LOG first; either handle appends to the
    // same file, so keeping theirs is fine.
    let _ = LOG.set(log);
    LOG.get()
}

/// Milliseconds since the Unix epoch (the stream log's clock).
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |t| t.as_millis() as u64)
}

/// A T line for one Waited or Full sample (Brief 46, Deliverable 2):
/// `T`, kind (`W`/`F`), placed-texture start (hex), span bytes, then
/// since / noticed_at / landed_at / shown on the stream log's common
/// clock (Unix ms; texlate stamps are `host::now_ms`, converted with the
/// offset measured at write time; 0 stays 0 = unstamped). Zero cost when
/// the stream log is off. For Full, span/noticed/landed are 0: the partly
/// map carries only the start and since.
#[allow(clippy::too_many_arguments)] // the line's own fields, in stream-log order
pub(crate) fn tline(kind: Kind, start: u64, span: u64, since: u64, noticed_at: u64, landed_at: u64, ups: u16, first_up: u64, whole: bool) {
    if !stream_on() {
        return;
    }
    let Some(log) = tlog() else { return };
    use std::io::Write;
    let shown = unix_ms();
    let offset = shown.saturating_sub(crate::host::now_ms());
    let conv = |t: u64| if t == 0 { 0 } else { t.saturating_add(offset) };
    let name = match kind {
        Kind::Waited => "W",
        Kind::Full => "F",
        _ => return,
    };
    let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(log, "T\t{name}\t{start:x}\t{span}\t{}\t{}\t{}\t{shown}\t{ups}\t{}\t{}", conv(since), conv(noticed_at), conv(landed_at), conv(first_up), whole as u8);
    let _ = log.flush();
}

/// Textures viewed from a level other than 0 so far: since when, and from
/// which level.
static PARTLY: std::sync::Mutex<Option<std::collections::HashMap<usize, u64>>> = std::sync::Mutex::new(None);

/// A view of placed texture `texture` from level `first` is made.
pub(crate) fn viewed(texture: usize, first: u32) {
    let mut partly = PARTLY.lock().unwrap_or_else(|e| e.into_inner());
    let partly = partly.get_or_insert_with(std::collections::HashMap::new);
    if first == 0 {
        if let Some(since) = partly.remove(&texture) {
            note(Kind::Full, since);
            tline(Kind::Full, texture as u64, 0, since, 0, 0, 0, 0, false);
        }
    } else if partly.len() < 1 << 20 {
        partly.entry(texture).or_insert_with(crate::host::now_ms);
    }
}

/// Texture `texture`'s larger levels were copied from the store (the list
/// that did it has been sent): shown whole from now on.
pub(crate) fn whole(texture: usize) {
    let since = PARTLY.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|p| p.remove(&texture));
    if let Some(since) = since {
        note(Kind::Full, since);
        tline(Kind::Full, texture as u64, 0, since, 0, 0, 0, 0, false);
    }
}

/// A texture is let go: no longer waited for.
pub(crate) fn gone(texture: usize) {
    if let Some(partly) = PARTLY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        partly.remove(&texture);
    }
}

/// The bucket bound under which `share` of `counts` lie.
fn under(counts: &[u64], share: f64) -> String {
    let all: u64 = counts.iter().sum();
    if all == 0 {
        return "-".into();
    }
    let want = (all as f64 * share).ceil() as u64;
    let mut seen = 0;
    for (i, &c) in counts.iter().enumerate() {
        seen += c;
        if seen >= want {
            return match BOUNDS[i] {
                u64::MAX => ">128 s".into(),
                b => format!("<{b} ms"),
            };
        }
    }
    "-".into()
}

/// The line: per kind, how many since the start, their mean, and under
/// which bound half, nine tenths and 99 in 100 of them were.
pub(crate) fn line() -> String {
    const NAMES: [&str; KINDS] = [
        "written to shown up to date, memory there",
        "the same after waiting for memory",
        "upload to a sharper level shown",
        "upload to a new texture shown",
        "first viewed in part to shown whole",
        "last look that found the memory away to the upload",
        "waiting for memory, before it was there",
        "waiting for memory, after it was there",
        "waiting, first upload in this wait",
        "first wait, before its memory was there",
        "first wait, after its memory was there",
        "waiting, already uploaded in this wait",
    ];
    let mut parts = Vec::new();
    for (k, name) in NAMES.iter().enumerate() {
        let counts: Vec<u64> = COUNTS[k].iter().map(|c| c.load(Relaxed)).collect();
        let n: u64 = counts.iter().sum();
        let mean = SUMS[k].load(Relaxed) as f64 / n.max(1) as f64;
        parts.push(format!(
            "{name}: {n}, mean {mean:.0} ms, half {}, 90% {}, 99% {}",
            under(&counts, 0.5),
            under(&counts, 0.9),
            under(&counts, 0.99)
        ));
    }
    parts.join("; ")
}

/// The kinds the window line reports (Data Pack 7 1b): the slot written to
/// shown, after waiting for its memory or not, and an upload to the slot
/// showing it.
#[cfg(feature = "diagnostics")]
const WINDOWED: [(Kind, &str); 5] = [
    (Kind::Ready, "ready"),
    (Kind::Waited, "waited"),
    (Kind::New, "new"),
    (Kind::Sharper, "sharper"),
    (Kind::Full, "whole"),
];

/// Counts and sums at the last [`window_line`].
#[cfg(feature = "diagnostics")]
static LAST: std::sync::Mutex<Option<([[u64; BOUNDS.len()]; KINDS], [u64; KINDS])>> = std::sync::Mutex::new(None);

/// What of `counts` and `sum` is new since `last`: per kind, how many, the
/// mean, and under which bound nine tenths of them were.
#[cfg(any(test, feature = "diagnostics"))]
fn window(counts: &[u64], sum: u64, last: Option<(&[u64], u64)>) -> (u64, f64, String) {
    let new: Vec<u64> = match last {
        Some((was, _)) => counts.iter().zip(was).map(|(n, w)| n.saturating_sub(*w)).collect(),
        None => counts.to_vec(),
    };
    let sum = sum.saturating_sub(last.map_or(0, |l| l.1));
    let n: u64 = new.iter().sum();
    (n, sum as f64 / n.max(1) as f64, under(&new, 0.9))
}

/// Textures shown since the last call (the reporting window; the first
/// call: since the start), per kind of [`WINDOWED`]: count, mean and nine
/// tenths. Burst time, window by window; the title's requests carry no
/// area or scene of their own to report it by.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_line() -> String {
    let counts: [[u64; BOUNDS.len()]; KINDS] = std::array::from_fn(|k| std::array::from_fn(|b| COUNTS[k][b].load(Relaxed)));
    let sums: [u64; KINDS] = std::array::from_fn(|k| SUMS[k].load(Relaxed));
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let parts: Vec<String> = WINDOWED
        .iter()
        .map(|&(kind, name)| {
            let k = kind as usize;
            let (n, mean, p90) = window(&counts[k], sums[k], last.as_ref().map(|(c, s)| (&c[k][..], s[k])));
            format!("{name} {n}, mean {mean:.0} ms, 90% {p90}")
        })
        .collect();
    *last = Some((counts, sums));
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_what_came_since_the_last() {
        let mut counts = [0u64; 16];
        counts[1] = 5; // under 33 ms
        counts[9] = 5; // under 4 s
        let (n, mean, p90) = window(&counts, 5 * 20 + 5 * 3000, None);
        assert_eq!((n, mean as u64, p90.as_str()), (10, 1510, "<4000 ms"));
        let was = counts;
        counts[1] += 9;
        counts[3] += 1; // under 100 ms
        let (n, mean, p90) = window(&counts, 5 * 20 + 5 * 3000 + 9 * 20 + 90, Some((&was, 5 * 20 + 5 * 3000)));
        assert_eq!((n, mean as u64, p90.as_str()), (10, 27, "<33 ms"));
        let (n, _, p90) = window(&counts, 0, Some((&counts, 0)));
        assert_eq!((n, p90.as_str()), (0, "-"));
    }

    #[test]
    fn shares_by_bucket() {
        let counts = [0, 5, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        assert_eq!(under(&counts, 0.5), "<33 ms");
        assert_eq!(under(&counts, 0.9), "<100 ms");
        assert_eq!(under(&counts, 0.99), ">128 s");
        assert_eq!(under(&[0; 16], 0.5), "-");
    }
}
