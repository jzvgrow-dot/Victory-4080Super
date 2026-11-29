//! The calls the title makes on our objects, counted by kind and slot
//! (`VICTORY_SLOT_CENSUS=1`, Brief 69's census): which methods of the
//! device, queues, lists and the rest it calls, and how often, including
//! the ones we left unwritten.
//!
//! How: an object handed to the title points at a counting twin of its
//! table instead of the table itself. Each twin entry is a trampoline that
//! counts the call and jumps to the same slot of the original table, whose
//! address the twin keeps just before its entries. Arguments pass as they
//! are (only the scratch register `rax` is used, as in
//! `replay::hook::noted`), so no method's signature needs knowing, and the
//! title's return address is the method's own: a method that looks at its
//! caller sees the title.
//!
//! Off by default: then nothing is twinned and nothing is counted. On, each
//! call costs a locked increment, contended between the title's recording
//! threads on the busiest slots: a census run is not a performance run.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::object::{MAX_SLOTS as SLOTS, This};

/// Object kinds (`object::DEVICE` .. `object::PIPELINE`).
const KINDS: usize = 16;

static COUNTS: [AtomicU64; KINDS * SLOTS] = [const { AtomicU64::new(0) }; KINDS * SLOTS];

/// Whether calls are counted (`VICTORY_SLOT_CENSUS=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_SLOT_CENSUS").is_some_and(|v| v == "1"))
}

/// Calls to slot `slot` of `kind` objects so far.
pub(crate) fn calls(kind: usize, slot: usize) -> u64 {
    COUNTS[kind * SLOTS + slot].load(Ordering::Relaxed)
}

/// A counted call to slot `AT % SLOTS` of a `AT / SLOTS` object: counts it
/// and goes on to the same slot of the table the twin stands for.
#[unsafe(naked)]
unsafe extern "system" fn counted<const AT: usize>() {
    core::arch::naked_asm!(
        "lock inc qword ptr [rip + {counts} + {at} * 8]",
        // The object's table (the twin's entries), then the original table
        // the twin keeps before them, then its entry for this slot.
        "mov rax, qword ptr [rcx]",
        "mov rax, qword ptr [rax - 8]",
        "jmp qword ptr [rax + {slot} * 8]",
        counts = sym COUNTS,
        at = const AT,
        slot = const AT % SLOTS,
    )
}

/// One kind's trampolines, slot by slot.
macro_rules! trampolines {
    ($kind:literal) => {
        trampolines!(@ $kind;
            0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
            32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60
            61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89
            90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111 112 113
            114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135
            136 137 138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157
            158 159)
    };
    (@ $kind:literal; $($slot:literal)*) => {
        [$(counted::<{ $kind * SLOTS + $slot }> as *const ()),*]
    };
}

struct Trampolines([[*const (); SLOTS]; KINDS]);
// SAFETY: function addresses only, never written.
unsafe impl Sync for Trampolines {}

static TRAMPOLINES: Trampolines = Trampolines([
    trampolines!(0),
    trampolines!(1),
    trampolines!(2),
    trampolines!(3),
    trampolines!(4),
    trampolines!(5),
    trampolines!(6),
    trampolines!(7),
    trampolines!(8),
    trampolines!(9),
    trampolines!(10),
    trampolines!(11),
    trampolines!(12),
    trampolines!(13),
    trampolines!(14),
    trampolines!(15),
]);

/// A counting twin of one table: the original's address, then the entries
/// objects call through. Never freed: an object may use it while it dies.
#[repr(C)]
struct Twin {
    original: *const *const (),
    table: [*const (); SLOTS],
}

/// The twins made, by (original table, kind): the twin's entries.
static TWINS: Mutex<BTreeMap<(usize, usize), usize>> = Mutex::new(BTreeMap::new());

/// Points `this`, a new `kind` object not yet handed to the title, at the
/// counting twin of its table, when the census is on.
pub(crate) fn count(this: This, kind: usize) {
    if on() && kind < KINDS && !this.is_null() {
        // SAFETY: one of our objects, alive.
        let object = unsafe { &*this };
        let original = object.table();
        let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
        if twins.values().any(|&t| t == original as usize) {
            // Twinned already (the device, asked for again).
            return;
        }
        let first = twins.is_empty();
        let twin = *twins.entry((original as usize, kind)).or_insert_with(|| {
            let twin: &'static Twin = Box::leak(Box::new(Twin {
                original,
                table: TRAMPOLINES.0[kind],
            }));
            twin.table.as_ptr() as usize
        });
        drop(twins);
        object.set_table(twin as *const *const ());
        if first {
            start_reporting();
        }
    }
}

/// The ray-tracing path's dispatches by pipeline (Brief 70's census): by
/// (the pipeline's first shader hash, its class), how many were asked for
/// and how many ran. Classes: `builder` (one of the structure builder's),
/// `reads by address` (walks or reads title memory by raw address: the
/// traversal programs), and the left-out ones by the reason they were left
/// out. Diagnostics builds only, with the slot census on.
static RT: Mutex<BTreeMap<(String, &'static str), [u64; 2]>> = Mutex::new(BTreeMap::new());

/// Counts one dispatch or draw of the ray-tracing path: `ran` whether it
/// went to the card.
#[cfg(feature = "diagnostics")]
pub(crate) fn rt(hash: Option<String>, class: &'static str, ran: bool) {
    if !on() {
        return;
    }
    let mut rt = RT.lock().unwrap_or_else(|e| e.into_inner());
    let e = rt.entry((hash.unwrap_or_else(|| "?".into()), class)).or_default();
    e[0] += 1;
    if ran {
        e[1] += 1;
    }
}

/// The class of a dropped pipeline's reason, if it is the ray-tracing
/// path's (the reasons `pipeline::note_drop` and `draw.rs` give).
#[cfg(feature = "diagnostics")]
pub(crate) fn rt_class_of(why: &str) -> Option<&'static str> {
    if why.contains("structure builder") {
        Some("builder")
    } else if why.contains("shades ray-tracing hits") {
        Some("resolve, left out")
    } else if why.contains("ray activation") {
        Some("activate rays, left out")
    } else {
        None
    }
}

