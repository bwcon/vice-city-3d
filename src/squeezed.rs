//! Half side by side as the title draws it: pictures of half the width with all of the view in them, so
//! that each eye costs half the pixels. Tequila's native version is told the size (960x1080) and that its
//! window is as large. Here the title keeps the camera of a 16:9 picture, and `screen` stretches what comes out.
//!
//! Tequila's native version has changes of its own for sizes of another shape: a camera that sees less,
//! and an interface laid out for the narrow picture. It makes all of them or none, and none if a place is
//! not as it expects. [`FOV_CALL`] is such a place, so the interface keeps its own picture of 16:9.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::core::w;

use crate::{hook, log, panes, settings, twice};

static ON: AtomicBool = AtomicBool::new(false);

/// How much wider the title's pictures are to be shown than they are.
pub fn wider() -> u64 {
    if ON.load(Ordering::Relaxed) { 2 } else { 1 }
}

/// Loads of the output's shape (`vmovss xmm, [..]`, eight bytes) and the byte after each. The title has the
/// shape twice: the nearest one of a list, which its cameras ask for, and width over height, which the
/// projection of the picture is made with.
const SHAPES: [(usize, [u8; 9]); 3] = [
    (0x73_C0D0, [0xC5, 0xFA, 0x10, 0x05, 0x98, 0x61, 0x4F, 0x06, 0xC3]),
    (0x87_5AA0, [0xC5, 0xFA, 0x10, 0x05, 0xB8, 0xDE, 0x0C, 0x0A, 0x31]),
    (0x28F_F590, [0xC5, 0xFA, 0x10, 0x0D, 0xC8, 0x43, 0x04, 0x08, 0xE9]),
];
/// 16:9, among the title's constants.
const WIDE: usize = 0x615_A1C0;
/// A call in the camera's angle that takes a shape to the nearest one of a list: 16:9 stays 16:9.
const FOV_CALL: usize = 0x416_323B;
const FOV_CALL_CODE: [u8; 5] = [0xE8, 0x10, 0x91, 0xC7, 0xFF];

/// The last five bytes of a load at `at` and the one after it, so that it loads [`WIDE`].
fn wide(at: usize, code: [u8; 9]) -> [u8; 5] {
    let [a, b, c, d] = (WIDE.wrapping_sub(at + 8) as u32).to_le_bytes();
    [a, b, c, d, code[8]]
}

/// For the test without the game.
pub fn pretend(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

/// The folder of `tequila.exe`, if this is its native version.
fn tequila() -> Option<PathBuf> {
    // SAFETY: a plain question. The native version begins in this library of its own.
    let native = unsafe { GetModuleHandleW(w!("tequila_native.dll")) }.is_ok();
    folder(&std::env::current_exe().ok()?, native)
}

/// The native version is a program in the folder `native` below. Since 1.0.0, Tequila says to mods while they load
/// that the program is the `tequila.exe` above it. Then only the library tells it from the classic version.
fn folder(program: &Path, native: bool) -> Option<PathBuf> {
    if !program.file_stem()?.to_string_lossy().to_lowercase().starts_with("tequila") {
        return None;
    }
    let folder = program.parent()?;
    if folder.file_name().is_some_and(|name| name.eq_ignore_ascii_case("native")) {
        return folder.parent().map(Path::to_path_buf);
    }
    native.then(|| folder.to_path_buf())
}

/// The size that the player has in Tequila, if that is one of 16:9: from the variable, or else the file.
fn size(variable: Option<&str>, file: &str) -> (u32, u32) {
    let of = |text: &str| {
        let (w, h) = text.trim().split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?)).filter(|&(w, h): &(u32, u32)| (1280..=7680).contains(&w) && w * 9 == h * 16)
    };
    let line = |line: &str| line.split_once('=').filter(|(key, _)| key.trim() == "resolution").and_then(|(_, value)| of(value));
    variable.and_then(of).or_else(|| file.lines().filter_map(line).next_back()).unwrap_or((1920, 1080))
}

/// Tequila takes a size that is not in its list only from this file, which can be the player's. So it has
/// ours for the moment in which Tequila reads it, and the player's waits beside it.
struct Asks(PathBuf);

impl Asks {
    const FIRST: &str = "// Written by the 3D mod for this start.\n";

    fn kept(&self) -> PathBuf {
        self.0.with_extension("ini.before-3d")
    }

    fn write(&self, (width, height): (u32, u32)) -> std::io::Result<()> {
        self.put_back();
        std::fs::create_dir_all(self.0.parent().unwrap_or(&self.0))?;
        if self.0.exists() {
            std::fs::rename(&self.0, self.kept())?;
        }
        std::fs::write(&self.0, format!("{}auto_res = false\nres_x = {width}\nres_y = {height}\n", Self::FIRST))
    }

    /// Also at a start, after one that ended too early.
    fn put_back(&self) {
        if self.kept().exists() {
            let _ = std::fs::rename(self.kept(), &self.0);
        } else if std::fs::read_to_string(&self.0).is_ok_and(|text| text.starts_with(Self::FIRST)) {
            let _ = std::fs::remove_file(&self.0);
            // (Only if nothing else is in it.)
            let _ = self.0.parent().map(std::fs::remove_dir);
        }
    }
}

