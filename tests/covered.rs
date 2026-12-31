//! Whether our window over the game's slows its presents down, also with the driver's Reflex as a runner asks for it.
//! It covers the screen for about 15 seconds, so it only runs if `S3D_COVER_TEST=1` asks for it.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use vice_city_3d::{screen, window};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, w};

const FRAME: Duration = Duration::from_micros(33_333);

/// The driver's Reflex: a function of its library by its number.
unsafe fn nvapi(number: u32) -> usize {
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    unsafe {
        let library = LoadLibraryW(w!("nvapi64.dll")).unwrap();
        let find: extern "C" fn(u32) -> usize = std::mem::transmute(GetProcAddress(library, windows::core::s!("nvapi_QueryInterface")).unwrap());
        find(number)
    }
}

/// `NvAPI_D3D_SetSleepMode`, with a picture each `interval` microseconds.
unsafe fn reflex(device: &ID3D12Device, on: bool, interval: u32) -> i32 {
    #[repr(C)]
    struct Mode {
        version: u32,
        low: u8,
        boost: u8,
        interval: u32,
        markers: u8,
        rest: [u8; 31],
    }
    unsafe {
        let begin: extern "C" fn() -> i32 = std::mem::transmute(nvapi(0x0150_E828));
        let set: extern "C" fn(*mut std::ffi::c_void, *mut Mode) -> i32 = std::mem::transmute(nvapi(0xAC1C_A9E0));
        begin();
        let mut mode = Mode { version: size_of::<Mode>() as u32 | 1 << 16, low: on.into(), boost: on.into(), interval, markers: 0, rest: [0; 31] };
        set(device.as_raw(), &mut mode)
    }
}

struct Runner {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    chain: IDXGISwapChain3,
    turns: Vec<(ID3D12CommandAllocator, u64)>,
    list: ID3D12GraphicsCommandList,
    targets: ID3D12DescriptorHeap,
    fence: ID3D12Fence,
    sent: u64,
}

