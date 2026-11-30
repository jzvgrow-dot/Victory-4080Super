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
//! `replay::hook::noted`), and the title's return address is the method's
//! own: a method that looks at its caller sees the title.
//!
//! One thing about a call does need knowing: where `this` sits. Almost
//! every method takes it in the first register — but a method returning a
//! value too big for a register (on x64, anything but 1, 2, 4 or 8 bytes)
//! is called with a hidden first argument pointing at the caller's buffer
//! for the value, and `this` moves to the second register. A trampoline
//! that reads the table through the first register then reads the buffer
//! as if it were the object and faults on its contents — that is how the
//! census first crashed a run, two seconds in, at the device's
//! `GetCustomHeapProperties`. So those slots ([`SRET_SLOTS`]) get a twin
//! entry of the second shape, which reads the table through the second
//! register instead. Both shapes leave every argument register and the
//! stack exactly as the title set them.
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
/// and goes on to the same slot of the table the twin stands for. `this`
/// is the call's first argument, in the first register.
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

/// The same counted call for a method that returns a value too big for a
/// register: the caller passes a hidden first argument pointing at its
/// buffer for the value, so `this` is the second argument, in the second
/// register. The first register (the buffer) passes untouched, as does
/// everything else; the method writes the value through it and hands the
/// buffer's address back, exactly as if no twin stood in between.
#[unsafe(naked)]
unsafe extern "system" fn counted_sret<const AT: usize>() {
    core::arch::naked_asm!(
        "lock inc qword ptr [rip + {counts} + {at} * 8]",
        // The object's table (the twin's entries), then the original table
        // the twin keeps before them, then its entry for this slot.
        "mov rax, qword ptr [rdx]",
        "mov rax, qword ptr [rax - 8]",
        "jmp qword ptr [rax + {slot} * 8]",
        counts = sym COUNTS,
        at = const AT,
        slot = const AT % SLOTS,
    )
}

/// The slots, per kind, whose method returns a value too big for a
/// register and is therefore called with the hidden buffer argument (see
/// [`counted_sret`]). Read off the tables themselves: these are exactly
/// the slots whose method is written in that shape — a hidden `out` for
/// the value first, `this` second, the buffer handed back. In this tree
/// that is only the device's three size queries: the two allocation infos
/// (16 bytes each) and the custom heap properties (20 bytes). Every other
/// method of every table takes `this` first — the description getters
/// included, which these interfaces shape as (this, out) calls — and the
/// register-sized value returns (handles, `LUID`, counts) are ordinary
/// first-argument calls too. A method added in the hidden-argument shape
/// must be added here as well, or its first counted call faults.
const SRET_SLOTS: [&[usize]; KINDS] = [
    &[25, 26, 108], // device: 0xc8, 0xd0, 0x360
    &[],            // DXGI device
    &[],            // adapter
    &[],            // factory
    &[],            // output
    &[],            // heap
    &[],            // resource
    &[],            // fence
    &[],            // command queue
    &[],            // command allocator
    &[],            // command list
    &[],            // descriptor heap
    &[],            // root signature
    &[],            // query heap
    &[],            // command signature
    &[],            // pipeline state
];

/// One kind's trampolines of one shape, slot by slot.
macro_rules! trampolines {
    ($shape:ident; $kind:literal) => {
        trampolines!(@ $shape; $kind;
            0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31
            32 33 34 35 36 37 38 39 40 41 42 43 44 45 46 47 48 49 50 51 52 53 54 55 56 57 58 59 60
            61 62 63 64 65 66 67 68 69 70 71 72 73 74 75 76 77 78 79 80 81 82 83 84 85 86 87 88 89
            90 91 92 93 94 95 96 97 98 99 100 101 102 103 104 105 106 107 108 109 110 111 112 113
            114 115 116 117 118 119 120 121 122 123 124 125 126 127 128 129 130 131 132 133 134 135
            136 137 138 139 140 141 142 143 144 145 146 147 148 149 150 151 152 153 154 155 156 157
            158 159)
    };
    (@ $shape:ident; $kind:literal; $($slot:literal)*) => {
        [$($shape::<{ $kind * SLOTS + $slot }> as *const ()),*]
    };
}

struct Trampolines([[*const (); SLOTS]; KINDS]);
// SAFETY: function addresses only, never written.
unsafe impl Sync for Trampolines {}

