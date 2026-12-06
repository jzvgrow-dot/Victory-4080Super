//! The F1 settings menu: an overlay on the present path, painted by the
//! panel on its own canvas (`host::panel`), and the input suppression
//! that goes with it. While the menu is open the title sees no gameplay
//! input at all — `Hub::poll` in victory-hle reads `menu_open()` and
//! substitutes empty pads, keys and mouse — while the menu itself reads
//! the keyboard directly with `GetAsyncKeyState` on a thread of its own,
//! outside the Hub stream, so navigation still works under suppression.
//!
//! The rows are the run's real settings: the launcher's choices
//! (`VICTORY_MENU_*`, mapped by `scripts/play.ps1`) and the layer's own
//! switches. Left/Right change a row; the LIVE ones (the frame-rate
//! line, the F3 panel, and frame generation when this run started with
//! it) apply at once, the rest are saved to `victory-settings.txt`
//! (`VICTORY_MENU_FILE`) and apply at the next start. SAVE AND RESTART
//! NOW writes the file and starts the launcher again; PRELOAD SHADERS
//! does the same with `VICTORY_PRELOAD=1`, so the launcher translates
//! every shader before the title starts.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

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

/// Open or close the menu. The panel's frame hook runs the menu's own
/// key handling; tests set it directly.
pub fn set_menu_open(open: bool) {
    open_flag().store(open, Ordering::Relaxed);
}

/// The most characters a line of the menu holds (the panel paints the
/// lines at its body size: 44 of them fit its canvas).
const COLUMNS: usize = 44;

/// Lines of the box the panel paints: a title, a help line, a blank,
/// the settings shown, a blank, what the line picked does (`ABOUT`,
/// else blank), a note and the repository's link.
const ROWS: usize = 12;

/// The full height of the painted box; production pads and appends its
/// way there, and the layout test pins the count to this.
#[allow(dead_code)]
const LINES: usize = 3 + ROWS + 1 + 3 + 1 + 1;

/// The action that preloads shaders, and what is said of it while it is picked.
const PRELOAD: usize = 2;
const ABOUT_PRELOAD: [&str; 3] = [
    "MAKES EVERY SHADER AHEAD, THEN STARTS AGAIN.",
    "TAKES A WHILE: MAYBE A LONG TIME.",
    "A LATER UPDATE MAY NEED A NEW PRELOAD.",
];

/// The note after the first Enter on it: the second one does it.
const CONFIRM_PRELOAD: &str = "ENTER AGAIN: SAVE, EXIT AND PRELOAD";

/// The last line of the box: where this build comes from.
const REPO: &str = "GITHUB.COM/JZVGROW-DOT/VICTORY-4080SUPER";

/// One setting of the menu: the variable it stands for, its name, the
/// values it cycles through (the word saved, and the word shown), and
/// whether a change of it can apply while the title runs (frame
/// generation also can, when this run started with it: [`live`]).
struct Item {
    var: &'static str,
    label: &'static str,
    values: &'static [(&'static str, &'static str)],
    live: bool,
}

const ON_UNSET: &[(&str, &str)] = &[("1", "ON"), ("", "OFF")];
const UNSET_ON: &[(&str, &str)] = &[("", "OFF"), ("1", "ON")];
const STAGES: &[(&str, &str)] = &[("2", "2"), ("1", "1"), ("0", "0 OFF")];

