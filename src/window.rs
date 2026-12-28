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

use crate::{change, log, moment, overlays, panel, panes, save, screen, set_fast, settings, squeezed, twice};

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
                    let (x, y) = in_game(at, (ours.right, ours.bottom), (game.right, game.bottom), settings().stacked, narrow);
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

/// For the test without the game, whose window has no focus.
pub static ALWAYS: AtomicBool = AtomicBool::new(false);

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
        let made = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.lpszClassName,
            w!("Vice City 3D"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        );
        let Ok(window) = made else { return log("no window for the 3D picture") };
        screen::OUR_WINDOW.store(window.0 as isize, Ordering::Release);
        let (mut keys, mut looked, mut shown, mut taken) = (Keys::default(), Instant::now(), false, None);
        let mut overlays = overlays::Overlays::new(window);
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
                if show {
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
                    overlays.look(game, settings().stacked);
                } else if shown {
                    let _ = ShowWindow(window, SW_HIDE);
                    overlays.hide();
                }
                shown = show;
                screen::SHOWN.store(show, Ordering::Release);
            }
            MsgWaitForMultipleObjectsEx(None, 10, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::in_game;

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
}
