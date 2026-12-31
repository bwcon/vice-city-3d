//! Other mods draw their menus in a window of their own over the game's (ViceHook does, unless it is told to draw in
//! the picture). Ours covers it, so a menu would take the keys and nobody would see it. Windows shows what is
//! in such a window live in ours, once for each eye. It shows a window only once in another one, so the right eye's
//! lies in a second window of ours, over that eye's half, which is empty but for that and lets the mouse through.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

use crate::{log, screen};

struct Shown {
    window: isize,
    pictures: [isize; 2],
    place: RECT,
}

/// The pictures of each window that is shown, for the thread that hides the window.
static PICTURES: Mutex<Vec<(isize, [isize; 2])>> = Mutex::new(Vec::new());
/// Whether pictures were put away since the last look: they are made anew then.
static AWAY: AtomicBool = AtomicBool::new(false);

/// Windows shows an icon on white in place of a window that is hidden, so its pictures go first.
fn put_away(window: HWND) {
    let pictures = PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    for picture in pictures.iter().filter(|p| p.0 == window.0 as isize).flat_map(|p| p.1) {
        let how = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_VISIBLE, fVisible: false.into(), ..Default::default() };
        // SAFETY: a picture of ours, which stays while the lock is held.
        let _ = unsafe { DwmUpdateThumbnailProperties(picture, &how) };
        AWAY.store(true, Ordering::Release);
    }
}

/// Hears of each message that a window of another mod is about to get, on that window's thread.
unsafe extern "system" fn before(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: what Windows gives such a hook, and what it gives with these two messages.
    unsafe {
        if code >= 0 {
            let said = &*(l.0 as *const CWPSTRUCT);
            let goes = match said.message {
                WM_SHOWWINDOW => said.wParam.0 == 0,
                WM_WINDOWPOSCHANGING => (*(said.lParam.0 as *const WINDOWPOS)).flags.0 & SWP_HIDEWINDOW.0 != 0,
                _ => false,
            };
            if goes {
                put_away(said.hwnd);
            }
        }
        CallNextHookEx(None, code, w, l)
    }
}

/// The windows that ours shows. For the thread of our window.
pub struct Overlays {
    /// For the left eye and for the right one.
    ours: [HWND; 2],
    shown: Vec<Shown>,
    hooks: Vec<HHOOK>,
}

/// Where `overlay`, a part of the `game`'s window, lies for each eye in its half of a window of `ours` size.
fn place(ours: (i32, i32), game: &RECT, overlay: &RECT, stacked: bool) -> RECT {
    let (w, h) = (game.right - game.left, game.bottom - game.top);
    let part = screen::fit((ours.0 as u32, ours.1 as u32), (w as u64, h as u32), stacked);
    let (wide, high) = if stacked { (ours.0, ours.1 / 2) } else { (ours.0 / 2, ours.1) };
    let along = |at: i32, all: i32, area: i32, part: f32| {
        (area as f32 * (0.5 + (at as f32 / all as f32 - 0.5) * part)).round() as i32
    };
    RECT {
        left: along(overlay.left - game.left, w, wide, part[0]),
        top: along(overlay.top - game.top, h, high, part[1]),
        right: along(overlay.right - game.left, w, wide, part[0]),
        bottom: along(overlay.bottom - game.top, h, high, part[1]),
    }
}

/// The windows of this program that lie over the game's and can be seen through, but for ours.
fn over(game: &RECT) -> Vec<(HWND, RECT)> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: plain queries, and the place that the call below gives.
        unsafe {
            let (mut owner, mut area) = (0, RECT::default());
            GetWindowThreadProcessId(window, Some(&mut owner));
            let seen = owner == GetCurrentProcessId()
                && IsWindowVisible(window).as_bool()
                && GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_LAYERED.0 != 0
                && GetWindowRect(window, &mut area).is_ok();
            if seen {
                (*(found.0 as *mut Vec<(HWND, RECT)>)).push((window, area));
            }
        }
        true.into()
    }
    let mut found: Vec<(HWND, RECT)> = Vec::new();
    // SAFETY: a plain call; `found` lives as long as it.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&raw mut found as isize)) };
    found.retain(|(_, a)| a.right > a.left && a.bottom > a.top && a.left >= game.left && a.top >= game.top && a.right <= game.right && a.bottom <= game.bottom);
    found.reverse(); // The one on top comes last.
    found
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        // SAFETY: a plain call about our window.
        _ => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

