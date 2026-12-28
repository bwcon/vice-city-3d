//! The menu and the short notes over the picture, with the look of the 3D menu in Vodka (`look`). They are
//! drawn into memory and laid over both halves by `screen`. They lie in the screen, so both eyes see them at
//! the same place.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use look::notice::Value;
use look::settings::{Control, Info, Row, Setting};
use look::{KeyHint, Limiter, Notice, SettingsView, Theme};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_UP};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::WindowsAndMessaging::{CallNextHookEx, MSG, PM_REMOVE, WM_KEYDOWN, WM_KEYUP, WM_NULL, WM_SYSKEYDOWN, WM_SYSKEYUP};
use windows::core::{s, w};

use crate::moment::{self, Moment};
use crate::{FIRST, Settings, change, convergence, hook, log, save, screen, settings, squeezed};

/// Pixels of a picture of 1920 x 1080 to a unit of `look`.
const SCALE: f32 = 1.3;
/// The picture behind can be seen a little, in percent.
const COVER: u32 = 90;
/// The most dots a picture has.
pub const MOST: usize = (look::settings::SIZE.width * SCALE + 1.0) as usize * (look::settings::SIZE.height * SCALE + 1.0) as usize;

/// Whether the menu is there, and which of its lines is chosen.
static OPEN: AtomicBool = AtomicBool::new(false);
static ROW: AtomicUsize = AtomicUsize::new(0);
/// A note, and until when it is there.
static NOTE: Mutex<Option<(Vec<Value>, Instant)>> = Mutex::new(None);
/// What `PICTURE` shows.
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);

#[derive(PartialEq)]
enum Shown {
    Menu(SettingsView),
    Note(Notice),
}

pub struct Picture {
    /// Blue, green, red and cover, line by line. The colours are times the cover.
    pub dots: Vec<u32>,
    pub width: u32,
    /// Nought: there is nothing to see.
    pub height: u32,
    /// Goes up with each change.
    pub turn: u32,
}
pub static PICTURE: Mutex<Picture> = Mutex::new(Picture { dots: Vec::new(), width: 0, height: 0, turn: 0 });

struct Line {
    name: &'static str,
    about: &'static str,
    keys: &'static str,
    control: fn(&Settings) -> Control,
    /// By a step of -1 or 1.
    turn: fn(&mut Settings, f32),
}

/// Where a value stands between two others, if each step is a part of it.
fn stands(value: f32, least: f32, most: f32) -> f32 {
    ((value / least).ln() / (most / least).ln()).clamp(0.0, 1.0)
}

fn choice(names: [&str; 2], second: bool) -> Control {
    Control::Stepper { value: names[usize::from(second)].into(), index: second.into(), count: 2 }
}

fn depth(s: &Settings) -> (String, f32) {
    let depth = s.at(moment::now()).0;
    (format!("{:.2} %", depth * 100.0), stands(depth, 0.0025, 0.1))
}

fn distance(s: &Settings) -> (String, f32) {
    let convergence = s.at(moment::now()).1;
    (format!("{convergence:.2} m"), stands(convergence, 0.25, 25.0))
}

fn slider((value, fraction): (String, f32)) -> Control {
    Control::Slider { value, fraction }
}

