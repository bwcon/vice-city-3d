//! Side-by-side and top-and-bottom 3D for Vice City as one file in the mods folder of Tequila or Vodka.
//!
//! `twice` draws each frame for two eyes, `screen` shows them, `ngx` keeps DLSS apart for each eye,
//! `interface` gives the map, the crosshair and the markers their depth, `window` has our window, the keys and the settings.

mod generated;
mod given;
pub mod hook;
pub mod interface;
mod light;
mod logo;
pub mod moment;
mod ngx;
mod overlays;
pub mod panel;
mod panes;
mod pad;
mod places;
mod scene;
pub mod screen;
pub mod squeezed;
mod twice;
pub mod window;

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use moment::Moment;

use windows::Win32::Foundation::{HINSTANCE, HMODULE, MAX_PATH};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::ProcessStatus::{K32EnumProcessModules, K32GetModuleInformation, MODULEINFO};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::System::Threading::GetCurrentProcess;

/// The widest the eyes stand apart, in metres.
const WIDEST: f32 = 1.0;

/// A depth and a convergence for one kind of moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preset {
    pub on: bool,
    /// As a part of the depth in play, so it holds for Full and Fast.
    pub depth: f32,
    pub convergence: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// How far apart things at the horizon lie on the screen, as a part of a picture's width.
    pub strength: f32,
    /// The same for the way that `fast` does not say: the two trade places as it changes.
    pub other_strength: f32,
    /// What is this far away, in metres, lies in the screen.
    pub convergence: f32,
    pub swap: bool,
    /// Whether the left eye's picture lies above the right one's, not beside it.
    pub stacked: bool,
    /// Whether the title draws pictures of half the width, from the next start on (`squeezed`).
    pub half: bool,
    /// Whether DLSS has a history for each eye.
    pub twin: bool,
    /// Whether the right eye has a memory of light and shadow of its own.
    pub light: bool,
    /// Whether the interface has a depth of its own.
    pub hud: bool,
    /// Whether the convergence comes closer when something large comes out too far, as in the view of the phone.
    pub near: bool,
    /// How far out is too far, as a part of a picture's width.
    pub popout: f32,
    /// For the look along the sights of a gun, not for aiming over the shoulder.
    pub sights: Preset,
    pub cutscene: Preset,
    /// Whether both eyes come from one picture and its depth, which costs about what 2D does.
    pub fast: bool,
    /// Whether Ray Reconstruction gets the shadow rays as they are, from the start on ([`RAW_SHADOWS`]).
    pub raw_shadows: bool,
    /// Whether our logo comes in 3D while the game loads.
    pub logo: bool,
}

impl Settings {
    /// Each way has its own depth.
    fn set_fast(&mut self, on: bool) {
        if self.fast != on {
            self.fast = on;
            std::mem::swap(&mut self.strength, &mut self.other_strength);
        }
    }

    fn preset(&mut self, moment: Moment) -> Option<&mut Preset> {
        match moment {
            Moment::Play => None,
            Moment::Sights => Some(&mut self.sights),
            Moment::Cutscene => Some(&mut self.cutscene),
        }
        .filter(|p| p.on)
    }

    /// The depth and the convergence that are set for a moment.
    pub fn at(mut self, moment: Moment) -> (f32, f32) {
        let own = self.preset(moment).copied();
        own.map_or((self.strength, self.convergence), |p| ((self.strength * p.depth).min(0.1), p.convergence))
    }

    /// Changes what is set for a moment, by factors.
    pub fn tune(&mut self, moment: Moment, depth: f32, convergence: f32) {
        if let Some(own) = self.preset(moment) {
            own.depth *= depth;
            own.convergence *= convergence;
        } else {
            self.strength *= depth;
            self.convergence *= convergence;
        }
    }
}

/// Fast 3D begins with this much of the depth. The strip beside near things that nobody drew is as wide as
/// the depth is strong.
const LESS: f32 = 0.6;

const FIRST: Settings = Settings { on: true, strength: 0.03, other_strength: 0.03 * LESS, convergence: 4.0, swap: false, stacked: false, half: false, twin: true, light: true, hud: true, near: true, popout: 0.12, sights: Preset { on: true, depth: 1.0, convergence: 1.5 }, cutscene: Preset { on: true, depth: 1.0, convergence: 2.0 }, fast: false, raw_shadows: true, logo: true };
static SETTINGS: RwLock<Settings> = RwLock::new(FIRST);