/// The first value of each is what the launcher starts with.
#[rustfmt::skip]
const ITEMS: &[Item] = &[
    // The launcher's own choices.
    Item { var: "VICTORY_MENU_DLSS", label: "DLSS", values: &[("quality", "QUALITY"), ("balanced", "BALANCED"), ("performance", "PERFORMANCE"), ("off", "OFF")], live: false },
    // 2x is the only multiplier the providers here generate (one frame).
    Item { var: "VICTORY_MENU_FRAMEGEN", label: "FRAME GENERATION", values: &[("0", "OFF"), ("2", "2X")], live: false },
    Item { var: "VICTORY_MENU_FPS", label: "FRAME RATE CAP", values: &[("1000", "NONE"), ("120", "120"), ("60", "60"), ("30", "30 (THE GAME)")], live: false },
    Item { var: "VICTORY_FPS_LINE", label: "FPS AT THE TOP", values: &[("1", "ON"), ("0", "OFF")], live: true },
    Item { var: "VICTORY_PANEL", label: "STATS PANEL (F3)", values: &[("0", "OFF"), ("1", "ON")], live: true },
    Item { var: "VICTORY_MENU_CONSOLE", label: "CONSOLE", values: &[("series-x", "SERIES X"), ("series-s", "SERIES S (FASTER)")], live: false },
    Item { var: "VICTORY_MENU_RES", label: "SERIES X PICTURE", values: &[("1440", "2560X1440"), ("1080", "1920X1080"), ("720", "1280X720"), ("native", "NATIVE")], live: false },
    // The layer's switches.
    Item { var: "VICTORY_DLSS_PRESET", label: "DLSS MODEL", values: &[("", "DEFAULT"), ("k", "K"), ("j", "J"), ("m", "M"), ("l", "L")], live: false },
    Item { var: "VICTORY_AMBIENT", label: "LIGHT ESTIMATE", values: &[("0.8", "0.8"), ("1", "1"), ("0.5", "0.5"), ("", "OFF")], live: false },
    Item { var: "VICTORY_AMBIENT_AIR", label: "FOG CAP", values: &[("1.5", "1.5"), ("1", "1"), ("2", "2"), ("", "NONE")], live: false },
    Item { var: "VICTORY_BVH_BUILDER", label: "RAY TRACING (BROKEN)", values: UNSET_ON, live: false },
    Item { var: "VICTORY_EARLY_DEPTH", label: "EARLY DEPTH TEST", values: ON_UNSET, live: false },
    Item { var: "VICTORY_TEXTURE_NO_WAIT", label: "TEXTURE NO WAIT", values: ON_UNSET, live: false },
    Item { var: "VICTORY_PORT_GUARD", label: "PORT GUARD", values: UNSET_ON, live: false },
    Item { var: "VICTORY_WRITE_MARKS", label: "WRITE MARKS", values: &[("", "OFF"), ("1", "SKIP"), ("check", "CHECK")], live: false },
    Item { var: "VICTORY_RELAY", label: "RELAY", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_STEPS", label: "CARD STEPS", values: STAGES, live: false },
    Item { var: "VICTORY_INDIRECT_BATCH", label: "INDIRECT BATCH", values: STAGES, live: false },
    Item { var: "VICTORY_CARD_BUFFERS_MIN_KB", label: "CARD COMPARE MIN (KB)", values: &[("64", "64"), ("1024", "1024")], live: false },
    Item { var: "VICTORY_PORT_CONSTANTS", label: "CONSTANTS IN PLACE", values: UNSET_ON, live: false },
    Item { var: "VICTORY_FULLSCREEN", label: "FULLSCREEN", values: UNSET_ON, live: false },
];

/// The lines after the settings.
const ACTIONS: [&str; 5] = [
    "SAVE AND RESTART NOW",
    "SAVE FOR NEXT START",
    "PRELOAD SHADERS (RESTARTS THE GAME)",
    "RESET ALL TO PLAY DEFAULTS",
    "CLOSE",
];

/// Every menu row as JSON, for an external launcher sharing this file of
/// settings: variable, label, the values with their shown names, and
/// whether a change applies at once.
pub fn menu_items_json() -> String {
    let mut out = String::from("[");
    for (i, item) in ITEMS.iter().enumerate() {
        if i > 0 { out.push(','); }
        out.push_str(&format!("{{\"var\":\"{}\",\"name\":\"{}\",\"live\":{},\"values\":[", item.var, item.label, item.live));
        for (j, (v, label)) in item.values.iter().enumerate() {
            if j > 0 { out.push(','); }
            out.push_str(&format!("{{\"value\":\"{v}\",\"name\":\"{label}\"}}"));
        }
        out.push_str("]}");
    }
    out.push(']');
    out
}

/// When VICTORY_MENU_RESTART_FILE is set, a restart action writes its
/// word (`play`, `preload` or `clear`) to that file instead of starting
/// a launcher itself; the waiting launcher performs it and relaunches.
fn restart_file_word(word: &str) -> bool {
    let Some(path) = std::env::var_os("VICTORY_MENU_RESTART_FILE") else { return false; };
    match std::fs::write(&path, word) {
        Ok(()) => { tracing::info!(word, path = %std::path::Path::new(&path).display(), "settings menu: restart file written"); true }
        Err(e) => { tracing::warn!(error = %e, "settings menu: restart file not written"); false }
    }
}

fn get(var: &str) -> String {
    std::env::var(var).unwrap_or_default()
}

/// Starts `command_line` in a console window of its own, with that console's
/// input and output. (`std::process::Command` always hands its child this
/// process's standard handles: the restarted launcher then wrote into the
/// old launcher's pipe and log, not its own window, and kept the old
/// launcher waiting on that pipe.)
fn new_console(command_line: &str) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_CONSOLE, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let mut line: Vec<u16> = command_line.encode_utf16().chain(Some(0)).collect();
    // SAFETY: plain structs, zero is their empty value.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `line` is a writable, terminated UTF-16 string; no handles
    // inherited; this process's environment and folder.
    let made = unsafe {
        CreateProcessW(
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NEW_CONSOLE,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if made == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the two handles CreateProcessW gave, closed once.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

/// Whether a change of `item` shows at once. Frame generation does when
/// this run started with it (its provider is armed and presenting).
fn live(item: &Item) -> bool {
    item.live || (item.var == "VICTORY_MENU_FRAMEGEN" && crate::streamline::framegen_live())
}

/// Whether the frame-rate line is shown at the top while the menu is
/// closed (`VICTORY_FPS_LINE=0`: not; the menu changes it).
fn fps_line_on() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| AtomicBool::new(std::env::var_os("VICTORY_FPS_LINE").is_none_or(|v| v != "0")))
}

/// That line: the frames rendered a second and, while frame generation
/// shows more, those shown. The panel paints it while neither it nor
/// the menu is up (the panel has that corner then).
pub(crate) fn fps_line() -> Option<String> {
    if !fps_line_on().load(Ordering::Relaxed) {
        return None;
    }
    let fps = f64::from(crate::host::METER_FPS_TENTHS.load(Ordering::Relaxed)) / 10.0;
    if fps <= 0.0 {
        return None;
    }
    Some(match crate::streamline::shown_per_frame() {
        1 => format!("FPS: {fps:.1}"),
        per => format!("FPS: {fps:.1}  FG: {:.1}", fps * f64::from(per)),
    })
}

/// The index of `value` among the item's values (an unknown value: shown
/// as itself, at the end).
fn index_of(item: &Item, value: &str) -> Option<usize> {
    item.values.iter().position(|(v, _)| *v == value)
}

/// What the menu shows for `value`: its label, an unknown value as
/// itself, and a value the launcher did not set (a start without
/// play.ps1) as "NOT SET" rather than a blank.
fn shown_value(item: &Item, value: &str) -> String {
    match index_of(item, value) {
        Some(i) => item.values[i].1.to_owned(),
        None if value.is_empty() => "NOT SET".to_owned(),
        None => value.to_ascii_uppercase(),
    }
}

/// Keys pressed, gathered on a thread of their own every 10 ms: a frame
/// lasts 50 ms and more, and a short press would fall between two frames.
fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new().name("settings menu keys".into()).spawn(|| {
            const WATCHED: [u16; 7] = [VK_F1, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_ESCAPE];
            let mut was = [false; WATCHED.len()];
            loop {
                std::thread::sleep(Duration::from_millis(10));
                let mut process = 0;
                // SAFETY: plain queries; room for the answer.
                unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                let ours = process == std::process::id();
                for (i, &vk) in WATCHED.iter().enumerate() {
                    // SAFETY: a plain query.
                    let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                    if down && !was[i] {
                        keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                    }
                    was[i] = down;
                }
            }
        });
        Mutex::new(Vec::new())
    })
}