const DEPTH: usize = 1;
const CONVERGENCE: usize = 2;
const HALF: &str = "Picture width";
/// The lines before this one are about the picture, the rest is about comfort.
const COMFORT: usize = 8;
const LINES: [Line; 12] = [
    Line { name: "3D", about: "Full draws a picture for each eye. Fast makes both eyes from one picture and costs about what 2D does. Each has its own depth.", keys: "Ctrl+Shift+F9", control: |s| choice(["Full", "Fast"], s.fast), turn: |s, _| s.set_fast(!s.fast) },
    Line { name: "Depth", about: "How far the background goes into the screen, as a part of the screen's width.", keys: "Ctrl+F3 / F4", control: |s| slider(depth(s)), turn: |s, by| s.tune(moment::now(), 1.04f32.powf(by), 1.0) },
    Line { name: "Convergence", about: "Things at this distance lie in the screen. Nearer things come out of it, so a higher value gives more pop-out.", keys: "Ctrl+F5 / F6", control: |s| slider(distance(s)), turn: |s, by| s.tune(moment::now(), 1.0, 1.04f32.powf(by)) },
    Line { name: "Swap eyes", about: "Changes the left and the right picture. Use it if near things look far away.", keys: "Ctrl+F7", control: |s| Control::Switch(s.swap), turn: |s, _| s.swap = !s.swap },
    Line { name: "Layout", about: "How the two pictures lie on the screen. Use the same as your glasses or TV. Side by side fits most of them.", keys: "", control: |s| choice(["Side by side", "Top and bottom"], s.stacked), turn: |s, _| s.stacked = !s.stacked },
    Line { name: HALF, about: "Half draws each eye at half the width and stretches it: faster, but a little softer. Restart the game after a change. Only for Tequila native.", keys: "", control: |s| choice(["Full", "Half (faster)"], s.half), turn: |s, _| s.half = !s.half },
    Line { name: "Markers and crosshair in depth", about: "Puts each marker and the crosshair at the distance of the thing that it points at.", keys: "Ctrl+Shift+F8", control: |s| Control::Switch(s.hud), turn: |s, _| s.hud = !s.hud },
    Line { name: "Light and shadow", about: "Each eye keeps its own memory of light, which looks right. Shared is faster, but the light flickers.", keys: "Ctrl+F2", control: |s| choice(["Shared", "Each eye"], s.light), turn: |s, _| s.light = !s.light },
    Line { name: "Automatic convergence", about: "Brings the convergence closer only while something large comes out too far, for example the phone.", keys: "Ctrl+Shift+F7", control: |s| Control::Switch(s.near), turn: |s, _| s.near = !s.near },
    Line { name: "Pop-out limit", about: "The automatic convergence starts above this pop-out. Lower it if near things look double. Raise it if it starts too often.", keys: "", control: |s| slider((format!("{:.0} %", s.popout * 100.0), (s.popout - 0.02) / 0.48)), turn: |s, by| s.popout += 0.01 * by },
    Line { name: "Own depth with iron sights", about: "Iron sights get their own depth and convergence. Change these with the keys while you look along the sights. Normal aiming stays the same.", keys: "", control: |s| Control::Switch(s.sights.on), turn: |s, _| s.sights.on = !s.sights.on },
    Line { name: "Own depth in cutscenes", about: "Cutscenes get their own depth and convergence. Change these with the keys while a cutscene runs.", keys: "", control: |s| Control::Switch(s.cutscene.on), turn: |s, _| s.cutscene.on = !s.cutscene.on },
];

/// What the depth and the convergence belong to.
fn whose(s: &Settings) -> &'static str {
    match moment::now() {
        Moment::Sights if s.sights.on => "Iron sights",
        Moment::Cutscene if s.cutscene.on => "Cutscene",
        _ => "Play",
    }
}

/// The convergence that is drawn with, if near things brought it closer than the one that is set.
fn closer(s: &Settings) -> Option<String> {
    let now = convergence();
    (now < s.at(moment::now()).1 * 0.97).then(|| format!("{now:.2} m"))
}

/// The name beside the 3D mark: of the runner that the game runs in.
fn runner() -> String {
    static NAME: LazyLock<String> = LazyLock::new(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        let name = exe.file_stem().unwrap_or_default().to_string_lossy().to_uppercase();
        if ["TEQUILA", "VODKA"].contains(&name.as_str()) { name } else { "VICE CITY".into() }
    });
    NAME.clone()
}

/// Pictures a second, each for both eyes, over the last second.
fn rate() -> Option<f32> {
    static RATE: Mutex<Option<(Instant, u64, Option<f32>)>> = Mutex::new(None);
    let mut rate = RATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = screen::PICTURES.load(Ordering::Relaxed);
    let (since, before, fps) = *rate.get_or_insert((Instant::now(), now, None));
    let time = since.elapsed().as_secs_f32();
    if time < 1.0 {
        return fps;
    }
    // While the menu is closed nobody asks, so an old start says nothing.
    let fps = (time < 2.0).then(|| ((now - before) as f32 / time).round());
    *rate = Some((Instant::now(), now, fps));
    fps
}