pub fn settings() -> Settings {
    *SETTINGS.read().unwrap_or_else(|e| e.into_inner())
}

pub fn change(edit: impl FnOnce(&mut Settings)) {
    let mut guard = SETTINGS.write().unwrap_or_else(|e| e.into_inner());
    let settings = &mut *guard;
    let before = *settings;
    edit(settings);
    settings.strength = settings.strength.clamp(0.0025, 0.1);
    settings.convergence = settings.convergence.clamp(0.25, 25.0);
    settings.popout = settings.popout.clamp(0.02, 0.5);
    for own in [&mut settings.sights, &mut settings.cutscene] {
        own.depth = own.depth.clamp(0.1, 3.0);
        own.convergence = own.convergence.clamp(0.25, 25.0);
    }
    let after = *settings;
    drop(guard);
    if after != before {
        log(&format!("settings: {}", changed(&before, &after)));
    }
}

/// What differs between two sets of settings, for the log: it says what a player did before a picture changed.
fn changed(before: &Settings, after: &Settings) -> String {
    let [before, after] = [before, after].map(|s| format!("{s:#?}"));
    // One line for each value, in the same order in both.
    let new = before.lines().zip(after.lines()).filter(|(old, new)| old != new);
    new.map(|(old, new)| format!("{} (was {})", new.trim().trim_end_matches(','), old.trim().trim_end_matches(',').rsplit(' ').next().unwrap_or_default())).collect::<Vec<_>>().join(", ")
}

pub fn set_fast(on: bool) {
    change(|s| s.set_fast(on));
}

/// Once something came out too far it goes back to this much, as a part of the picture's width.
const CALM: f32 = 0.05;
/// The convergence comes no closer than this for near things: the picture would be flat.
const LEAST: f32 = 0.5;

/// The part of the convergence `most` at which what is `near` away is comfortable to look at. All of it,
/// unless that comes out of the screen by more than `limit`, as a part of the picture's width: two pictures
/// so far apart do not become one. The farther over the limit, the more it goes back: the phone fills the
/// view and is to be read, a wall beside the camera is not.
fn comfortable(most: f32, strength: f32, near: Option<f32>, limit: f32) -> f32 {
    let Some(near) = near else { return 1.0 };
    let out = strength * (most / near - 1.0);
    if out <= limit {
        return 1.0;
    }
    let wanted = (2.0 * limit - out).max(CALM.min(limit));
    (near * (1.0 + wanted / strength)).clamp(LEAST.min(most), most) / most
}

/// Goes from `from` to `to`, most of it in `time` milliseconds, of which `ms` went by.
fn ease(from: f32, to: f32, ms: f32, time: f32) -> f32 {
    let now = from * ((to / from).ln() * (1.0 - (-ms / time).exp())).exp();
    if (now / to - 1.0).abs() < 0.01 { to } else { now }
}

/// What the pairs are drawn with.
#[derive(Clone, Copy)]
struct Look {
    strength: f32,
    convergence: f32,
    /// The part of the convergence that near things leave.
    part: f32,
    /// How long that part is to change, in milliseconds: below nought if it is to go back up.
    waits: f32,
}

impl Look {
    /// `part` is where the near things want the part to be. It begins to go there only after a while, so
    /// what flits by in a turn moves nothing, and then goes quickly.
    fn step(&mut self, (strength, convergence): (f32, f32), part: f32, ms: f32) {
        self.strength = ease(self.strength, strength, ms, 120.0);
        self.convergence = ease(self.convergence, convergence, ms, 120.0);
        let way = (part / self.part).ln();
        // A small change is left, so the picture does not breathe with what moves a little.
        if way == 0.0 || way.abs() < 0.05 && part < 1.0 {
            self.waits = 0.0;
            return;
        }
        let side = -way.signum();
        self.waits = if self.waits * side < 0.0 { 0.0 } else { self.waits } + side * ms;
        let (wait, time) = if side > 0.0 { (100.0, 100.0) } else { (300.0, 300.0) };
        if self.waits.abs() > wait {
            self.part = ease(self.part, part, ms, time);
        }
    }
}

static LOOK: RwLock<Option<Look>> = RwLock::new(None);

