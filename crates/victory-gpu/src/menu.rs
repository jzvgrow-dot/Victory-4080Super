//! The F1 menu: an overlay on the present path (`VICTORY_MENU=1` starts it
//! open; F1 shows and hides it while our window has the focus), and the
//! input suppression that goes with it. While the menu is open the title
//! sees no gameplay input at all — `Hub::poll` in victory-hle reads
//! `menu_open()` and substitutes empty pads, keys and mouse — while the menu
//! itself reads the keyboard directly with `GetAsyncKeyState`, outside the
//! Hub stream, so navigation still works under suppression.
//!
//! The rows are read-only status for now: which frame-generation provider
//! this build compiled in, whether the port guard is on, the write-marks
//! mode, and the input state. Their actions land with Brief 29's mod-menu
//! design; until then Enter on a row does nothing, on purpose.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_F1, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId,
};

/// Whether the menu starts open.
fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_MENU"))
}

/// Whether the menu is open now.
fn open_flag() -> &'static AtomicBool {
    static OPEN: OnceLock<AtomicBool> = OnceLock::new();
    OPEN.get_or_init(|| AtomicBool::new(asked()))
}

/// Whether the menu is open. Read by victory-hle's `Hub::poll` to suppress
/// the title's input, and by the panel to paint the menu instead of the HUD.
pub fn menu_open() -> bool {
    open_flag().load(Ordering::Relaxed)
}

/// Open or close the menu. The panel toggles it on F1; tests set it
/// directly.
pub fn set_menu_open(open: bool) {
    open_flag().store(open, Ordering::Relaxed);
}

/// The selected row, as an index into `rows()`.
fn selected_flag() -> &'static AtomicUsize {
    static SELECTED: OnceLock<AtomicUsize> = OnceLock::new();
    SELECTED.get_or_init(AtomicUsize::default)
}

pub(crate) fn selected() -> usize {
    selected_flag().load(Ordering::Relaxed)
}

fn set_selected(index: usize) {
    selected_flag().store(index, Ordering::Relaxed);
}

/// A key was pressed since the last call, with one of our windows in front.
/// Mirrors the panel's F3 edge detection, per key.
fn edge(vk: u16) -> bool {
    static DOWN: AtomicBool = AtomicBool::new(false);
    // SAFETY: a plain query.
    let down = unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
    // One shared latch for all keys: a key is an edge only when nothing was
    // down last call and this one is now. Two keys at once still move one
    // row; the menu does not need chords.
    if DOWN.swap(down, Ordering::Relaxed) || !down {
        return false;
    }
    let mut process = 0;
    // SAFETY: plain queries; room for the answer.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

/// F1 was pressed since the last call, with one of our windows in front.
pub(crate) fn pressed() -> bool {
    edge(VK_F1)
}

/// What the menu keys did since the last call.
pub(crate) enum Nav {
    Up,
    Down,
    Select,
    Close,
}

/// The menu keys, edge-detected. F1 closes too (handled by `pressed()` in
/// the panel's frame); Escape closes here so the menu can be left from the
/// keyboard without toggling.
pub(crate) fn navigate() -> Option<Nav> {
    if edge(VK_ESCAPE) {
        Some(Nav::Close)
    } else if edge(VK_UP) {
        Some(Nav::Up)
    } else if edge(VK_DOWN) {
        Some(Nav::Down)
    } else if edge(VK_RETURN) {
        Some(Nav::Select)
    } else {
        None
    }
}

/// Move the selection one row, wrapping at the ends.
pub(crate) fn move_selection(down: bool) {
    let count = rows().len();
    if count == 0 {
        return;
    }
    let at = selected();
    let next = if down {
        (at + 1) % count
    } else {
        at.checked_sub(1).unwrap_or(count - 1)
    };
    set_selected(next);
}

/// One read-only status row: its label and its current value.
pub(crate) struct Row {
    pub label: &'static str,
    pub value: String,
}

/// The rows the menu paints. Read fresh on every paint so the values track
/// the run; the row set itself is fixed until Brief 29 adds actions.
pub(crate) fn rows() -> Vec<Row> {
    let provider = if cfg!(feature = "fg-ffx") {
        "FFX"
    } else if cfg!(feature = "fg-dlssg") {
        "DLSS-G"
    } else {
        "NONE"
    };
    let write_marks = std::env::var("VICTORY_WRITE_MARKS")
        .unwrap_or_else(|_| "OFF".to_string())
        .to_ascii_uppercase();
    vec![
        Row { label: "FRAME GEN", value: provider.to_string() },
        Row {
            label: "PORT GUARD",
            value: if crate::switch::on("VICTORY_PORT_GUARD") {
                "ON".to_string()
            } else {
                "OFF".to_string()
            },
        },
        Row { label: "WRITE MARKS", value: write_marks },
        Row { label: "INPUT", value: "SUPPRESSED".to_string() },
    ]
}
