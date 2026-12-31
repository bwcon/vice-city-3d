//! Our window over the game's, and the keys. The window never takes the focus: the game keeps the
//! keyboard and the pad, and what the mouse does here goes on to the game's window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F11, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, w};

use crate::{change, interface, log, logo, moment, overlays, panel, panes, save, screen, set_fast, settings, squeezed, twice};

/// Where a point of ours lies in the game's window. Each half of ours holds the whole picture. What is
/// `narrow` times narrower in ours, around the middle, is found where the game has it.
fn in_game(at: (i32, i32), ours: (i32, i32), game: (i32, i32), stacked: bool, narrow: i32) -> (i32, i32) {
    let (w, h) = if stacked { (ours.0, ours.1 / 2) } else { (ours.0 / 2, ours.1) };
    let (w, h) = (w.max(1), h.max(1));
    let x = at.0.rem_euclid(w) * game.0 / w;
    ((game.0 / 2 + (x - game.0 / 2) * narrow).clamp(0, game.0 - 1), at.1.rem_euclid(h) * game.1 / h)
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: plain calls about our window and the game's.
    unsafe {
        match message {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_SETCURSOR => {
                SetCursor(None);
                LRESULT(1)
            }
            // (A turn of the wheel goes to the window with the focus, not to ours.)
            WM_MOUSEMOVE..=WM_MBUTTONDBLCLK | WM_XBUTTONDOWN..=WM_XBUTTONDBLCLK => {
                let (mut ours, mut game) = (RECT::default(), RECT::default());
                if GetClientRect(window, &mut ours).is_ok() && GetClientRect(screen::game_window(), &mut game).is_ok() {
                    let at = (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32);
                    let narrow = if panes::menu() { squeezed::wider() as i32 } else { 1 };
                    let [left, top, wide, high] = interface::middle((game.right as u32, game.bottom as u32)).map_or([0, 0, game.right, game.bottom], |m| m.map(|n| n as i32));
                    let (x, y) = in_game(at, (ours.right, ours.bottom), (wide, high), settings().stacked, narrow);
                    let (x, y) = (left + x, top + y);
                    let _ = PostMessageW(Some(screen::game_window()), message, w, LPARAM((y as isize) << 16 | (x as isize & 0xFFFF)));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, w, l),
        }
    }
}

fn area_of(monitor: HMONITOR) -> RECT {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: a plain query.
    unsafe { _ = GetMonitorInfoW(monitor, &mut info) };
    info.rcMonitor
}

/// The screen for the 3D picture: for side by side one twice as wide as others (glasses in their 3D
/// mode), else the game's.
fn screen_area(game: HWND) -> RECT {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let area = area_of(monitor);
        let wide = area.right - area.left > 3 * (area.bottom - area.top);
        if wide {
            // SAFETY: the place that the call below gives.
            unsafe { *(found.0 as *mut RECT) = area };
        }
        (!wide).into()
    }
    if SAME.load(Ordering::Relaxed) {
        return RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    }
    let mut found = RECT::default();
    // SAFETY: plain queries; `found` lives as long as the call.
    unsafe {
        if !settings().stacked {
            let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut found as isize));
        }
        if found.right > found.left { found } else { area_of(MonitorFromWindow(game, MONITOR_DEFAULTTONEAREST)) }
    }
}

/// Whether one of the game's windows has the focus.
pub fn in_front() -> bool {
    let mut owner = 0;
    // SAFETY: plain queries.
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut owner));
        owner == GetCurrentProcessId()
    }
}

/// Where the game's window is, if it has no frame.
fn bare(game: HWND) -> Option<RECT> {
    let (mut at, mut size) = (RECT::default(), RECT::default());
    // SAFETY: plain queries.
    unsafe {
        GetWindowRect(game, &mut at).ok()?;
        GetClientRect(game, &mut size).ok()?;
    }
    // (With a frame around it, it is not the whole screen's.)
    ((at.right - at.left, at.bottom - at.top) == (size.right, size.bottom)).then_some(at)
}

/// Makes the game's window as large as its picture, if that lies in the middle of black: other mods draw over the
/// whole window, and in half of ours that would be half as large. Gives where the window was.
/// (The picture is found in both cases, so a runner that puts its window back does no harm.)
fn shrink(game: HWND) -> Option<RECT> {
    let was = bare(game)?;
    let (wide, high) = (was.right - was.left, was.bottom - was.top);
    let [x, y, w, h] = interface::middle((wide as u32, high as u32))?.map(|n| n as i32);
    // SAFETY: a plain call about the game's window, which does not wait for its thread.
    unsafe { SetWindowPos(game, None, was.left + x, was.top + y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS).ok()? };
    log(&format!("window: the game's was {wide}x{high}, now {w}x{h} as its picture"));
    Some(was)
}