fn look() -> Look {
    LOOK.read().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(|| {
        let (strength, convergence) = settings().at(moment::now());
        Look { strength, convergence, part: 1.0, waits: 0.0 }
    })
}

/// The depth that is drawn with.
pub fn strength() -> f32 {
    look().strength
}

/// The convergence that is drawn with: the one that is set, or closer.
pub fn convergence() -> f32 {
    let now = look();
    now.convergence * now.part
}

/// A pair was drawn, its near things are `near` away, and `moment` goes on.
fn converge(near: Option<f32>, moment: Moment) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(Instant::now());
    let ms = last.map_or(0.0, |t| t.elapsed().as_secs_f32() * 1000.0).min(100.0); // (after a pause: one step)
    let (set, mut now) = (settings(), look());
    let before = now.part;
    let part = if set.near { comfortable(now.convergence, now.strength, near, set.popout) } else { 1.0 };
    now.step(set.at(moment), part, ms);
    *LOOK.write().unwrap_or_else(|e| e.into_inner()) = Some(now);
    if (before == 1.0) != (now.part == 1.0) {
        let what = if now.part == 1.0 { "is back at" } else { "comes closer than" };
        log(&format!("convergence: {what} {:.2} m, near things are {:.2} m away", now.convergence, near.unwrap_or(0.0)));
    }
}

/// The strength times the convergence that the eyes really have, as `f32` bits.
static DRAWN: AtomicU32 = AtomicU32::new(0);

/// How far apart the eyes stand. `half_width`: of the picture, one metre away.
pub fn eye_distance(half_width: f32) -> f32 {
    let distance = (strength() * convergence() * 2.0 * half_width).min(WIDEST);
    DRAWN.store((distance / (2.0 * half_width)).to_bits(), Ordering::Relaxed);
    distance
}

/// The strength times the convergence of the pair that is drawn: less than what is set if the eyes
/// would stand wider apart than [`WIDEST`].
pub fn drawn() -> f32 {
    f32::from_bits(DRAWN.load(Ordering::Relaxed))
}

fn read(text: &str) -> Settings {
    let mut settings = FIRST;
    let depth = |v: f32| (v / 100.0).clamp(0.0025, 0.1);
    let mut in_fast = None;
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        let value = value.trim();
        let (yes, number) = (value == "1", value.parse::<f32>().ok().filter(|v| v.is_finite()));
        match (key.trim(), number) {
            ("on", _) => settings.on = yes,
            ("swap", _) => settings.swap = yes,
            ("top_bottom", _) => settings.stacked = yes,
            ("half_width", _) => settings.half = yes,
            ("twin", _) => settings.twin = yes,
            ("light", _) => settings.light = yes,
            ("hud", _) => settings.hud = yes,
            ("near", _) => settings.near = yes,
            ("popout", Some(v)) => settings.popout = (v / 100.0).clamp(0.02, 0.5),
            ("sights", _) => settings.sights.on = yes,
            ("sights_depth", Some(v)) => settings.sights.depth = (v / 100.0).clamp(0.1, 3.0),
            ("sights_convergence", Some(v)) => settings.sights.convergence = v.clamp(0.25, 25.0),
            ("cutscene", _) => settings.cutscene.on = yes,
            ("cutscene_depth", Some(v)) => settings.cutscene.depth = (v / 100.0).clamp(0.1, 3.0),
            ("cutscene_convergence", Some(v)) => settings.cutscene.convergence = v.clamp(0.25, 25.0),
            ("fast", _) => settings.fast = yes,
            ("raw_shadows", _) => settings.raw_shadows = yes,
            ("logo", _) => settings.logo = yes,
            ("strength", Some(v)) => settings.strength = depth(v),
            ("fast_strength", Some(v)) => in_fast = Some(depth(v)),
            ("convergence", Some(v)) => settings.convergence = v.clamp(0.25, 25.0),
            _ => {}
        }
    }
    settings.other_strength = in_fast.unwrap_or(depth(settings.strength * LESS * 100.0));
    if settings.fast {
        std::mem::swap(&mut settings.strength, &mut settings.other_strength);
    }
    settings
}