/// The menu of a presenter (the panel holds it).
pub(crate) struct Menu {
    /// The values chosen, by item (as at start until changed).
    pub(crate) values: Vec<String>,
    /// The values at start.
    pub(crate) started: Vec<String>,
    /// The line picked: an item, or an action after them.
    pub(crate) at: usize,
    pub(crate) note: String,
}

impl Menu {
    pub(crate) fn new() -> Menu {
        // Start the key thread now: F1 must be seen while the menu is closed.
        let _ = keys();
        let values: Vec<String> = ITEMS.iter().map(|i| get(i.var)).collect();
        Menu { started: values.clone(), values, at: 0, note: String::new() }
    }

    /// The first line of the window the picked line is shown in.
    fn first(&self) -> usize {
        let total = ITEMS.len() + ACTIONS.len();
        self.at.saturating_sub(ROWS / 2).min(total.saturating_sub(ROWS))
    }

    /// The index into `lines()` of the picked line (the panel marks it).
    pub(crate) fn selected_line(&self) -> usize {
        3 + (self.at - self.first())
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let total = ITEMS.len() + ACTIONS.len();
        let first = self.first();
        let mut out = vec![
            format!("{:<28}{}", "SETTINGS", "F1 OR ESC CLOSES"),
            "ARROWS PICK AND CHANGE, ENTER DOES IT".to_owned(),
            String::new(),
        ];
        for row in first..(first + ROWS).min(total) {
            let cursor = if row == self.at { '>' } else { ' ' };
            let line = if let Some(item) = ITEMS.get(row) {
                let value = &self.values[row];
                let shown = shown_value(item, value);
                let mark = if *value != self.started[row] {
                    if live(item) { " *LIVE" } else { " *" }
                } else if live(item) {
                    " LIVE"
                } else {
                    ""
                };
                format!("{cursor} {:<22} {shown}{mark}", item.label)
            } else {
                format!("{cursor} {}", ACTIONS[row - ITEMS.len()])
            };
            out.push(line.chars().take(COLUMNS).collect());
        }
        while out.len() < 3 + ROWS {
            out.push(String::new());
        }
        out.push(String::new());
        let about = if self.at == ITEMS.len() + PRELOAD { ABOUT_PRELOAD } else { [""; 3] };
        out.extend(about.iter().map(|l| (*l).to_owned()));
        out.push(if self.note.is_empty() {
            "* = CHANGED: NEXT START, UNLESS LIVE".to_owned()
        } else {
            self.note.clone()
        });
        out.push(REPO.to_owned());
        out
    }