impl Overlays {
    pub fn new(ours: HWND) -> Self {
        // SAFETY: a window of this thread's, which lies over `ours` and goes with it.
        let second = unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default().into();
            let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: w!("vice-city-3d-right"), ..Default::default() };
            RegisterClassW(&class);
            let style = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP;
            CreateWindowExW(style, class.lpszClassName, w!(""), WS_POPUP, 0, 0, 0, 0, Some(ours), None, Some(instance), None)
        };
        Self { ours: [ours, second.unwrap_or_default()], shown: Vec::new(), hooks: Vec::new() }
    }

    /// Ours is not to be seen now.
    pub fn hide(&self) {
        // SAFETY: a plain call about our window.
        let _ = unsafe { ShowWindow(self.ours[1], SW_HIDE) };
    }

    /// Brings what ours show up to date with the windows that are there.
    pub fn look(&mut self, game: HWND, stacked: bool) {
        let [ours, second] = self.ours;
        let (mut area, mut size) = (RECT::default(), RECT::default());
        // SAFETY: plain queries.
        if unsafe { GetWindowRect(game, &mut area).is_err() || GetClientRect(ours, &mut size).is_err() } || area.right <= area.left || area.bottom <= area.top {
            return;
        }
        let there = over(&area);
        if there.is_empty() {
            self.hide();
        } else {
            let mut at = RECT::default();
            let (w, h) = if stacked { (size.right, size.bottom / 2) } else { (size.right / 2, size.bottom) };
            // SAFETY: plain calls about our windows. (Over more than its half, it shows nothing.)
            let _ = unsafe {
                GetWindowRect(ours, &mut at)
                    .and_then(|()| SetWindowPos(second, Some(HWND_TOPMOST), at.right - w, at.bottom - h, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW))
            };
        }
        if AWAY.swap(false, Ordering::AcqRel) || !self.shown.iter().map(|s| s.window).eq(there.iter().map(|t| t.0.0 as isize)) {
            self.clear();
            for (window, _) in &there {
                // SAFETY: two live windows, ours of this program.
                let made = self.ours.map(|ours| unsafe { DwmRegisterThumbnail(ours, *window) });
                static SAID: AtomicBool = AtomicBool::new(false);
                if !SAID.swap(true, Ordering::Relaxed) {
                    log(&format!("window: another mod's own window, shown for each eye: {:?}", made.each_ref().map(|m| m.as_ref().map(|_| ()))));
                }
                // (No picture has the number 0, and what is asked of that one gives an error.)
                let pictures = made.map(|m| m.unwrap_or(0));
                PICTURES.lock().unwrap_or_else(|e| e.into_inner()).push((window.0 as isize, pictures));
                // SAFETY: a hook of this program's on one of its threads, let go in `clear`.
                self.hooks.extend(unsafe { SetWindowsHookExW(WH_CALLWNDPROC, Some(before), None, GetWindowThreadProcessId(*window, None)) });
                self.shown.push(Shown { window: window.0 as isize, pictures, place: Default::default() });
            }
        }
        for (shown, (_, overlay)) in self.shown.iter_mut().zip(&there) {
            let place = place((size.right, size.bottom), &area, overlay, stacked);
            if place != shown.place {
                shown.place = place;
                for picture in shown.pictures {
                    let how = DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                        rcDestination: place,
                        opacity: 255,
                        fVisible: true.into(),
                        ..Default::default()
                    };
                    // SAFETY: a picture of ours; one that is gone gives an error.
                    let _ = unsafe { DwmUpdateThumbnailProperties(picture, &how) };
                }
                // It can be gone since we looked.
                let window = HWND(shown.window as _);
                // SAFETY: a plain query.
                if !unsafe { IsWindowVisible(window) }.as_bool() {
                    put_away(window);
                }
            }
        }
    }

    fn clear(&mut self) {
        for hook in self.hooks.drain(..) {
            // SAFETY: a hook of ours.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
        let mut pictures = PICTURES.lock().unwrap_or_else(|e| e.into_inner());
        pictures.clear();
        for picture in self.shown.drain(..).flat_map(|s| s.pictures) {
            // SAFETY: as above.
            let _ = unsafe { DwmUnregisterThumbnail(picture) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overlay_lies_at_the_same_place_for_each_eye() {
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let game = rect(960, 0, 2880, 1080);
        // Glasses: two whole pictures.
        assert_eq!(place((3840, 1080), &game, &game, false), rect(0, 0, 1920, 1080));
        assert_eq!(place((3840, 1080), &game, &rect(1060, 200, 1160, 300), false), rect(100, 200, 200, 300));
        // One screen: two halves, or one above the other.
        assert_eq!(place((1920, 1080), &game, &game, false), rect(0, 0, 960, 1080));
        assert_eq!(place((1920, 1080), &game, &game, true), rect(0, 0, 1920, 540));
        // A wider screen has black beside the picture.
        assert_eq!(place((2560, 1080), &game, &game, false), rect(160, 0, 1120, 1080));
    }
}