fn asks() -> Option<Asks> {
    Some(Asks(tequila()?.join("ultrawide").join("uw-options.ini")))
}

/// The player has the own file again.
pub fn put_back() {
    if let Some(asks) = asks() {
        asks.put_back();
    }
}

/// Before the title and its renderer begin.
pub fn begin() {
    put_back();
    if !settings().half {
        return;
    }
    let done = asks().ok_or_else(|| "only Tequila's native version can do this".to_owned()).and_then(|asks| {
        let base = twice::title().ok_or("no game of build 1.0.2.1")?;
        // SAFETY: inside the title's image, by its size and code; the bytes are compared.
        unsafe {
            let there = SHAPES.iter().all(|&(at, code)| ((base + at) as *const [u8; 9]).read_unaligned() == code)
                && ((base + FOV_CALL) as *const [u8; 5]).read_unaligned() == FOV_CALL_CODE;
            if !there {
                return Err("the game's camera is another".into());
            }
        }
        let file = std::env::var_os("LARP_DATA_DIR").and_then(|data| std::fs::read_to_string(Path::new(&data).join("settings.ini")).ok());
        let (width, height) = size(std::env::var("LARP_RESOLUTION").ok().as_deref(), &file.unwrap_or_default());
        asks.write((width / 2, height)).map_err(|e| format!("{}: {e}", asks.0.display()))?;
        // SAFETY: as above, and nothing of the title runs yet.
        unsafe {
            let mut patches = Vec::from(SHAPES.map(|(at, code)| hook::bytes(base + at + 4, wide(at, code))));
            patches.push(hook::bytes(base + FOV_CALL, [0x90; 5]));
            hook::apply(&patches).inspect_err(|_| asks.put_back())?;
        }
        for (name, value) in [("LARP_ULTRAWIDE", "1"), ("LARP_STRETCH", "on"), panes::SAYS] {
            // SAFETY: Windows guards its environment block.
            unsafe { std::env::set_var(name, value) };
        }
        Ok((width / 2, height))
    });
    ON.store(done.is_ok(), Ordering::Relaxed);
    log(&format!("pictures of half the width: {done:?}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_version_is_known_by_its_folder_or_its_library() {
        let of = |program: &str, native| folder(Path::new(program), native);
        let above = Some(PathBuf::from(r"C:\T"));
        assert_eq!(of(r"C:\T\native\tequila.exe", false), above);
        assert_eq!(of(r"C:\T\native\tequila.exe", true), above);
        assert_eq!(of(r"C:\T\tequila.exe", true), above, "as 1.0.0 says to mods while they load");
        assert_eq!(of(r"C:\T\tequila.exe", false), None, "the classic version");
        assert_eq!(of(r"C:\S\native\suspect-native.exe", true), None);
    }

    #[test]
    fn the_size_is_the_players() {
        assert_eq!(size(None, ""), (1920, 1080));
        assert_eq!(size(None, "[picture]\nresolution = 2560x1440\nhdr = on\n"), (2560, 1440));
        assert_eq!(size(Some("3840x2160"), "resolution = 2560x1440"), (3840, 2160));
        assert_eq!(size(Some("3440x1440"), "resolution = default"), (1920, 1080));
    }

    #[test]
    fn the_players_file_comes_back() {
        let folder = std::env::temp_dir().join(format!("s3d-asks-{}", std::process::id()));
        let asks = Asks(folder.join("uw-options.ini"));
        let read = || std::fs::read_to_string(&asks.0).unwrap();
        // None: it goes again, with its folder.
        asks.write((960, 1080)).unwrap();
        assert!(read().contains("res_x = 960\nres_y = 1080"));
        asks.put_back();
        assert!(!folder.exists());
        // One of the player's, also after a start that ended too early.
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&asks.0, "res_x = 3440").unwrap();
        asks.write((960, 1080)).unwrap();
        asks.write((1280, 1440)).unwrap();
        assert!(read().contains("res_x = 1280"));
        asks.put_back();
        asks.put_back();
        assert_eq!(read(), "res_x = 3440");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn each_load_reads_the_constant() {
        for (at, code) in SHAPES {
            let new = wide(at, code);
            let from = i32::from_le_bytes(new[..4].try_into().unwrap());
            assert_eq!((at + 8).wrapping_add_signed(from as isize), WIDE);
            assert_eq!(new[4], code[8]);
        }
    }

    /// Against the game's file, where there is one.
    #[test]
    fn the_places_are_in_the_game() {
        let Some(file) = std::env::var_os("S3D_GAME") else { return };
        let file = std::fs::read(file).unwrap();
        let at = |rva: usize, n: usize| &file[rva - 0x1000 + 0x400..][..n];
        for (place, code) in SHAPES {
            assert_eq!(at(place, 9), code, "{place:#x}");
        }
        assert_eq!(at(FOV_CALL, 5), FOV_CALL_CODE);
    }
}