fn menu(s: &Settings, chosen: usize, fps: Option<f32>) -> SettingsView {
    let heading = |title: &str| Row::Heading { title: title.into(), note: None, major: false };
    let mut rows: Vec<Row> = LINES
        .iter()
        .map(|line| {
            let control = (line.control)(s);
            let changed = control != (line.control)(&FIRST);
            Row::Setting(Setting { label: line.name.into(), control, changed, tag: None })
        })
        .collect();
    rows.insert(COMFORT, heading("Comfort"));
    rows.insert(0, heading("Picture"));
    let line = &LINES[chosen];
    let mut facts: Vec<(String, String)> = Vec::new();
    let mut fact = |name: &str, value: &str| facts.push((name.into(), value.into()));
    if [DEPTH, CONVERGENCE].contains(&chosen) {
        fact("Set for", whose(s));
    }
    if chosen == CONVERGENCE && let Some(now) = closer(s) {
        fact("Now, automatic", &now);
    }
    if line.name == HALF {
        fact("In this run", if squeezed::wider() > 1 { "Half" } else { "Full" });
    }
    if !line.keys.is_empty() {
        fact("Keys", line.keys);
    }
    fact("Default", &match (line.control)(&FIRST) {
        Control::Switch(on) => if on { "On" } else { "Off" }.into(),
        Control::Slider { value, .. } | Control::Stepper { value, .. } => value,
        _ => String::new(),
    });
    let hint = |keys: &[&str], action: &str| KeyHint { keys: keys.iter().map(|k| k.to_string()).collect(), action: action.into() };
    let (headline, tip) = if s.fast { ("Fast 3D", "One picture for both eyes") } else { ("Full 3D", "Two pictures, one for each eye") };
    let mut view = SettingsView {
        brand: runner(),
        version: concat!("VICE CITY 3D ", env!("CARGO_PKG_VERSION")).into(),
        tabs: Vec::new(),
        tab: 0,
        limiter: Some(Limiter { headline: headline.into(), figure: None, tip: Some(tip.into()), urgent: false }),
        fps,
        vram: None,
        rows,
        selected: chosen + if chosen < COMFORT { 1 } else { 2 },
        scroll: 0.0,
        info: Info { title: line.name.into(), notice: None, about: line.about.into(), facts, reset: false },
        status: None,
        hints: vec![hint(&["Up", "Down"], "Choose"), hint(&["Left", "Right"], "Change"), hint(&["Ctrl+F9", "B"], "Close")],
        hover: None,
    };
    // The lines are a little higher than their place.
    view.scroll = view.scroll_to(view.selected);
    view
}

pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

pub fn open(on: bool) {
    if OPEN.swap(on, Ordering::Relaxed) != on {
        log(if on { "menu: open" } else { "menu: closed" });
    }
    draw();
}

fn say(values: Vec<Value>, time: Duration) {
    *NOTE.lock().unwrap_or_else(|e| e.into_inner()) = Some((values, Instant::now() + time));
    draw();
}

/// How long a note stays.
const SHORT: Duration = Duration::from_secs(2);

/// Says something for a moment: a name, and after a tab its value.
pub fn note(text: &str) {
    note_for(text, SHORT);
}

pub fn note_for(text: &str, time: Duration) {
    let (name, value) = text.split_once('\t').unwrap_or((text, ""));
    say(vec![Value { name: name.into(), value: value.into(), fraction: None, keys: String::new() }], time);
}

/// Says the depth and the convergence.
pub fn note_depth() {
    let s = settings();
    let value = |line: usize, (value, stands)| Value { name: LINES[line].name.into(), value, fraction: Some(stands), keys: LINES[line].keys.into() };
    let mut values = vec![value(DEPTH, depth(&s)), value(CONVERGENCE, distance(&s))];
    values.extend(closer(&s).map(|now| Value { name: "Now, automatic".into(), value: now, fraction: None, keys: String::new() }));
    say(values, SHORT);
}

const ARROWS: [u16; 4] = [VK_UP.0, VK_DOWN.0, VK_LEFT.0, VK_RIGHT.0];
/// For tests that open the menu.
#[cfg(test)]
pub static ALONE: Mutex<()> = Mutex::new(());
/// Arrow keys that went down while the menu was there, for [`take_keys`].
static PRESSED: Mutex<Vec<u16>> = Mutex::new(Vec::new());
static KEY_STATE: AtomicUsize = AtomicUsize::new(0);