fn written(s: &Settings) -> String {
    let (full, fast) = if s.fast { (s.other_strength, s.strength) } else { (s.strength, s.other_strength) };
    format!(
        "; 3D add-on. Keys in the game: Ctrl+F3 / F4 depth, Ctrl+F5 / F6 convergence, Ctrl+F7 swaps the eyes,\n\
         ; Ctrl+F9 opens a menu with all of this.\n\
         ; Ctrl+F8 turns 3D off and on, Ctrl+F11 saves a picture into the folder shots.\n\
         on={}\n; depth in percent of a picture's width, 0.25 to 10\nstrength={:.2}\n\
         ; the same for the fast way: less depth, narrower soft edges\nfast_strength={:.2}\n\
         ; what is this many metres away lies in the screen, 0.25 to 25\nconvergence={:.2}\n\
         swap={}\n; 1: the left eye's picture lies above the right one's, 0: they lie side by side\ntop_bottom={}\n\
         ; 1: the game draws each eye at half the width, which is faster. Only in Tequila native. For the next start.\nhalf_width={}\n; 1: DLSS has a memory for each eye, which takes some card memory. For the next start.\ntwin={}\n\
         ; 1: light and shadow have a memory for each eye. Ctrl+F2 turns it off and on, to compare.\nlight={}\n\
         ; 1: the map lies in the screen, markers and crosshair on what they mark. Ctrl+Shift+F8 turns it off and on.\nhud={}\n\
         ; 1: the convergence comes closer, but only while something large comes too far out of the screen, as the phone.\n\
         ; Ctrl+Shift+F7 turns it off and on.\nnear={}\n\
         ; how far out is too far, in percent of a picture's width, 2 to 50\npopout={:.1}\n\
         ; 1: iron sights have their own depth (in percent of the one in play) and convergence (in metres).\n\
         ; The keys for depth and convergence change them while you look along the sights.\nsights={}\nsights_depth={:.1}\nsights_convergence={:.2}\n\
         ; the same for cutscenes\ncutscene={}\ncutscene_depth={:.1}\ncutscene_convergence={:.2}\n\
         ; 1: both eyes from one picture and its depth: fast, but with soft edges beside near things. Ctrl+Shift+F9 turns it on and off.\nfast={}\n\
         ; 1: Tequila native gives the shadows to Ray Reconstruction without its own filter: calmer in 3D. For the next start.\nraw_shadows={}\n\
         ; 1: the 3D logo with its sound plays once while the game loads. Escape, Space, Enter or a click skips it.\nlogo={}\n",
        u8::from(s.on),
        full * 100.0,
        fast * 100.0,
        s.convergence,
        u8::from(s.swap),
        u8::from(s.stacked),
        u8::from(s.half),
        u8::from(s.twin),
        u8::from(s.light),
        u8::from(s.hud),
        u8::from(s.near),
        s.popout * 100.0,
        u8::from(s.sights.on),
        s.sights.depth * 100.0,
        s.sights.convergence,
        u8::from(s.cutscene.on),
        s.cutscene.depth * 100.0,
        s.cutscene.convergence,
        u8::from(s.fast),
        u8::from(s.raw_shadows),
        u8::from(s.logo)
    )
}

fn save() {
    if let Err(e) = std::fs::write(folder().join("s3d.ini"), written(&settings())) {
        log(&format!("s3d.ini was not saved: {e}"));
    }
}

static MODULE: AtomicIsize = AtomicIsize::new(0);

/// The folder of this file.
pub fn folder() -> PathBuf {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER
        .get_or_init(|| {
            let mut name = [0u16; MAX_PATH as usize * 4];
            // SAFETY: our own module (or, in a test, the program's), and room for its name.
            let len = unsafe { GetModuleFileNameW(Some(HMODULE(MODULE.load(Ordering::Acquire) as _)), &mut name) } as usize;
            PathBuf::from(String::from_utf16_lossy(&name[..len])).parent().map(PathBuf::from).unwrap_or_default()
        })
        .clone()
}

/// A line in `s3d.log` beside this file, which starts anew with each run.
pub fn log(text: &str) {
    static LOG: OnceLock<Option<Mutex<(std::fs::File, std::time::Instant)>>> = OnceLock::new();
    let log = LOG.get_or_init(|| std::fs::File::create(folder().join("s3d.log")).ok().map(|f| Mutex::new((f, std::time::Instant::now()))));
    if let Some(log) = log {
        let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
        let at = log.1.elapsed().as_secs_f32();
        let _ = writeln!(log.0, "{at:9.2} {text}");
    }
}