    /// Changes item `i` by `step` (+1 / -1) through its values.
    fn change(&mut self, i: usize, step: isize) {
        let item = &ITEMS[i];
        let n = item.values.len() as isize;
        let now = index_of(item, &self.values[i]).map_or(-1, |x| x as isize);
        let next = if now < 0 {
            if step > 0 { 0 } else { n - 1 }
        } else {
            (now + step).rem_euclid(n)
        };
        self.values[i] = item.values[next as usize].0.to_owned();
        if live(item) {
            self.apply_live(i);
        }
        self.note.clear();
    }

    /// A setting the build reads at each use: changed in this run's
    /// environment at once.
    fn apply_live(&self, i: usize) {
        let (var, value) = (ITEMS[i].var, &self.values[i]);
        // SAFETY: the variables changed here are read by this build with
        // std::env::var at each use; Windows' environment block is locked
        // by the process heap's routines, and std holds its own lock.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(var);
            } else {
                std::env::set_var(var, value);
            }
        }
        match var {
            // Off (0) or the frames shown for each one rendered, from
            // the next present on.
            "VICTORY_MENU_FRAMEGEN" => crate::streamline::set_framegen(value.parse().unwrap_or(0)),
            "VICTORY_FPS_LINE" => fps_line_on().store(value != "0", Ordering::Relaxed),
            "VICTORY_PANEL" => crate::host::set_panel_shown(value == "1"),
            _ => {}
        }
    }

    /// Writes the changed values over those in the settings file.
    fn save(&mut self) -> bool {
        let Some(path) = std::env::var_os("VICTORY_MENU_FILE") else {
            self.note = "NO SETTINGS FILE: START WITH PLAY.PS1".to_owned();
            return false;
        };
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())))
            .filter(|(k, _)| k.starts_with("VICTORY_"))
            .collect();
        for (i, item) in ITEMS.iter().enumerate() {
            if self.values[i] == self.started[i] {
                continue;
            }
            kept.retain(|(k, _)| k != item.var);
            kept.push((item.var.to_owned(), self.values[i].clone()));
        }
        let mut text = String::from(
            "# Saved by the F1 menu; scripts\\play.ps1 applies these over its own settings (an empty value: unset).\r\n",
        );
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\r\n"));
        }
        match std::fs::write(&path, text) {
            Ok(()) => {
                tracing::info!(path = %std::path::Path::new(&path).display(), "settings menu: saved");
                self.started = self.values.clone();
                self.note = "SAVED. APPLIES AT THE NEXT START".to_owned();
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                false
            }
        }
    }

    /// Starts the launcher again in a new console, a few seconds on, and
    /// ends this run. `preload`: the launcher makes every shader first
    /// (`VICTORY_PRELOAD=1`, for that start alone).
    fn restart(&mut self, preload: bool) {
        if restart_file_word(if preload { "preload" } else { "play" }) {
            // SAFETY: as in the launcher restart below: nothing left to save.
            unsafe {
                use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                TerminateProcess(GetCurrentProcess(), 0);
            }
            std::process::exit(0);
        }
        let Some(play) = std::env::var_os("VICTORY_MENU_PLAY") else {
            self.note = "SAVED. START THE LAUNCHER AGAIN YOURSELF".to_owned();
            return;
        };
        let play = play.to_string_lossy().replace('\'', "''");
        let args = get("VICTORY_MENU_ARGS");
        // The preload is asked by VICTORY_PRELOAD=1, which the launcher
        // reads (a flag for the script given to victory.exe would be
        // refused, and the window closed before it could be read). A
        // launcher that fails keeps its window until Enter.
        let command = format!(
            "Start-Sleep 3; {}& '{play}' {args}; if ($LASTEXITCODE) {{ Read-Host 'The start failed (see above). Press Enter to close this window' }}",
            if preload { "$env:VICTORY_PRELOAD='1'; " } else { "" }
        );
        match new_console(&format!(
            "powershell.exe -NoProfile -ExecutionPolicy Bypass -Command \"{}\"",
            command.replace('"', "\\\"")
        )) {
            Ok(()) => {
                tracing::info!(command, preload, "settings menu: restarting");
                // Ended at once: std::process::exit runs the DLLs'
                // unloading, which with Streamline loaded did not come
                // back (a windowless leftover process).
                // SAFETY: this process, with nothing of its own left to save.
                unsafe {
                    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
                    TerminateProcess(GetCurrentProcess(), 0);
                }
                std::process::exit(0);
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: restart failed");
                self.note = "SAVED, BUT THE RESTART FAILED".to_owned();
            }
        }
    }

    /// Removes the settings file: the launcher's own settings at the next start.
    fn reset(&mut self) {
        if let Some(path) = std::env::var_os("VICTORY_MENU_FILE") {
            let _ = std::fs::remove_file(path);
        }
        self.note = "RESET. PLAY DEFAULTS AT THE NEXT START".to_owned();
    }

    /// A frame was presented: the keys pressed since the last one.
    /// `true`: the panel repaints (the menu opened, closed or changed).
    pub(crate) fn frame(&mut self) -> bool {
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            return false;
        }
        let total = ITEMS.len() + ACTIONS.len();
        let mut repaint = false;
        for vk in pressed {
            let open = menu_open();
            if vk == VK_F1 || (open && vk == VK_ESCAPE) {
                set_menu_open(!open && vk == VK_F1);
                self.note.clear();
                repaint = true;
                continue;
            }
            if !open {
                continue;
            }
            // Only an Enter right after the first one starts a preload.
            let confirmed = self.note == CONFIRM_PRELOAD;
            if confirmed {
                self.note.clear();
            }
            match vk {
                VK_UP => self.at = (self.at + total - 1) % total,
                VK_DOWN => self.at = (self.at + 1) % total,
                VK_LEFT if self.at < ITEMS.len() => self.change(self.at, -1),
                VK_RIGHT if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_RETURN if self.at < ITEMS.len() => self.change(self.at, 1),
                VK_RETURN => match self.at - ITEMS.len() {
                    0 => {
                        if self.save() {
                            self.restart(false);
                        }
                    }
                    1 => {
                        self.save();
                    }
                    PRELOAD if !confirmed => self.note = CONFIRM_PRELOAD.to_owned(),
                    PRELOAD => {
                        if self.save() {
                            self.restart(true);
                        }
                    }
                    3 => self.reset(),
                    _ => set_menu_open(false),
                },
                _ => {}
            }
            repaint = true;
        }
        repaint
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_menu() -> Menu {
        let mut menu = Menu {
            values: ITEMS.iter().map(|_| String::new()).collect(),
            started: Vec::new(),
            at: 0,
            note: String::new(),
        };
        menu.started = menu.values.clone();
        menu
    }

    #[test]
    fn every_line_fits() {
        let mut menu = blank_menu();
        for at in 0..ITEMS.len() + ACTIONS.len() {
            menu.at = at;
            let lines = menu.lines();
            assert_eq!(lines.len(), LINES);
            for line in &lines {
                assert!(line.len() <= COLUMNS, "{line}");
            }
        }
    }

    #[test]
    fn the_link_is_always_right_under_the_note() {
        let mut menu = blank_menu();
        for note in ["", "SAVED"] {
            menu.note = note.to_owned();
            for at in 0..ITEMS.len() + ACTIONS.len() {
                menu.at = at;
                let lines = menu.lines();
                let n = lines.len();
                assert!(lines[n - 2].starts_with("* = CHANGED") || lines[n - 2] == note, "{}", lines[n - 2]);
                assert_eq!(lines[n - 1], REPO);
                // What a preload costs is said while it is picked, and only then.
                let about = &lines[n - 5..n - 2];
                if at == ITEMS.len() + PRELOAD {
                    assert_eq!(about, ABOUT_PRELOAD);
                } else {
                    assert!(about.iter().all(String::is_empty), "{about:?}");
                }
            }
        }
        assert_eq!(ACTIONS[PRELOAD], "PRELOAD SHADERS (RESTARTS THE GAME)");
        assert!(CONFIRM_PRELOAD.len() <= COLUMNS);
    }

    #[test]
    fn values_cycle_both_ways() {
        let mut menu = Menu {
            values: ITEMS.iter().map(|i| i.values[0].0.to_owned()).collect(),
            started: Vec::new(),
            at: 0,
            note: String::new(),
        };
        menu.started = menu.values.clone();
        for i in 0..ITEMS.len() {
            let first = menu.values[i].clone();
            menu.change(i, 1);
            assert_ne!(menu.values[i], first, "{}", ITEMS[i].var);
            menu.change(i, -1);
            assert_eq!(menu.values[i], first, "{}", ITEMS[i].var);
            // A full turn either way comes back to the start.
            for _ in 0..ITEMS[i].values.len() {
                menu.change(i, 1);
            }
            assert_eq!(menu.values[i], first, "{}", ITEMS[i].var);
        }
    }
}
