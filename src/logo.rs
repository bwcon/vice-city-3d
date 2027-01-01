//! Our logo in 3D, once, while the game loads: a short film with a picture for each eye and a sound. It lies in a
//! window of its own over ours and is drawn by a thread of its own, so it runs smoothly while the game does not.
//! If the game plays its opening film, the logo comes after that.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, IStream};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RETURN, VK_SPACE};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HRESULT, Interface, PCSTR, PCWSTR, Result, s, w};

use crate::{hook, log, screen, settings, twice, window};

/// Both eyes side by side.
static FILM: &[u8] = include_bytes!("../logo/film.mp4");
/// As long as the film.
static SOUND: &[u8] = include_bytes!("../logo/sound.wav");
const SIZE: (u32, u32) = (3840, 1080);

// --- When it comes -----------------------------------------------------------------------------------

/// After each picture of a film, the title's player calls this with itself.
const DECODED: (usize, [u8; 5]) = (0x002E_F35D, [0xE8, 0xDE, 0xFD, 0x03, 0x05]);
/// In the player: the picture just decoded, counted from 1 (all ones: none), and the last one.
const FRAME: usize = 464;
const LAST: usize = 520;
/// How many pictures the opening film has.
const OPENING: u32 = 450;
/// So long without a picture, and the player skipped it.
const GONE: Duration = Duration::from_millis(1500);
/// It begins 4 to 14 seconds after our window is there. If the game goes without it, the loading screen's films come
/// instead of it, so this is only for a run without any film.
const NO_FILM: Duration = Duration::from_secs(30);

/// The opening film's last picture so far, and whether something came after the film.
struct Films {
    opening: Option<Instant>,
    over: bool,
}
static FILMS: Mutex<Films> = Mutex::new(Films { opening: None, over: false });

impl Films {
    fn decoded(&mut self, frame: u32, last: u32, now: Instant) {
        if last == OPENING {
            self.opening = Some(now);
            self.over |= frame != u32::MAX && frame >= last;
        } else {
            // The films of the loading screen.
            self.over = true;
        }
    }

    /// `since`: when our window came.
    fn over(&self, since: Instant, now: Instant) -> bool {
        self.over || self.opening.map_or(now.duration_since(since) > NO_FILM, |seen| now.duration_since(seen) > GONE)
    }
}

extern "system" fn decoded(player: usize) -> usize {
    // SAFETY: what the title calls here, with its player, which lives through this call.
    unsafe {
        let original = (twice::base() + DECODED.0 + 5).wrapping_add_signed(i32::from_le_bytes([DECODED.1[1], DECODED.1[2], DECODED.1[3], DECODED.1[4]]) as isize);
        let result = std::mem::transmute::<usize, extern "system" fn(usize) -> usize>(original)(player);
        let [frame, last] = [FRAME, LAST].map(|at| ((player + at) as *const u32).read_unaligned());
        static SEEN: AtomicUsize = AtomicUsize::new(0);
        let mut films = FILMS.lock().unwrap_or_else(|e| e.into_inner());
        // (Screens in the world play films too, all the time.)
        if SEEN.swap(last as usize, Ordering::Relaxed) != last as usize && !films.over {
            log(&format!("logo: the game plays a film of {last} pictures"));
        }
        films.decoded(frame, last, Instant::now());
        result
    }
}

/// # Safety
/// The title's image is at `base`, and [`twice::base`] says so already.
pub unsafe fn install(base: usize) -> std::result::Result<(), String> {
    // SAFETY: inside the title's image.
    unsafe {
        if ((base + DECODED.0) as *const [u8; 5]).read_unaligned() != DECODED.1 {
            return Err(format!("other code at title+{:#x}", DECODED.0));
        }
        hook::apply(&[hook::call(base + DECODED.0, decoded as *const () as usize)?])
    }
}

// --- The film ----------------------------------------------------------------------------------------

/// Media Foundation by name: some editions of Windows are without it, and this file has to load there too.
struct Library([unsafe extern "system" fn() -> isize; 5]);