/// Where a window at `at` goes that has the shape of a squeezed picture: as wide as that is shown, about the same middle.
fn widened(at: &RECT, picture: (u32, u32), wider: i32) -> Option<RECT> {
    let (w, h) = (at.right - at.left, at.bottom - at.top);
    let [across, down] = [i64::from(w) * i64::from(picture.1), i64::from(h) * i64::from(picture.0)];
    let more = w * (wider - 1);
    (wider > 1 && across > 0 && (across - down).abs() * 100 <= across).then(|| RECT { left: at.left - more / 2, right: at.right + more - more / 2, ..*at })
}

/// Tequila gives its window the shape of its pictures, also of squeezed ones. Other mods lay out their menus for the
/// window, so it gets the shape in which the pictures are seen. (Each time: Tequila does it again if the screen
/// changes. With 3D off it stays, for Windows then stretches the picture to it.)
fn widen(game: HWND) {
    let wider = squeezed::wider() as i32;
    if wider == 1 {
        return;
    }
    let Some((was, new)) = bare(game).and_then(|was| Some((was, widened(&was, interface::picture(), wider)?))) else { return };
    let [from, to] = [was, new].map(|r| (r.right - r.left, r.bottom - r.top));
    // SAFETY: a plain call about the game's window, which does not wait for its thread.
    let done = unsafe { SetWindowPos(game, None, new.left, new.top, to.0, to.1, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        log(&format!("window: the game's was {}x{}, now {}x{} as its picture is seen: {done:?}", from.0, from.1, to.0, to.1));
    }
}

/// For the test without the game, whose window has no focus.
pub static ALWAYS: AtomicBool = AtomicBool::new(false);
/// For the test of the pictures: our window is as large on each screen.
pub static SAME: AtomicBool = AtomicBool::new(false);

/// 3D can not work in this run.
pub static GIVEN_UP: AtomicBool = AtomicBool::new(false);

/// Whether the picture is to be seen: with 3D on, and nothing else in front on its screen.
fn wanted(game: HWND, area: &RECT) -> bool {
    // SAFETY: plain queries.
    unsafe {
        if !settings().on || GIVEN_UP.load(Ordering::Relaxed) || !IsWindow(Some(game)).as_bool() || IsIconic(game).as_bool() || !IsWindowVisible(game).as_bool() {
            return false;
        }
        let other = area_of(MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTONEAREST));
        in_front() || other != *area || ALWAYS.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
struct Keys {
    down: [bool; 5],
    tuned: bool,
}

impl Keys {
    fn look(&mut self) {
        let front = in_front();
        // SAFETY: reads the state of keys.
        let down = |key: u16| front && unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
        let ctrl = down(VK_CONTROL.0) && !down(VK_MENU.0);
        let step = |less: u16, more: u16| match (ctrl && down(less), ctrl && down(more)) {
            (true, false) => 1.0 / 1.02,
            (false, true) => 1.02f32,
            _ => 1.0,
        };
        let (strength, convergence) = (step(VK_F3.0, VK_F4.0), step(VK_F5.0, VK_F6.0));
        if strength != 1.0 || convergence != 1.0 {
            change(|s| s.tune(moment::now(), strength, convergence));
            self.tuned = true;
            panel::note_depth();
        } else if std::mem::take(&mut self.tuned) {
            save();
            let (strength, convergence) = settings().at(moment::now());
            log(&format!("depth {:.2}%, convergence {convergence:.2} m, {:?}", strength * 100.0, moment::now()));
        }
        let shift = down(VK_SHIFT.0);
        let now = [VK_F7, VK_F8, VK_F11, VK_F2, VK_F9].map(|key| ctrl && down(key.0));
        let pressed: [bool; 5] = std::array::from_fn(|i| now[i] && !self.down[i]);
        self.down = now;
        if pressed[0] && shift {
            change(|s| s.near = !s.near);
            save();
            log(if settings().near { "convergence: comes closer for what comes out too far" } else { "convergence: stays" });
            panel::note(if settings().near { "Automatic convergence\tOn" } else { "Automatic convergence\tOff" });
        } else if pressed[0] {
            change(|s| s.swap = !s.swap);
            save();
        }
        if pressed[1] && shift {
            change(|s| s.hud = !s.hud);
            save();
            log(if settings().hud { "interface: with a depth of its own" } else { "interface: in the picture" });
            panel::note(if settings().hud { "Markers and crosshair in depth\tOn" } else { "Markers and crosshair in depth\tOff" });
        } else if pressed[1] {
            change(|s| s.on = !s.on);
            save();
            log(if settings().on { "3D on" } else { "3D off" });
            if settings().on {
                if !crate::CLEAN.load(Ordering::Relaxed) {
                    panel::note("3D is on\tDouble picture? Start the game again");
                }
                twice::try_again();
            }
        }
        if pressed[2] {
            screen::SHOT.store(true, Ordering::Relaxed);
        }
        if pressed[3] {
            change(|s| s.light = !s.light);
            save();
            log(if settings().light { "light: a memory for each eye" } else { "light: one memory for both eyes" });
            panel::note(if settings().light { "Light and shadow\tEach eye" } else { "Light and shadow\tShared (faster)" });
        }
        if pressed[4] && shift {
            set_fast(!settings().fast);
            save();
            panel::note(if settings().fast { "3D\tFast (one picture)" } else { "3D\tFull (two pictures)" });
        } else if pressed[4] {
            panel::open(!panel::is_open());
        }
    }
}

/// The thread of our window.
pub fn run() {
    // SAFETY: a window of this thread's, and its messages.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).unwrap_or_default().into();
        let class = WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: w!("vice-city-3d"), ..Default::default() };
        RegisterClassW(&class);
        // Nobody sees this one. Other mods take the largest window without an owner for the game's, so ours has one.
        let owner = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None).ok();
        let made = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("Vice City 3D"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            owner,
            None,
            Some(instance),
            None,
        );
        let Ok(window) = made else { return log("no window for the 3D picture") };
        screen::OUR_WINDOW.store(window.0 as isize, Ordering::Release);
        let (mut keys, mut looked, mut shown, mut taken) = (Keys::default(), Instant::now(), false, None);
        // The game's window that was made smaller, and where it was. (Once: a runner that puts it back has its way.)
        let mut shrunk: Option<(HWND, RECT)> = None;
        let mut overlays = overlays::Overlays::new(window);
        let mut logo = logo::Logo::new(settings().on && settings().logo);
        loop {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            keys.look();
            let game = screen::game_window();
            // Only while the menu is there: each message of the game's window goes through this.
            if panel::is_open() && taken.is_none() && !game.is_invalid() {
                taken = SetWindowsHookExW(WH_GETMESSAGE, Some(panel::messages), None, GetWindowThreadProcessId(game, None)).ok();
            } else if !panel::is_open() && let Some(hook) = taken.take() {
                let _ = UnhookWindowsHookEx(hook);
            }
            panel::take_keys();
            if looked.elapsed() >= Duration::from_millis(100) && !game.is_invalid() {
                looked = Instant::now();
                panel::draw();
                let area = screen_area(game);
                let show = wanted(game, &area);
                if show && shrunk.is_none_or(|(window, _)| window != game) {
                    shrunk = shrink(game).map(|was| (game, was));
                } else if !settings().on && let Some((window, was)) = shrunk.take() {
                    let _ = SetWindowPos(window, None, was.left, was.top, was.right - was.left, was.bottom - was.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
                }
                if show {
                    widen(game);
                    // The game's window can put itself on top again, so this is said each time.
                    let _ = SetWindowPos(
                        window,
                        Some(HWND_TOPMOST),
                        area.left,
                        area.top,
                        area.right - area.left,
                        area.bottom - area.top,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                    if logo.is_shown() {
                        overlays.hide();
                    } else {
                        overlays.look(game, settings().stacked);
                    }
                } else if shown {
                    let _ = ShowWindow(window, SW_HIDE);
                    overlays.hide();
                }
                logo.look(window, &area, show, twice::WORLD.load(Ordering::Relaxed));
                shown = show;
                screen::SHOWN.store(show, Ordering::Release);
            }
            MsgWaitForMultipleObjectsEx(None, 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RECT, in_game, widened};

    #[test]
    fn the_mouse_points_at_the_same_thing_in_each_half() {
        assert_eq!(in_game((960, 540), (3840, 1080), (1920, 1080), false, 1), (960, 540));
        assert_eq!(in_game((2880, 540), (3840, 1080), (1920, 1080), false, 1), (960, 540));
        assert_eq!(in_game((480, 1079), (1920, 1080), (2560, 1440), false, 1), (1280, 1438));
        assert_eq!(in_game((960, 270), (1920, 1080), (1920, 1080), true, 1), (960, 540));
        // Tequila's menu is narrower than it thinks: its left edge, its middle, and beside it.
        assert_eq!([720, 960, 100].map(|x| in_game((x, 540), (3840, 1080), (960, 1080), false, 2).0), [240, 480, 0]);
        assert_eq!(in_game((960, 810), (1920, 1080), (1920, 1080), true, 1), (960, 540));
    }

    #[test]
    fn a_window_gets_the_shape_in_which_a_squeezed_picture_is_seen() {
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let half = |at| widened(&at, (960, 1080), 2);
        // Glasses, one screen, and one that is higher than the picture.
        assert_eq!(half(rect(1440, 0, 2400, 1080)), Some(rect(960, 0, 2880, 1080)));
        assert_eq!(half(rect(480, 0, 1440, 1080)), Some(rect(0, 0, 1920, 1080)));
        assert_eq!(half(rect(960, 0, 2880, 2160)), Some(rect(0, 0, 3840, 2160)));
        // It has it, it is as wide as the glasses, nobody said how large the picture is, or that is not squeezed.
        assert_eq!([rect(960, 0, 2880, 1080), rect(0, 0, 3840, 1080)].map(half), [None; 2]);
        assert_eq!(widened(&rect(1440, 0, 2400, 1080), (0, 0), 2), None);
        assert_eq!(widened(&rect(0, 0, 1920, 1080), (1920, 1080), 1), None);
    }
}