/// One line per class, pipelines busiest first, cumulative.
fn rt_report() {
    let rt = RT.lock().unwrap_or_else(|e| e.into_inner());
    let mut by: BTreeMap<&'static str, Vec<(&String, [u64; 2])>> = BTreeMap::new();
    for ((hash, class), n) in rt.iter() {
        by.entry(class).or_default().push((hash, *n));
    }
    for (class, mut list) in by {
        list.sort_by_key(|(_, n)| std::cmp::Reverse(n[0]));
        let asked: u64 = list.iter().map(|(_, n)| n[0]).sum();
        let ran: u64 = list.iter().map(|(_, n)| n[1]).sum();
        let each: Vec<String> = list.iter().take(64).map(|(h, n)| format!("{h} {}/{}", n[1], n[0])).collect();
        tracing::info!(
            "rt census, {class}: {} pipelines, {ran} of {asked} dispatches ran so far; by first shader hash, ran/asked, busiest first: {}",
            list.len(),
            each.join(", ")
        );
    }
}

/// Every minute, the counts so far (since the start: the last lines of a
/// run are its totals), one line per kind with calls.
fn start_reporting() {
    tracing::info!(
        "slot census on (VICTORY_SLOT_CENSUS=1): every call to our objects is counted by kind and slot; totals since the start every 60 s"
    );
    let _ = std::thread::Builder::new()
        .name("victory-census".into())
        .spawn(|| {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(60));
                report();
            }
        });
}

/// One line per kind: its calls so far, then each slot called (by byte
/// offset, as the code's slot comments give them), busiest first, the
/// slots we left unwritten marked `!`.
pub(crate) fn report() {
    let twins: Vec<((usize, usize), usize)> = TWINS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(&k, &v)| (k, v))
        .collect();
    for kind in 0..KINDS {
        let mut slots: Vec<(usize, u64)> = (0..SLOTS)
            .map(|slot| (slot, calls(kind, slot)))
            .filter(|&(_, n)| n > 0)
            .collect();
        if slots.is_empty() {
            continue;
        }
        slots.sort_by_key(|&(slot, n)| (std::cmp::Reverse(n), slot));
        let total: u64 = slots.iter().map(|&(_, n)| n).sum();
        // A slot is unwritten if it is in every original table of the kind.
        let unwritten = |slot: usize| {
            let originals: Vec<usize> = twins.iter().filter(|((_, k), _)| *k == kind).map(|((o, _), _)| *o).collect();
            !originals.is_empty()
                && originals.iter().all(|&o| {
                    // SAFETY: an original table of ours, `SLOTS` entries
                    // long (every table is made from `missing_table`, at
                    // most that long; a shorter one is read only for slots
                    // the title called, which it has).
                    let entry = unsafe { *(o as *const *const ()).add(slot) };
                    crate::object::is_missing(kind, slot, entry)
                })
        };
        let listed: Vec<String> = slots
            .iter()
            .map(|&(slot, n)| format!("{:#x}{} {n}", slot * 8, if unwritten(slot) { "!" } else { "" }))
            .collect();
        tracing::info!(
            "slot census, {}: {total} calls so far in {} slots (by offset, busiest first; ! = not implemented): {}",
            crate::object::kind_name(kind),
            slots.len(),
            listed.join(", ")
        );
    }
    crate::list::wait_shapes_line();
    rt_report();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{Object, Table};

    extern "system" fn twice(_: This, a: u64, b: u64, c: u64, d: u64, e: u64) -> u64 {
        2 * (a + b + c + d + e)
    }

    #[test]
    fn a_twinned_call_is_counted_and_reaches_the_method_with_every_argument() {
        // A table of our own whose slot 5 is `twice`, and an object on it.
        static OWN: Table<8> = Table([
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            twice as *const (),
            std::ptr::null(),
            std::ptr::null(),
        ]);
        let object: &'static Object = Box::leak(Box::new(Object::new(&OWN)));
        let this: This = object;
        // Twin it whatever the switch says (kind 13, which no other test
        // makes objects of).
        let twin: &'static Twin = Box::leak(Box::new(Twin {
            original: object.table(),
            table: TRAMPOLINES.0[13],
        }));
        object.set_table(twin.table.as_ptr());
        let before = calls(13, 5);
        // SAFETY: slot 5 of the twin forwards to `twice`'s signature.
        let f: extern "system" fn(This, u64, u64, u64, u64, u64) -> u64 =
            unsafe { std::mem::transmute(*object.table().add(5)) };
        // Five arguments: the fifth and sixth words go on the stack.
        assert_eq!(f(this, 1, 2, 3, 4, 5), 30);
        assert_eq!(f(this, 10, 0, 0, 0, 0), 20);
        assert_eq!(calls(13, 5) - before, 2);
    }
}