impl Library {
    fn new() -> Result<Self> {
        let find = |library: PCWSTR, name: PCSTR| {
            // SAFETY: Windows' own files, from its own folder only.
            unsafe { GetProcAddress(LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32)?, name).ok_or_else(Error::from_thread) }
        };
        let (plat, read) = (w!("mfplat.dll"), w!("mfreadwrite.dll"));
        Ok(Self([
            find(plat, s!("MFStartup"))?,
            find(plat, s!("MFCreateMFByteStreamOnStream"))?,
            find(plat, s!("MFCreateAttributes"))?,
            find(plat, s!("MFCreateMediaType"))?,
            find(read, s!("MFCreateSourceReaderFromByteStream"))?,
        ]))
    }
}

/// The film's pictures in their order, in a size of our choice.
struct Reader {
    reader: IMFSourceReader,
    size: (u32, u32),
    /// Bytes from one line to the next below it. Less than nought: the first line in memory is the lowest.
    stride: i32,
    first: Option<i64>,
}

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

impl Reader {
    /// `size`: of both eyes' pictures together.
    fn new(size: (u32, u32)) -> Result<Self> {
        let Library([startup, stream, attributes, media_type, reader]) = Library::new()?;
        // SAFETY: the functions as Windows declares them; live objects; each fills in what it makes.
        unsafe {
            let startup: extern "system" fn(u32, u32) -> HRESULT = std::mem::transmute(startup);
            let stream: extern "system" fn(*mut c_void, *mut Option<IMFByteStream>) -> HRESULT = std::mem::transmute(stream);
            let attributes: extern "system" fn(*mut Option<IMFAttributes>, u32) -> HRESULT = std::mem::transmute(attributes);
            let media_type: extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT = std::mem::transmute(media_type);
            let make: extern "system" fn(*mut c_void, *mut c_void, *mut Option<IMFSourceReader>) -> HRESULT = std::mem::transmute(reader);
            startup(MF_VERSION, MFSTARTUP_LITE).ok()?;
            let film: IStream = SHCreateMemStream(Some(FILM)).ok_or_else(Error::empty)?;
            let (mut bytes, mut how, mut kind, mut reader) = (None, None, None, None);
            stream(film.as_raw(), &mut bytes).ok()?;
            attributes(&mut how, 1).ok()?;
            let (bytes, how) = (bytes.ok_or_else(Error::empty)?, how.ok_or_else(Error::empty)?);
            // (So it also gives other colours and sizes than the film has.)
            how.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            make(bytes.as_raw(), how.as_raw(), &mut reader).ok()?;
            media_type(&mut kind).ok()?;
            let (reader, kind) = (reader.ok_or_else(Error::empty)?, kind.ok_or_else(Error::empty)?);
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            kind.SetUINT64(&MF_MT_FRAME_SIZE, u64::from(size.0) << 32 | u64::from(size.1))?;
            // (The dots' shape: without it the film keeps its own between black bars.)
            kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, u64::from(SIZE.0 * size.1) << 32 | u64::from(SIZE.1 * size.0))?;
            reader.SetCurrentMediaType(STREAM, None, &kind)?;
            let now = reader.GetCurrentMediaType(STREAM)?;
            let whole = now.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let stride = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(size.0 as i32 * 4, |s| s as i32);
            if ((whole >> 32) as u32, whole as u32) != size {
                return Err(Error::empty());
            }
            Ok(Self { reader, size, stride, first: None })
        }
    }

    /// The next picture and its time, or none after the last one.
    fn next(&mut self) -> Result<Option<(Duration, IMFMediaBuffer)>> {
        loop {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            // SAFETY: a live object, and room for what it says.
            unsafe { self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))? };
            if let Some(sample) = sample {
                let time = time - *self.first.get_or_insert(time);
                // SAFETY: a live object.
                return Ok(Some((Duration::from_nanos(time.max(0) as u64 * 100), unsafe { sample.ConvertToContiguousBuffer()? })));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    /// Draws both eyes' halves of a picture to their places.
    fn paint(&self, picture: &IMFMediaBuffer, to: HDC, places: [(i32, i32); 2]) -> Result<()> {
        let (wide, high) = (self.size.0 as i32 / 2, self.size.1 as i32);
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: self.stride.abs() / 4,
            biHeight: if self.stride < 0 { high } else { -high },
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        // SAFETY: a locked buffer is only read before it is unlocked, and it holds a whole picture.
        unsafe {
            let (mut at, mut length) = (std::ptr::null_mut(), 0);
            picture.Lock(&mut at, None, Some(&mut length))?;
            if length as usize >= self.stride.unsigned_abs() as usize * high as usize {
                for (eye, (x, y)) in places.into_iter().enumerate() {
                    StretchDIBits(to, x, y, wide, high, eye as i32 * wide, 0, wide, high, Some(at.cast()), &info, DIB_RGB_COLORS, SRCCOPY);
                }
            }
            picture.Unlock()
        }
    }
}