/// The runner reads the keyboard in two ways: it asks Windows what is down, and it hears the messages of its
/// window. This is for the first way, [`messages`] is for the second.
pub fn install() -> Result<(), String> {
    // SAFETY: a function of Windows' in a library that stays.
    unsafe {
        let at = GetModuleHandleW(w!("user32.dll")).ok().and_then(|m| GetProcAddress(m, s!("GetAsyncKeyState"))).ok_or("no GetAsyncKeyState")?;
        let (patch, was) = hook::function(at as usize, key_state as *const () as usize)?;
        KEY_STATE.store(was, Ordering::Release);
        hook::apply(&[patch])
    }
}

/// While the menu is there no arrow key is down.
unsafe extern "system" fn key_state(key: i32) -> i16 {
    if is_open() && ARROWS.contains(&(key as u16)) {
        return 0;
    }
    // SAFETY: the function as it was.
    unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(i32) -> i16>(KEY_STATE.load(Ordering::Acquire))(key) }
}

/// Hears each message that the thread of the game's window takes. The menu gets the arrow keys, and the game
/// gets an empty message in their place.
pub unsafe extern "system" fn messages(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: what Windows calls a hook of this kind with.
    unsafe {
        if code == 0 && w.0 as u32 == PM_REMOVE.0 && is_open() {
            let message = &mut *(l.0 as *mut c_void as *mut MSG);
            let key = message.wParam.0 as u16;
            if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP) && ARROWS.contains(&key) {
                if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN) {
                    press(key);
                }
                message.message = WM_NULL;
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

/// An arrow key, or Escape to close, from the keyboard or the pad.
pub fn press(key: u16) {
    PRESSED.lock().unwrap_or_else(|e| e.into_inner()).push(key);
}

/// Does what the arrow keys ask for, on the thread of our window: the game's does not wait for it.
pub fn take_keys() {
    let pressed = std::mem::take(&mut *PRESSED.lock().unwrap_or_else(|e| e.into_inner()));
    pressed.into_iter().for_each(key);
}

fn key(code: u16) {
    if code == VK_ESCAPE.0 {
        return open(false);
    }
    let row = ROW.load(Ordering::Relaxed);
    let by = if code == VK_LEFT.0 { -1.0 } else { 1.0 };
    if code == VK_UP.0 || code == VK_DOWN.0 {
        let next = if code == VK_UP.0 { row + LINES.len() - 1 } else { row + 1 };
        ROW.store(next % LINES.len(), Ordering::Relaxed);
    } else {
        change(|s| (LINES[row].turn)(s, by));
        save();
    }
    draw();
}

/// Makes the picture anew if there is something else to be said now.
pub fn draw() {
    let mut note = NOTE.lock().unwrap_or_else(|e| e.into_inner());
    if note.as_ref().is_some_and(|n| n.1 < Instant::now()) {
        *note = None;
    }
    let s = settings();
    let wanted = if is_open() {
        Some(Shown::Menu(menu(&s, ROW.load(Ordering::Relaxed), rate())))
    } else {
        note.as_ref().map(|n| Shown::Note(Notice::Values { brand: runner(), note: whose(&s).into(), values: n.0.clone() }))
    };
    drop(note);
    let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
    if *shown == wanted {
        return;
    }
    // Before the picture's lock: the game's thread waits for that.
    let (dots, width, height) = wanted.as_ref().map_or((Vec::new(), 0, 0), drawn);
    *shown = wanted;
    let mut picture = PICTURE.lock().unwrap_or_else(|e| e.into_inner());
    *picture = Picture { dots, width, height, turn: picture.turn.wrapping_add(1) };
}

fn drawn(shown: &Shown) -> (Vec<u32>, u32, u32) {
    let picture = match shown {
        Shown::Menu(view) => view.draw_with_opacity(&Theme::ANAGLYPH, SCALE, COVER),
        Shown::Note(note) => note.draw_with_opacity(&Theme::ANAGLYPH, SCALE, 1280.0, COVER),
    };
    let dots = picture.pixels.iter().zip(&picture.alpha).map(|(&[r, g, b], &a)| u32::from_be_bytes([a, r, g, b])).collect();
    (dots, picture.width, picture.height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SPACE};
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_GETMESSAGE};

    #[test]
    fn the_arrow_keys_go_to_the_menu_alone() {
        let _menu = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        install().unwrap();
        // SAFETY: messages of this thread's to itself.
        unsafe {
            let thread = GetCurrentThreadId();
            let hears = SetWindowsHookExW(WH_GETMESSAGE, Some(messages), None, thread).unwrap();
            let arrives = |key: u16| {
                PostThreadMessageW(thread, WM_KEYDOWN, WPARAM(key.into()), LPARAM(0)).unwrap();
                let mut message = MSG::default();
                let _ = GetMessageW(&mut message, None, 0, 0);
                message.message == WM_KEYDOWN
            };
            assert!(arrives(VK_LEFT.0) && PRESSED.lock().unwrap().is_empty());
            OPEN.store(true, Ordering::Relaxed);
            let (arrow, other) = (arrives(VK_LEFT.0), arrives(VK_SPACE.0));
            let state = GetAsyncKeyState(VK_LEFT.0.into());
            OPEN.store(false, Ordering::Relaxed);
            assert!(!arrow && other && state == 0);
            assert_eq!(std::mem::take(&mut *PRESSED.lock().unwrap()), [VK_LEFT.0]);
            // The function as it was still works.
            GetAsyncKeyState(VK_LEFT.0.into());
            let _ = UnhookWindowsHookEx(hears);
        }
    }

    #[test]
    fn each_line_says_its_change_and_goes_back() {
        for line in LINES {
            let mut s = FIRST;
            (line.turn)(&mut s, 1.0);
            assert_ne!((line.control)(&s), (line.control)(&FIRST), "{}", line.name);
            (line.turn)(&mut s, -1.0);
            let text = |s| format!("{:.3?}", (line.control)(s));
            assert_eq!(text(&s), text(&FIRST), "{}", line.name);
        }
    }

    /// With `S3D_MENU=<folder>` it also saves them there, to look at.
    #[test]
    fn the_menu_and_the_notes_are_drawn() {
        let mut s = FIRST;
        (s.strength, s.convergence) = (0.0407, 4.04);
        let value = |name: &str, value: &str, fraction, keys: &str| Value { name: name.into(), value: value.into(), fraction, keys: keys.into() };
        let note = |values| Shown::Note(Notice::Values { brand: "TEQUILA".into(), note: "Iron sights".into(), values });
        let mut all: Vec<(String, Shown)> = (0..LINES.len())
            .map(|i| (format!("menu-{i}"), Shown::Menu(SettingsView { brand: "TEQUILA".into(), ..menu(&s, i, Some(41.0)) })))
            .collect();
        for (_, shown) in &all {
            let Shown::Menu(view) = shown else { unreachable!() };
            assert_eq!(view.scroll, view.scroll_to(view.selected), "the chosen line can be seen");
        }
        all.push(("note-depth".into(), note(vec![
            value("Depth", "4.07 %", Some(0.75), "Ctrl+F3 / F4"), value("Convergence", "4.04 m", Some(0.6), "Ctrl+F5 / F6"), value("Now, automatic", "1.10 m", None, ""),
        ])));
        for (name, said) in [("note-build", crate::OTHER_BUILD), ("note-code", crate::OTHER_CODE)] {
            let (what, why) = said.split_once('\t').unwrap();
            all.push((name.into(), note(vec![value(what, why, None, "")])));
        }
        all.push(("note-light".into(), note(vec![value("Light and shadow", "Shared (faster)", None, "")])));
        for (name, shown) in all {
            let (dots, width, height) = drawn(&shown);
            assert_eq!(dots.len(), (width * height) as usize);
            assert!(dots.len() <= MOST && height < 990 && width <= 1920);
            assert!(dots[0] == 0 && dots.iter().filter(|&&d| d >> 24 == 255).count() > 1000, "{name}");
            if let Ok(folder) = std::env::var("S3D_MENU") {
                let mut file = format!("P6 {width} {height} 255\n").into_bytes();
                file.extend(dots.iter().flat_map(|d| [(d >> 16) as u8, (d >> 8) as u8, *d as u8]));
                std::fs::write(format!("{folder}/{name}.ppm"), file).unwrap();
            }
        }
    }
}