impl Runner {
    unsafe fn new(device: &ID3D12Device, size: (i32, i32)) -> windows::core::Result<(windows::Win32::Foundation::HWND, Self)> {
        unsafe {
            let left = (GetSystemMetrics(SM_CXSCREEN) - size.0) / 2;
            let window = CreateWindowExW(Default::default(), w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, left, 0, size.0, size.1, None, None, None, None)?;
            let _ = SetForegroundWindow(window);
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0 as u32,
                Height: size.1 as u32,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
                ..Default::default()
            };
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let chain = factory.CreateSwapChainForHwnd(&queue, window, &desc, None, None)?.cast()?;
            let turns = (0..4).map(|_| Ok((device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?, 0))).collect::<windows::core::Result<Vec<(ID3D12CommandAllocator, u64)>>>()?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &turns[0].0, None)?;
            list.Close()?;
            let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
            let targets = device.CreateDescriptorHeap(&heap)?;
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
            Ok((window, Self { device: device.clone(), queue, chain, turns, list, targets, fence, sent: 0 }))
        }
    }

    /// One picture. How long the wait for the card and the present took.
    unsafe fn frame(&mut self, color: [f32; 4]) -> [Duration; 2] {
        unsafe {
            let clock = Instant::now();
            let turn = self.sent as usize % self.turns.len();
            while self.fence.GetCompletedValue() < self.turns[turn].1 {
                std::thread::sleep(Duration::from_micros(200));
            }
            let waited = clock.elapsed();
            let buffer: ID3D12Resource = self.chain.GetBuffer(self.chain.GetCurrentBackBufferIndex()).unwrap();
            let at = self.targets.GetCPUDescriptorHandleForHeapStart();
            self.turns[turn].0.Reset().unwrap();
            self.list.Reset(&self.turns[turn].0, None).unwrap();
            self.device.CreateRenderTargetView(&buffer, None, at);
            self.list.ResourceBarrier(&[screen::barrier(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            self.list.ClearRenderTargetView(at, &color, None);
            self.list.ResourceBarrier(&[screen::barrier(&buffer, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent).unwrap();
            self.turns[turn].1 = self.sent;
            let clock = Instant::now();
            self.chain.Present(0, DXGI_PRESENT_ALLOW_TEARING).ok().unwrap();
            [waited, clock.elapsed()]
        }
    }
}

#[test]
fn the_game_keeps_its_pace_under_our_window() {
    if std::env::var_os("S3D_COVER_TEST").is_none() {
        return;
    }
    window::ALWAYS.store(true, Ordering::Relaxed);
    screen::install().unwrap();
    std::thread::spawn(window::run);
    let mut wrong = Vec::new();
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let device = device.unwrap();
        let screen = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        println!("screen {screen:?}");
        // (Without our window, to compare; as SUSPECT has it by itself; and as we ask for it.)
        for (ours, limit) in [(false, true), (true, true), (true, false)] {
            let taken = reflex(&device, limit, if limit { 33_333 } else { 0 }) == 0;
            vice_city_3d::change(|s| s.on = ours);
            let (window, mut game) = Runner::new(&device, screen).unwrap();
            for pairs in [false, true] {
                let (begun, mut next, mut frames, mut most) = (Instant::now(), Instant::now(), 0, [Duration::ZERO; 3]);
                let mut since = None;
                while begun.elapsed() < Duration::from_millis(2400) {
                    let mut message = MSG::default();
                    while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&message);
                    }
                    for pass in if pairs { &[Some(0), Some(1)][..] } else { &[None][..] } {
                        screen::set_pass(*pass);
                        let [waited, presented] = game.frame([0.1, 0.1, 0.2, 1.0]);
                        let clock = Instant::now();
                        if *pass == Some(0) {
                            screen::wait_for_card(Duration::from_millis(1500));
                        }
                        // (The first pictures make our window and its chain.)
                        if since.is_some() {
                            for (most, now) in most.iter_mut().zip([waited, presented, clock.elapsed()]) {
                                *most = now.max(*most);
                            }
                        }
                    }
                    screen::set_pass(None);
                    if since.is_some() {
                        frames += 1;
                    } else if begun.elapsed() > Duration::from_millis(700) {
                        since = Some(Instant::now());
                        next = Instant::now();
                    }
                    next = (next + FRAME).max(Instant::now());
                    std::thread::sleep(next.saturating_duration_since(Instant::now()));
                }
                let rate = frames as f32 / since.unwrap().elapsed().as_secs_f32();
                let what = format!("ours {ours}, Reflex {limit}, pairs {pairs}: {rate:.1} a second; at most: wait {:.1?}, present {:.1?}, card {:.1?}", most[0], most[1], most[2]);
                println!("{what}");
                // (A driver without Reflex does not take it, and then nothing is slow.)
                let halved = limit && taken && (ours || pairs);
                if (rate < 28.0) != halved {
                    wrong.push(what);
                }
            }
            let _ = DestroyWindow(window);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The logo comes over our window six seconds after it if there is no opening film, is smooth, and goes. It takes
/// 15 seconds and has a sound, so it only runs if `S3D_LOGO_TEST=1` asks for it.
#[test]
fn the_logo_comes_and_goes() {
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    if std::env::var_os("S3D_LOGO_TEST").is_none() {
        return;
    }
    window::ALWAYS.store(true, Ordering::Relaxed);
    screen::install().unwrap();
    std::thread::spawn(window::run);
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let (_window, mut game) = Runner::new(&device.unwrap(), (1280, 720)).unwrap();
        let begun = Instant::now();
        let mut seen = Vec::new();
        while begun.elapsed() < Duration::from_secs(14) {
            game.frame([0.0, 0.5, 0.0, 1.0]);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            std::thread::sleep(Duration::from_millis(16));
            if begun.elapsed().as_millis() / 250 >= seen.len() as u128 {
                // At the left edge: green is the game, black the film.
                let to = GetDC(None);
                seen.push(GetPixel(to, GetSystemMetrics(SM_CXSCREEN) / 40, GetSystemMetrics(SM_CYSCREEN) / 8).0 >> 8 & 0xFF);
                ReleaseDC(None, to);
            }
        }
        let film = seen.iter().skip(4).filter(|&&green| green < 60).count() as f32 / 4.0;
        let said = std::fs::read_to_string(vice_city_3d::folder().join("s3d.log")).unwrap();
        println!("the film covers the game for {film} s; {:?}", said.lines().filter(|l| l.contains("logo")).collect::<Vec<_>>());
        assert!((5.5..7.5).contains(&film), "{seen:?}");
        assert!(seen.last().is_some_and(|&green| green > 100), "{seen:?}");
    }
}