/// Address and size of each module of the process.
fn modules() -> Vec<(usize, u32)> {
    let mut found = vec![HMODULE::default(); 1024];
    let mut bytes = 0;
    // SAFETY: plain queries about this process, with room for the answers.
    unsafe {
        let process = GetCurrentProcess();
        if !K32EnumProcessModules(process, found.as_mut_ptr(), (found.len() * size_of::<HMODULE>()) as u32, &mut bytes).as_bool() {
            return Vec::new();
        }
        found.truncate(bytes as usize / size_of::<HMODULE>());
        found
            .into_iter()
            .filter_map(|module| {
                let mut info = MODULEINFO::default();
                K32GetModuleInformation(process, module, &mut info, size_of::<MODULEINFO>() as u32)
                    .as_bool()
                    .then_some((info.lpBaseOfDll as usize, info.SizeOfImage))
            })
            .collect()
    }
}

fn load() {
    if let Ok(text) = std::fs::read_to_string(folder().join("s3d.ini")) {
        *SETTINGS.write().unwrap_or_else(|e| e.into_inner()) = read(&text);
    }
}

/// What the runners read from the environment, once, after they loaded the mods.
///
/// The title's own filter mixes the shadows of both eyes; with raw shadows, in Tequila's native renderer, there
/// is none.
const RAW_SHADOWS: &str = "LARP_RAW_SHADOWS";
/// Without it Larp More Better squeezes the picture on a screen of another shape, such as glasses in their 3D
/// mode, between black bars, for Windows to stretch to the window. We take the picture before that and give it
/// its shape ourselves.
/// ponytail: with 3D turned off the 2D picture is then as wide as such a screen.
const STRETCH: &str = "LARP_STRETCH";
/// On a card of 12 GB or less some runners let pictures share memory that the title needs at different times of a
/// frame. What is drawn once for both eyes, such as the sky for reflections, is then written over before the right
/// eye reads it: that eye saw a green sky in car paint. With memory for each the card needs about 1.2 GB more.
/// (Found by VI-vr-port, `crates/vi-vr-proxy/src/lib.rs`, GPL-3.0-or-later.)
const SHARE: &str = "LARP_ALIAS_SHARE";
/// The runners cut the lists for light into parts that run side by side, which the second run does not know, and
/// give some of the work to a second queue of the card.
const LIGHT_PARTS: &str = "LARP_LIGHTING_SPLIT";
const LAST_PARTS: &str = "LARP_P11_SPLIT";
const SECOND_QUEUE: &str = "LARP_ASYNC_COMPUTE";
/// What spoils the 3D picture: generated frames are made of both eyes' pictures, Frame Warp turns one eye and not
/// the other, and in HDR the markers get no depth. The runners' settings files stay as they are. (SUSPECT has
/// names of its own.)
const SPOILS: [(&str, &str); 7] = [
    ("LARP_FRAME_GENERATION", "off"),
    ("LARP_FRAME_WARP", "off"),
    ("LARP_HDR", "0"),
    ("SUSPECT_NATIVE_FRAME_GENERATION", "off"),
    ("SUSPECT_NATIVE_FRAME_WARP", "off"),
    ("SUSPECT_NATIVE_HDR", "0"),
    // (The driver then lets one picture through each 33 ms and counts ours too: half the speed. See `tests/covered.rs`.)
    ("SUSPECT_NATIVE_REFLEX", "off"),
];
const ASKED: [&str; 9] =
    [RAW_SHADOWS, STRETCH, SHARE, LIGHT_PARTS, LAST_PARTS, SECOND_QUEUE, SPOILS[0].0, SPOILS[1].0, SPOILS[2].0];

/// This run began with 3D on, so nothing of [`SPOILS`] is on.
pub static CLEAN: AtomicBool = AtomicBool::new(false);

/// What the player set stays.
fn ask(name: &str, value: &str) {
    if std::env::var_os(name).is_none() {
        // SAFETY: Windows guards its environment block.
        unsafe { std::env::set_var(name, value) };
    }
}