static TRAMPOLINES: Trampolines = Trampolines([
    trampolines!(counted; 0),
    trampolines!(counted; 1),
    trampolines!(counted; 2),
    trampolines!(counted; 3),
    trampolines!(counted; 4),
    trampolines!(counted; 5),
    trampolines!(counted; 6),
    trampolines!(counted; 7),
    trampolines!(counted; 8),
    trampolines!(counted; 9),
    trampolines!(counted; 10),
    trampolines!(counted; 11),
    trampolines!(counted; 12),
    trampolines!(counted; 13),
    trampolines!(counted; 14),
    trampolines!(counted; 15),
]);

/// The hidden-argument shape's trampolines, for [`SRET_SLOTS`].
static TRAMPOLINES_SRET: Trampolines = Trampolines([
    trampolines!(counted_sret; 0),
    trampolines!(counted_sret; 1),
    trampolines!(counted_sret; 2),
    trampolines!(counted_sret; 3),
    trampolines!(counted_sret; 4),
    trampolines!(counted_sret; 5),
    trampolines!(counted_sret; 6),
    trampolines!(counted_sret; 7),
    trampolines!(counted_sret; 8),
    trampolines!(counted_sret; 9),
    trampolines!(counted_sret; 10),
    trampolines!(counted_sret; 11),
    trampolines!(counted_sret; 12),
    trampolines!(counted_sret; 13),
    trampolines!(counted_sret; 14),
    trampolines!(counted_sret; 15),
]);

/// A kind's twin entries: the ordinary trampolines, with the
/// hidden-argument slots ([`SRET_SLOTS`]) swapped for their shape.
fn twin_table(kind: usize) -> [*const (); SLOTS] {
    let mut table = TRAMPOLINES.0[kind];
    for &slot in SRET_SLOTS[kind] {
        table[slot] = TRAMPOLINES_SRET.0[kind][slot];
    }
    table
}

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
                table: twin_table(kind),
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

    #[test]
    fn only_the_hidden_argument_slots_get_the_second_shape() {
        for kind in 0..KINDS {
            let twin = twin_table(kind);
            for slot in 0..SLOTS {
                let want = if SRET_SLOTS[kind].contains(&slot) {
                    TRAMPOLINES_SRET.0[kind][slot]
                } else {
                    TRAMPOLINES.0[kind][slot]
                };
                assert_eq!(twin[slot], want, "kind {kind} slot {slot}");
            }
        }
        // The enumeration itself: the device's three size queries, nothing
        // else, in no other kind.
        assert!(matches!(SRET_SLOTS[0], [25, 26, 108]));
        assert!(SRET_SLOTS[1..].iter().all(|slots| slots.is_empty()));
    }

    /// A method in the hidden-argument shape: the value (three words, too
    /// big for a register) goes through the first argument, `this` is the
    /// second, and the buffer's address is handed back.
    extern "system" fn big_value(out: *mut [u64; 3], this: This, a: u64) -> *mut [u64; 3] {
        // SAFETY: the caller passes room for three words.
        unsafe { out.write([a, this as u64, a + 1]) };
        out
    }

    #[test]
    fn a_twinned_hidden_argument_call_is_counted_and_reaches_the_method() {
        // A table whose slot 25 (a device size query's slot) is `big_value`,
        // and an object on it, twinned the way `count` twins the device.
        static OWN: Table<160> = {
            let mut f = [std::ptr::null(); 160];
            f[25] = big_value as *const ();
            Table(f)
        };
        let object: &'static Object = Box::leak(Box::new(Object::new(&OWN)));
        let this: This = object;
        let twin: &'static Twin = Box::leak(Box::new(Twin {
            original: object.table(),
            table: twin_table(0),
        }));
        object.set_table(twin.table.as_ptr());
        let before = calls(0, 25);
        // SAFETY: slot 25 of the twin forwards to `big_value`'s signature.
        let f: extern "system" fn(*mut [u64; 3], This, u64) -> *mut [u64; 3] =
            unsafe { std::mem::transmute(*object.table().add(25)) };
        // The buffer starts full of the kind of garbage a stack buffer
        // holds — the first shape's trampoline would read it as the
        // object's table and fault on the word before it.
        let mut buffer = [0x0003_0000_0050_u64; 3];
        let back = f(&mut buffer, this, 7);
        assert_eq!(back, &raw mut buffer);
        assert_eq!(buffer, [7, this as u64, 8]);
        assert_eq!(calls(0, 25) - before, 1);
    }
}