/// How large the film's pictures together become in a window of `out` size, and where each eye's half goes.
fn layout(out: (u32, u32), stacked: bool, swap: bool) -> ((u32, u32), [(i32, i32); 2]) {
    let (w, h) = if stacked { (out.0, out.1 / 2) } else { (out.0 / 2, out.1) };
    let part = screen::fit(out, (u64::from(SIZE.0 / 2), SIZE.1), stacked);
    // (Even numbers: colours are stored for two dots each.)
    let [wide, high] = [(w, part[0]), (h, part[1])].map(|(all, part)| ((all as f32 * part) as u32 & !1).max(2));
    let (left, top) = (((w - wide.min(w)) / 2) as i32, ((h - high.min(h)) / 2) as i32);
    let mut places = [(left, top), if stacked { (left, top + h as i32) } else { (left + w as i32, top) }];
    if swap {
        places.reverse();
    }
    ((wide * 2, high), places)
}

fn sound(on: bool) {
    let what = if on { PCWSTR(SOUND.as_ptr().cast()) } else { PCWSTR::null() };
    // SAFETY: with SND_MEMORY this is the sound itself, which is always there.
    let _ = unsafe { PlaySoundW(what, None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
}

/// Whether the player wants to go on. (Escape, Space, Enter or a click.)
fn skipped() -> bool {
    // SAFETY: reads the state of keys.
    window::in_front() && [VK_ESCAPE, VK_SPACE, VK_RETURN, VK_LBUTTON].iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0)
}

/// Plays the film into `window` once `go` is set. Gives how many pictures were seen, and how many came too late.
fn play(window: HWND, out: (u32, u32), go: &AtomicBool) -> Result<[u32; 2]> {
    let (size, places) = layout(out, settings().stacked, settings().swap);
    let mut reader = Reader::new(size)?;
    // The first picture is ready before it is due.
    let mut next = reader.next()?;
    while !go.load(Ordering::Acquire) {
        // Without 3D the start has no logo, and it does not come later in the world.
        if !settings().on {
            return Ok([0, 0]);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // SAFETY: a window of ours, which stays until this thread is over.
    let to = unsafe { GetDC(Some(window)) };
    let (begun, mut painted, mut counts) = (Instant::now(), Instant::now(), [0, 0]);
    sound(true);
    while let Some((time, picture)) = next {
        let late = begun.elapsed().saturating_sub(time);
        std::thread::sleep(time.saturating_sub(begun.elapsed()));
        // One that comes too late is left out, but not all of them.
        if late < Duration::from_millis(25) || painted.elapsed() > Duration::from_millis(100) {
            reader.paint(&picture, to, places)?;
            painted = Instant::now();
            counts[0] += 1;
        } else {
            counts[1] += 1;
        }
        // (A key can still be down from the film before.)
        if time > Duration::from_millis(700) && skipped() {
            sound(false);
            break;
        }
        next = reader.next()?;
    }
    // SAFETY: from `GetDC`.
    unsafe { ReleaseDC(Some(window), to) };
    Ok(counts)
}

// --- Its window --------------------------------------------------------------------------------------

struct Showing {
    window: HWND,
    go: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    since: Instant,
}

enum Stage {
    Before,
    Ready(Showing),
    Over,
}

/// For the thread of our window.
pub struct Logo(Stage);

/// The window that the film is in now, or 0.
static WINDOW: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: plain calls about our window.
    unsafe {
        match message {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                SetCursor(None);
                LRESULT(1)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

impl Logo {
    /// `on`: this run began with 3D and wants the logo.
    pub fn new(on: bool) -> Self {
        Self(if on { Stage::Before } else { Stage::Over })
    }

    /// Whether the film covers all now.
    pub fn is_shown(&self) -> bool {
        WINDOW.load(Ordering::Relaxed) != 0
    }

    /// To be called often. `shown`: our window, `ours`, covers `area`. `world`: the game drew it already.
    pub fn look(&mut self, ours: HWND, area: &RECT, shown: bool, world: bool) {
        match &mut self.0 {
            Stage::Before if world || !settings().on => self.0 = Stage::Over,
            Stage::Before if shown => {
                // SAFETY: a window of this thread's, which lies over `ours` and goes with it.
                let made = unsafe {
                    let instance = GetModuleHandleW(None).unwrap_or_default().into();
                    let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), lpszClassName: w!("vice-city-3d-logo"), ..Default::default() };
                    RegisterClassW(&class);
                    let (w, h) = (area.right - area.left, area.bottom - area.top);
                    CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, class.lpszClassName, w!(""), WS_POPUP, area.left, area.top, w, h, Some(ours), None, Some(instance), None)
                };
                let Ok(window) = made else {
                    self.0 = Stage::Over;
                    return;
                };
                let (go, at, out) = (Arc::new(AtomicBool::new(false)), window.0 as isize, ((area.right - area.left) as u32, (area.bottom - area.top) as u32));
                let told = go.clone();
                let thread = std::thread::spawn(move || {
                    // SAFETY: a thread of our own.
                    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    match play(HWND(at as _), out, &told) {
                        Ok([seen, late]) => log(&format!("logo: {seen} pictures seen, {late} came too late")),
                        Err(e) => log(&format!("logo: not shown: {e}")),
                    }
                    if com.is_ok() {
                        // SAFETY: as begun above.
                        unsafe { CoUninitialize() };
                    }
                });
                self.0 = Stage::Ready(Showing { window, go, thread, since: Instant::now() });
            }
            Stage::Ready(film) => {
                let over = film.thread.is_finished();
                let begun = film.go.load(Ordering::Relaxed);
                let due = !begun && shown && FILMS.lock().unwrap_or_else(|e| e.into_inner()).over(film.since, Instant::now());
                // SAFETY: plain calls about our window.
                unsafe {
                    if over {
                        WINDOW.store(0, Ordering::Relaxed);
                        let _ = DestroyWindow(film.window);
                        self.0 = Stage::Over;
                    } else if due {
                        log(if world { "logo: begins, and the world is there" } else { "logo: begins" });
                        let _ = ShowWindow(film.window, SW_SHOWNOACTIVATE);
                        WINDOW.store(film.window.0 as usize, Ordering::Relaxed);
                        film.go.store(true, Ordering::Release);
                    } else if begun {
                        // Another program came to the front, or is gone again.
                        let _ = ShowWindow(film.window, if shown { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_comes_after_the_opening_film() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let new = || Films { opening: None, over: false };
        // The whole film, as in Suspect.
        let mut films = new();
        assert!(!films.over(start, at(4500)));
        films.decoded(u32::MAX, OPENING, at(4600));
        films.decoded(449, OPENING, at(19500));
        assert!(!films.over(start, at(19600)));
        films.decoded(450, OPENING, at(19610));
        assert!(films.over(start, at(19620)));
        // The player skips it.
        let mut films = new();
        films.decoded(30, OPENING, at(5000));
        assert!(!films.over(start, at(6400)) && films.over(start, at(6600)));
        // The game took long to begin it.
        let mut films = new();
        assert!(!films.over(start, at(13500)));
        films.decoded(1, OPENING, at(13550));
        assert!(!films.over(start, at(13600)));
        // The loading screen is there without it.
        let mut films = new();
        films.decoded(3, 361, at(2000));
        assert!(films.over(start, at(2000)));
        // No film at all.
        assert!(new().over(start, at(30100)));
    }

    #[test]
    fn each_eye_has_its_place() {
        assert_eq!(layout((3840, 1080), false, false), ((3840, 1080), [(0, 0), (1920, 0)]));
        assert_eq!(layout((3840, 1080), false, true).1, [(1920, 0), (0, 0)]);
        assert_eq!(layout((1920, 1080), false, false), ((1920, 1080), [(0, 0), (960, 0)]));
        assert_eq!(layout((1920, 1080), true, false), ((3840, 540), [(0, 0), (0, 540)]));
        let ((wide, high), [left, _]) = layout((2560, 1600), false, false);
        assert_eq!((wide, high, left), (2560, 1440, (0, 80)));
    }

    /// All of the film is read and drawn faster than it plays, and lies the right way up with each eye in its half.
    #[test]
    fn the_film_is_read_and_drawn() {
        // SAFETY: a picture in memory of our own.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            for (out, stacked) in [((3840, 1080), false), ((1920, 1080), false), ((1920, 1080), true)] {
                let (size, places) = layout(out, stacked, false);
                let mut reader = Reader::new(size).unwrap();
                let to = CreateCompatibleDC(None);
                let mut info = BITMAPINFO::default();
                info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: out.0 as i32, biHeight: -(out.1 as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
                let mut dots = std::ptr::null_mut();
                let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut dots, None, 0).unwrap();
                SelectObject(to, bitmap.into());
                let dots = std::slice::from_raw_parts(dots as *const u32, (out.0 * out.1) as usize);
                let (begun, mut count, mut end) = (Instant::now(), 0, Duration::ZERO);
                while let Some((time, picture)) = reader.next().unwrap() {
                    reader.paint(&picture, to, places).unwrap();
                    (count, end) = (count + 1, time);
                    if count == 200 {
                        let _ = GdiFlush();
                        if let Some(folder) = std::env::var_os("S3D_LOGO_PICTURES") {
                            let bytes: Vec<u8> = dots.iter().flat_map(|d| d.to_le_bytes()).collect();
                            std::fs::write(std::path::Path::new(&folder).join(format!("logo-{}x{}-{stacked}.bgra", out.0, out.1)), bytes).unwrap();
                        }
                        // The logo goes from an eighth of the height almost to the bottom, with black beside it.
                        let light = |x: std::ops::Range<u32>, y: std::ops::Range<u32>| {
                            let sum: u64 = y.clone().flat_map(|y| x.clone().map(move |x| (y * out.0 + x) as usize)).map(|i| u64::from(dots[i] >> 8 & 255)).sum();
                            sum / u64::from(x.len() as u32 * y.len() as u32)
                        };
                        for (x, y) in places.map(|(x, y)| (x as u32, y as u32)) {
                            let (w, h) = (size.0 / 2, size.1);
                            let middle = light(x + w * 2 / 5..x + w * 3 / 5, y + h * 3 / 10..y + h * 7 / 10);
                            let side = light(x..x + w / 8, y..y + h);
                            let top = light(x + w * 2 / 5..x + w * 3 / 5, y + h * 13 / 100..y + h * 22 / 100);
                            assert!(middle > 40 && top > 40 && side < 10, "{out:?} {stacked}: {middle} {top} {side}");
                        }
                    }
                }
                println!("logo for {out:?}: {count} pictures of {end:?} in {:?}", begun.elapsed());
                assert_eq!(count, 385);
                assert!(begun.elapsed() < end, "too slow");
                let _ = (DeleteDC(to), DeleteObject(bitmap.into()));
            }
        }
    }

    /// The call against the player's own file, if `S3D_GAME` names it.
    #[test]
    fn the_place_is_the_games() {
        let Some(path) = std::env::var_os("S3D_GAME") else { return };
        let file = std::fs::read(path).unwrap();
        let at = DECODED.0 - 0x1000 + 0x400;
        assert_eq!(file[at..at + 5], DECODED.1);
    }
}