fn ask_the_runner() {
    if settings().raw_shadows {
        ask(RAW_SHADOWS, "1");
    }
    let larp = std::env::current_exe().is_ok_and(|p| p.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("larp")));
    if larp && settings().on {
        ask(STRETCH, "1");
    }
    for name in [SHARE, LIGHT_PARTS, LAST_PARTS, SECOND_QUEUE] {
        ask(name, "0");
    }
    // Who starts with 3D off keeps them. (Not `ask`: a launcher can have set them, and 3D does not work with them.)
    if settings().on {
        for (name, value) in SPOILS {
            // SAFETY: as in `ask`.
            unsafe { std::env::set_var(name, value) };
        }
        CLEAN.store(true, Ordering::Relaxed);
    }
}

const OTHER_BUILD: &str = "3D is off\tIt needs game build 1.0.2.1";
const OTHER_CODE: &str = "3D is off\tThis program is not supported yet";

/// 3D can not work in this run: says why on the picture once that is there, and then leaves the game alone.
fn give_up(why: &str, said: &str) {
    log(&format!("3D stays off: {why}"));
    while !screen::shows() {
        std::thread::sleep(Duration::from_millis(100));
    }
    const LONG: Duration = Duration::from_secs(15);
    panel::note_for(said, LONG);
    std::thread::sleep(LONG);
    window::GIVEN_UP.store(true, Ordering::Relaxed);
}

fn begin() {
    save(); // (a new file, or one from before a setting came)
    let asked = ASKED.map(|name| format!("{name}={}", std::env::var(name).unwrap_or_default())).join(", ");
    log(&format!("3D add-on {}: {:?}; {asked}", env!("CARGO_PKG_VERSION"), settings()));
    // First of all: the title makes its buffers early.
    let mut listens = false;
    let mut listen = move || {
        if !listens && let Some(done) = light::listen() {
            let late = twice::title().is_some_and(twice::runs);
            log(&format!("light: hears how the title makes its buffers{}: {done:?}", if late { ", but late" } else { "" }));
            listens = true;
        }
    };
    listen();
    match screen::install() {
        Ok(()) => log("waits for the game's window"),
        Err(e) => return log(&format!("no hold of the game's window, 3D stays off: {e}")),
    }
    if let Err(e) = panel::install() {
        log(&format!("menu: the game hears the arrow keys too: {e}"));
    }
    std::thread::spawn(window::run);
    // (Neural rendering is loaded when the player first has it on, so this goes on until then.)
    let (mut title, mut dlss, mut neural, mut frames) = (false, false, false, false);
    while !(title && dlss && neural && frames) {
        if !title {
            listen();
        }
        if !dlss && let Some(done) = ngx::install() {
            log(&format!("DLSS: {done:?}"));
            dlss = true;
        }
        if !neural && let Some(done) = ngx::install_neural() {
            log(&format!("neural rendering: {done:?}"));
            neural = true;
        }
        if !frames && let Some(done) = generated::install() {
            log(&format!("frame generation: {done:?}"));
            frames = true;
        }
        if !title && let Some(done) = twice::install() {
            log(&format!("both eyes from one tick: {done:?}"));
            if let Err(why) = done {
                return give_up(&why, OTHER_CODE);
            }
            title = true;
            // SAFETY: the title runs there.
            if let Some(Err(why)) = twice::title().map(|base| unsafe { pad::install(base) }) {
                log(&format!("menu: not with the gamepad: {why}"));
            }
        }
        // (By then the title is long there.)
        if !title && screen::presents() > 300 && twice::title().is_none() {
            return give_up("no game of build 1.0.2.1 in this process", OTHER_BUILD);
        }
        std::thread::sleep(Duration::from_millis(if title { 100 } else { 5 }));
    }
}

/// # Safety
/// Called by Windows as it loads this file.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HINSTANCE, reason: u32, _: *mut c_void) -> bool {
    if reason == DLL_PROCESS_ATTACH {
        MODULE.store(module.0 as isize, Ordering::Release);
        // The runner goes on as soon as this returns, so these three can not wait.
        load();
        ask_the_runner();
        squeezed::begin();
        // The rest begins once Windows is done with loading this file.
        std::thread::spawn(begin);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyes_as_wide_apart_as_they_can_be_say_what_is_drawn() {
        let set = settings().strength * convergence();
        assert_eq!((eye_distance(0.5), drawn()), (set, set));
        assert_eq!((eye_distance(100.0), drawn()), (WIDEST, WIDEST / 200.0));
    }

    #[test]
    fn the_log_says_which_settings_changed() {
        let mut now = FIRST;
        now.light = false;
        now.cutscene.convergence = 3.0;
        assert_eq!(changed(&FIRST, &now), "light: false (was true), convergence: 3.0 (was 2.0)");
    }

    #[test]
    fn the_convergence_comes_closer_only_for_what_comes_out_too_far() {
        let set = (0.0407, 4.0);
        let after = |mut look: Look, near, pairs| {
            for _ in 0..pairs {
                look.step(set, comfortable(look.convergence, look.strength, near, 0.12), 25.0);
            }
            look
        };
        let play = Look { strength: set.0, convergence: set.1, part: 1.0, waits: 0.0 };
        // Nothing measured, the player 3 m away, and a shoulder in a turn leave it alone.
        for near in [None, Some(3.0), Some(1.1)] {
            assert_eq!(after(play, near, 100).part, 1.0, "{near:?}");
        }
        // What flits by does too. The phone does not, and then lies a little in front of the screen.
        assert_eq!(after(play, Some(0.5), 4).part, 1.0);
        let phone = after(play, Some(0.5), 30);
        let out = 0.0407 * (phone.part * 4.0 / 0.5 - 1.0);
        assert!((out - CALM).abs() < 0.01, "{out}");
        assert_eq!(after(phone, Some(0.51), 9).part, phone.part);
        assert_eq!(after(phone, None, 10).part, phone.part);
        assert_eq!(after(phone, None, 100).part, 1.0);
        // The nearer, the closer, without a jump at the limit.
        let parts: Vec<f32> = (30..140).map(|cm| comfortable(4.0, 0.0407, Some(cm as f32 / 100.0), 0.12)).collect();
        assert!(parts.windows(2).all(|p| p[0] <= p[1] && p[1] - p[0] < 0.05), "{parts:?}");
        // With little depth nothing comes out far, and a setting that is closer stays.
        assert_eq!(comfortable(4.0, 0.0125, Some(0.5), 0.12), 1.0);
        assert_eq!(comfortable(0.3, 0.1, Some(0.1), 0.12), 1.0);
    }

    #[test]
    fn a_moment_has_its_own_depth_and_convergence() {
        let mut s = FIRST;
        assert_eq!(s.at(Moment::Play), (0.03, 4.0));
        s.tune(Moment::Sights, 0.5, 2.0);
        assert_eq!((s.at(Moment::Sights), s.at(Moment::Play)), ((0.015, FIRST.sights.convergence * 2.0), (0.03, 4.0)));
        // Without one of its own, the keys change what play has.
        s.cutscene.on = false;
        s.tune(Moment::Cutscene, 1.0, 0.5);
        assert_eq!((s.at(Moment::Cutscene), s.at(Moment::Play)), ((0.03, 2.0), (0.03, 2.0)));
        // The way there is short.
        let mut look = Look { strength: 0.03, convergence: 4.0, part: 1.0, waits: 0.0 };
        (0..30).for_each(|_| look.step((0.015, 2.0), 1.0, 25.0));
        assert_eq!((look.strength, look.convergence), (0.015, 2.0));
    }

    #[test]
    fn settings_come_back_as_they_were_written() {
        let some = Settings { on: false, strength: 0.0425, other_strength: 0.02, convergence: 7.5, swap: true, stacked: true, half: true, twin: false, light: false, hud: false, near: false, popout: 0.2, sights: Preset { on: false, depth: 0.5, convergence: 1.5 }, cutscene: Preset { on: false, depth: 1.25, convergence: 3.25 }, fast: true, raw_shadows: false, logo: false };
        assert_eq!(read(&written(&some)), some);
        assert_eq!(read(""), FIRST);
        let mut there_and_back = some;
        there_and_back.set_fast(false);
        assert_eq!((there_and_back.strength, there_and_back.other_strength), (0.02, 0.0425));
        there_and_back.set_fast(true);
        assert_eq!(there_and_back, some);
        // A file from before a setting came has the first value for it.
        assert!(read("strength=3").near && read("strength=3").raw_shadows && read("strength=3").logo);
        let old = read("strength=2\nfast=1");
        assert!((old.strength - 0.012).abs() < 1e-6 && (old.other_strength - 0.02).abs() < 1e-6);
        assert_eq!(read("strength=nan\nconvergence=900\nnonsense").convergence, 25.0);
    }
}
