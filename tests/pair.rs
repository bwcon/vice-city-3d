//! The picture part without the game: a small program that presents as the game does, one colour for
//! each eye, with an interface over it as Tequila's native version lays it. It shows a window for a second, so it only runs if `S3D_WINDOW_TEST=1` asks for it.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use vice_city_3d::{folder, interface, screen, panel, squeezed, window};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, s, w};

const SIZE: (u32, u32) = (1920, 1080);
/// Pictures of half the width.
const HALF: (u32, u32) = (960, 1080);
/// A window two pictures wide, as SUSPECT makes it, with the picture of [`SIZE`] in the middle.
const WIDE: (u32, u32) = (3840, 1080);
/// A panel as Tequila lays it: green that covers half, with a white strip of 20 dots at its left.
const PANEL: &str = "
cbuffer P : register(b0) { uint2 begins, extent; float white; };
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(float2((id << 1) & 2, id & 2) * float2(2, -2) + float2(-1, 1), 0, 1); }
float4 ps(float4 at : SV_Position) : SV_Target { return uint2(at.xy).x - begins.x < 20 ? white : float4(0, 0.5, 0, 0.5); }";
/// The interface of `Game::lay` as a layer over the picture: a crosshair and a line at the top.
const LAYER: &str = "
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(float2((id << 1) & 2, id & 2) * float2(2, -2) + float2(-1, 1), 0, 1); }
bool in_it(float2 p, float4 r) { return all(p >= r.xy) && all(p < r.zw); }
float4 ps(float4 at : SV_Position) : SV_Target { return in_it(at.xy, float4(950, 700, 970, 720)) || in_it(at.xy, float4(900, 10, 1020, 30)) ? float4(0, 1, 0, 1) : 0; }";
const BAR: RECT = RECT { left: 950, top: 0, right: 970, bottom: 1080 };

struct Game {
    queue: ID3D12CommandQueue,
    chain: IDXGISwapChain3,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList4,
    targets: ID3D12DescriptorHeap,
    /// The interface, and the scene's depth.
    parts: [ID3D12Resource; 2],
    views: ID3D12DescriptorHeap,
    root: ID3D12RootSignature,
    device: ID3D12Device,
    size: (u32, u32),
    panel: ID3D12PipelineState,
    /// The finished picture, and what draws the interface over it, as Vodka Continued and Larp More Better do.
    finished: ID3D12Resource,
    layer: ID3D12PipelineState,
    layered: std::cell::Cell<bool>,
    /// The scene of the fast way: a wall 20 m away with a black strip on it, and the white bar 2 m away.
    deep: std::cell::Cell<bool>,
}

/// The one device that all windows here use, as in a runner: version 620 makes a new one at each question.
unsafe fn device() -> windows::core::Result<ID3D12Device> {
    static DEVICE: std::sync::Mutex<Option<ID3D12Device>> = std::sync::Mutex::new(None);
    let mut known = DEVICE.lock().unwrap();
    if let Some(device) = known.as_ref() {
        return Ok(device.clone());
    }
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        // `S3D_D3D12`: a folder with a D3D12Core.dll of version 620, as Tequila has it.
        match std::env::var("S3D_D3D12") {
            Ok(folder) => {
                let mut all: Option<ID3D12SDKConfiguration1> = None;
                D3D12GetInterface(&CLSID_D3D12SDKConfiguration, &mut all)?;
                let factory: ID3D12DeviceFactory = all.unwrap().CreateDeviceFactory(620, windows::core::PCSTR(format!("{folder}\0").as_ptr()))?;
                factory.CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?;
            }
            Err(_) => D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?,
        }
        *known = device;
    }
    Ok(known.clone().unwrap())
}

impl Game {
    unsafe fn new(window: HWND, size: (u32, u32), format: DXGI_FORMAT) -> windows::core::Result<Self> {
        unsafe {
            let device = device()?;
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            let chain = factory.CreateSwapChainForHwnd(&queue, window, &desc, None, None)?.cast()?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
            let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
            list.Close()?;
            let heap = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() };
            let texture = |format| {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: SIZE.0.into(),
                    Height: SIZE.1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    ..Default::default()
                };
                let near = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                let mut made: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(&near, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)?;
                Ok::<_, windows::core::Error>(made.unwrap())
            };
            let numbers = [(0, 20), (1, 4)].map(|(register, count)| D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: register, Num32BitValues: count, ..Default::default() } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            });
            let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: numbers.as_ptr(), ..Default::default() };
            let mut blob = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let views = D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: 2, ..Default::default() };
            let root: ID3D12RootSignature = device.CreateRootSignature(0, screen::bytes(&blob.unwrap()))?;
            let (vs, ps) = (screen::compiled(PANEL, s!("vs"), s!("vs_5_0"))?, screen::compiled(PANEL, s!("ps"), s!("ps_5_0"))?);
            let code = |blob| D3D12_SHADER_BYTECODE { pShaderBytecode: screen::bytes(blob).as_ptr() as _, BytecodeLength: screen::bytes(blob).len() };
            let mut pipeline = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                VS: code(&vs),
                PS: code(&ps),
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, ..Default::default() },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            pipeline.RTVFormats[0] = format;
            pipeline.BlendState.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D12_BLEND_ONE,
                DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D12_BLEND_OP_ADD,
                SrcBlendAlpha: D3D12_BLEND_ZERO,
                DestBlendAlpha: D3D12_BLEND_ONE,
                BlendOpAlpha: D3D12_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            let panel = device.CreateGraphicsPipelineState(&pipeline)?;
            let (vs, ps) = (screen::compiled(LAYER, s!("vs"), s!("vs_5_0"))?, screen::compiled(LAYER, s!("ps"), s!("ps_5_0"))?);
            (pipeline.VS, pipeline.PS) = (code(&vs), code(&ps));
            pipeline.BlendState.RenderTarget[0].SrcBlendAlpha = D3D12_BLEND_ONE;
            pipeline.BlendState.RenderTarget[0].DestBlendAlpha = D3D12_BLEND_INV_SRC_ALPHA;
            Ok(Self {
                size,
                panel,
                finished: texture(format)?,
                layer: device.CreateGraphicsPipelineState(&pipeline)?,
                layered: false.into(),
                queue,
                chain,
                allocator,
                list,
                targets: device.CreateDescriptorHeap(&heap)?,
                parts: [texture(DXGI_FORMAT_B8G8R8A8_UNORM)?, texture(DXGI_FORMAT_R32_FLOAT)?],
                views: device.CreateDescriptorHeap(&views)?,
                root,
                device,
                deep: false.into(),
            })
        }
    }

    /// What comes before the present: the interface with a crosshair and a line at the top, a depth
    /// of 2 m all over, and the numbers and views of the native version's present.
    unsafe fn lay(&self) {
        unsafe {
            let at = self.targets.GetCPUDescriptorHandleForHeapStart();
            let green = [0.0, 1.0, 0.0, 1.0];
            let parts = [RECT { left: 950, top: 700, right: 970, bottom: 720 }, RECT { left: 900, top: 10, right: 1020, bottom: 30 }];
            let deep = self.deep.get();
            for (part, ground) in self.parts.iter().zip([[0.0; 4], [if deep { 0.005 } else { 0.05 }, 0.0, 0.0, 0.0]]) {
                self.device.CreateRenderTargetView(part, None, at);
                self.list.ResourceBarrier(&[screen::barrier(part, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                self.list.ClearRenderTargetView(at, &ground, None);
                if ground[0] == 0.0 {
                    self.list.ClearRenderTargetView(at, &green, Some(&parts));
                } else {
                    // A tenth of the picture with nothing in it, which the title gives the nearest depth.
                    self.list.ClearRenderTargetView(at, &[1.0; 4], Some(&[RECT { left: 0, top: 0, right: 192, bottom: 1080 }]));
                    if deep {
                        self.list.ClearRenderTargetView(at, &[0.05; 4], Some(&[BAR]));
                    }
                }
                self.list.ResourceBarrier(&[screen::barrier(part, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON)]);
            }
            if screen::pass() == Some(0) {
                interface::begins(0.0, 0.1);
                interface::sees(&self.list.cast().unwrap(), &self.parts[1], [SIZE.0, SIZE.1], false).unwrap();
            } else if deep {
                interface::lens(0.0, 0.1);
                interface::sees(&self.list.cast().unwrap(), &self.parts[1], [SIZE.0, SIZE.1], true).unwrap();
            }
            for part in [&self.parts[1], &self.parts[0]] {
                let to = self.views.GetCPUDescriptorHandleForHeapStart();
                self.device.CreateShaderResourceView(part, Some(&interface::viewed(part.GetDesc().Format)), to);
            }
            let one = 1f32.to_bits();
            let (picture, left) = if self.size == WIDE { (SIZE, 960f32.to_bits()) } else { (self.size, 0) };
            let numbers = [0, 1, 1, 0, (picture.0 as f32).to_bits(), (picture.1 as f32).to_bits(), one, one, 0, 0, left, 0, one, 0, 0, 0, 0, one, one, one];
            // Tequila 0.7.1 gives 17 of them, 0.7.2 all 20. (The one that brings a D3D12 is the newer.)
            let count = if std::env::var_os("S3D_D3D12").is_some() { 20 } else { 17 };
            self.list.SetGraphicsRootSignature(&self.root);
            if self.layered.get() {
                return;
            }
            self.list.SetGraphicsRoot32BitConstants(0, count, numbers.as_ptr().cast(), 0);
        }
    }

    /// One picture: `color`, with a white bar in the middle.
    unsafe fn frame(&self, color: [f32; 4]) {
        unsafe {
            let buffer: ID3D12Resource = self.chain.GetBuffer(self.chain.GetCurrentBackBufferIndex()).unwrap();
            let at = self.targets.GetCPUDescriptorHandleForHeapStart();
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
            self.lay();
            if self.layered.get() {
                use D3D12_RESOURCE_STATE_COPY_SOURCE as SOURCE;
                self.device.CreateRenderTargetView(&self.finished, None, at);
                self.list.ResourceBarrier(&[screen::barrier(&self.finished, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                self.list.ClearRenderTargetView(at, &color, None);
                self.list.ClearRenderTargetView(at, &[1.0; 4], Some(&[BAR]));
                self.list.ResourceBarrier(&[screen::barrier(&self.finished, D3D12_RESOURCE_STATE_RENDER_TARGET, SOURCE)]);
                self.list.ResourceBarrier(&[screen::barrier(&buffer, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST)]);
                self.list.CopyResource(&buffer, &self.finished);
                self.list.ResourceBarrier(&[screen::barrier(&self.finished, SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
                self.list.ResourceBarrier(&[screen::barrier(&buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT)]);
            }
            self.device.CreateRenderTargetView(&buffer, None, at);
            let to = |before, after| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(&buffer),
                        Subresource: 0,
                        StateBefore: before,
                        StateAfter: after,
                    }),
                },
                ..Default::default()
            };
            self.list.ResourceBarrier(&[to(D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
            if self.layered.get() {
                self.list.SetPipelineState(&self.layer);
                // Vodka Continued gives three numbers, Larp More Better four.
                let [one, white] = [1f32, 203.0].map(f32::to_bits);
                match std::env::var_os("S3D_D3D12") {
                    Some(_) => self.list.SetGraphicsRoot32BitConstants(1, 4, [one, white, 0, 0].as_ptr().cast(), 0),
                    None => self.list.SetGraphicsRoot32BitConstants(1, 3, [white, 0, 0].as_ptr().cast(), 0),
                }
                self.list.OMSetRenderTargets(1, Some(&at), false, None);
                self.list.RSSetViewports(&[D3D12_VIEWPORT { Width: SIZE.0 as f32, Height: SIZE.1 as f32, MaxDepth: 1.0, ..Default::default() }]);
                self.list.RSSetScissorRects(&[RECT { left: 0, top: 0, right: SIZE.0 as i32, bottom: SIZE.1 as i32 }]);
                self.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                self.list.DrawInstanced(3, 1, 0, 0);
            } else {
                let middle = [RECT { left: 960, top: 0, right: 2880, bottom: 1080 }];
                self.list.ClearRenderTargetView(at, &color, (self.size == WIDE).then_some(&middle));
            }
            if self.deep.get() {
                self.list.ClearRenderTargetView(at, &[0.0, 0.0, 0.0, 1.0], Some(&[RECT { left: 1400, top: 0, right: 1420, bottom: 1080 }]));
            }
            if self.size == HALF {
                // Two panels, in the middle and at the right: as Tequila draws them.
                self.list.OMSetRenderTargets(1, Some(&at), false, None);
                self.list.RSSetViewports(&[D3D12_VIEWPORT { Width: 960.0, Height: 1080.0, MaxDepth: 1.0, ..Default::default() }]);
                self.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                for [x, y, w, h] in [[380, 400, 200, 200], [800, 100, 150, 100]] {
                    self.list.SetPipelineState(&self.panel);
                    // (Since 1.0.0 it gives eight numbers, before that five.)
                    let count = if std::env::var_os("S3D_D3D12").is_some() { 8 } else { 5 };
                    self.list.SetGraphicsRoot32BitConstants(0, count, [x, y, w, h, 1f32.to_bits(), 0, 0, 0].as_ptr().cast(), 0);
                    self.list.RSSetScissorRects(&[RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }]);
                    self.list.DrawInstanced(3, 1, 0, 0);
                }
            } else if !self.layered.get() {
                let left = if self.size == WIDE { 960 } else { 0 };
                self.list.ClearRenderTargetView(at, &[1.0; 4], Some(&[RECT { left: BAR.left + left, right: BAR.right + left, ..BAR }]));
            }
            self.list.ResourceBarrier(&[to(D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT)]);
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.chain.Present(0, DXGI_PRESENT(0)).ok().unwrap();
        }
        assert!(screen::wait_for_card(Duration::from_secs(1)));
    }
}

#[test]
fn both_eyes_stand_side_by_side() {
    if std::env::var_os("S3D_WINDOW_TEST").is_none() {
        return;
    }
    // As the runners do. Without it Windows scales the test's windows on a screen that is not at 100 %.
    // SAFETY: a plain call.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let shots = folder().join("shots");
    let _ = std::fs::remove_dir_all(&shots);
    window::ALWAYS.store(true, Ordering::Relaxed);
    window::SAME.store(true, Ordering::Relaxed);
    screen::install().unwrap();
    vice_city_3d::change(|s| s.logo = false);
    std::thread::spawn(window::run);
    unsafe {
        let window = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, 0, 0, 640, 360, None, None, None, None).unwrap();
        let game = Game::new(window, SIZE, DXGI_FORMAT_R10G10B10A2_UNORM).unwrap();
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_millis(400) {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            game.frame([0.5, 0.5, 0.5, 1.0]);
        }
        let begun = Instant::now();
        for i in 0..100 {
            // As before each pair of the game: the crosshair's place comes from it.
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            let near = interface::nearest().unwrap();
            assert!((near - 2.0).abs() < 0.01, "{near}");
            screen::set_pass(Some(1));
            if i == 60 {
                panel::open(true);
            }
            screen::SHOT.store(i == 50 || i == 90, Ordering::Relaxed);
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }

        // A runner that shows its pictures from a thread of its own still has two of before when a pair begins.
        // Each would count as an eye's, and all pairs after it had the eyes swapped.
        let at = &raw const game as usize;
        let late = std::thread::spawn(move || {
            for wait in [30, 67] {
                std::thread::sleep(Duration::from_millis(wait));
                (*(at as *const Game)).frame([0.0, 1.0, 0.0, 1.0]);
            }
        });
        let came = screen::settle();
        late.join().unwrap();
        assert_eq!(came, 2, "late pictures were not waited for");
        println!("{:.2} ms a pair", begun.elapsed().as_secs_f64() * 10.0);
        assert!(screen::pairs() >= 100, "{} pairs", screen::pairs());

        // Other mods make a small swap chain in a hidden window, only to learn where its functions are.
        // That window is not the game's: ours went away with it.
        let small = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 64, 64, None, None, None, None).unwrap();
        drop(Game::new(small, (64, 64), DXGI_FORMAT_R8G8B8A8_UNORM).unwrap());
        DestroyWindow(small).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(screen::game_window(), window, "another mod's test window was taken for the game's");
        assert!(screen::shows(), "3D went away with another mod's test window");

        panel::open(false);

        // The fast way: one picture for both eyes.
        vice_city_3d::set_fast(true);
        game.deep.set(true);
        let begun = Instant::now();
        for i in 0..100 {
            vice_city_3d::eye_distance(1.0);
            screen::SHOT.store(i == 90, Ordering::Relaxed);
            game.frame([1.0, 0.0, 0.0, 1.0]);
        }
        println!("{:.2} ms a picture of the fast way", begun.elapsed().as_secs_f64() * 10.0);
        // A menu, where nothing is measured: it lies flat.
        interface::forget();
        game.deep.set(false);
        screen::SHOT.store(true, Ordering::Relaxed);
        game.frame([1.0, 0.0, 0.0, 1.0]);

        // The left eye above the right one, with the menu.
        vice_city_3d::set_fast(false);
        vice_city_3d::change(|s| s.stacked = true);
        panel::open(true);
        for i in 0..10 {
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            screen::set_pass(Some(1));
            screen::SHOT.store(i == 9, Ordering::Relaxed);
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }

        // The interface as a layer over the finished picture.
        vice_city_3d::change(|s| s.stacked = false);
        panel::open(false);
        // (As large as real ones: Windows does not make a small one four times as high.)
        let window = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, 0, 0, 1280, 720, None, None, None, None).unwrap();
        let game = Game::new(window, SIZE, DXGI_FORMAT_R8G8B8A8_UNORM).unwrap();
        game.layered.set(true);
        for i in 0..40 {
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            screen::set_pass(Some(1));
            screen::SHOT.store(i == 39, Ordering::Relaxed);
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }

        // Another mod's window over the game's: half see-through white, with nothing in its left half.
        overlay_is_in_each_eye(&game, window);

        // A window two pictures wide, with the picture in its middle.
        let window = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, 0, 0, WIDE.0 as i32, WIDE.1 as i32, None, None, None, None).unwrap();
        let game = Game::new(window, WIDE, DXGI_FORMAT_R10G10B10A2_UNORM).unwrap();
        for i in 0..40 {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            screen::set_pass(Some(1));
            screen::SHOT.store(i == 39, Ordering::Relaxed);
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }

        // The window is now as large as the picture, so other mods draw at their full size.
        let mut at = RECT::default();
        GetWindowRect(window, &mut at).unwrap();
        assert_eq!(at, RECT { left: 960, top: 0, right: 2880, bottom: 1080 });

        // Pictures of half the width, with panels of the runner's.
        squeezed::pretend(true);
        let window = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, 480, 0, 960, 1080, None, None, None, None).unwrap();
        let game = Game::new(window, HALF, DXGI_FORMAT_R10G10B10A2_UNORM).unwrap();
        for i in 0..20 {
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            screen::set_pass(Some(1));
            screen::SHOT.store(i == 19, Ordering::Relaxed);
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }
        // Its window has the shape of what is seen, so other mods lay out their menus for all of the width.
        // (Ours looks at it ten times a second.)
        let begun = Instant::now();
        loop {
            GetWindowRect(window, &mut at).unwrap();
            if at.left == 0 || begun.elapsed() > Duration::from_secs(1) {
                break;
            }
            // (The window is this thread's, which has to hear of it.)
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            game.frame([1.0, 0.0, 0.0, 1.0]);
        }
        assert_eq!(at, RECT { left: 0, top: 0, right: 1920, bottom: 1080 });
        // ViceMenu takes the largest window without an owner for the game's, and is as wide as that one's shape asks for.
        let ours = FindWindowW(w!("vice-city-3d"), None).unwrap();
        assert!(GetWindow(ours, GW_OWNER).is_ok_and(|owner| !IsWindowVisible(owner).as_bool()), "ours has no owner");
    }
    let mut files: Vec<_> = std::fs::read_dir(&shots).unwrap().map(|f| f.unwrap().path()).collect();
    files.sort();
    assert_eq!(files.len(), 8);
    let [pair, with_menu, fast, flat, stacked, layered, wide, squeezed] = [0, 1, 2, 3, 4, 5, 6, 7].map(|i| Shot::read(&files[i]));
    let (file, w, h, row) = (&pair.file, pair.w, pair.h, pair.row);
    let line = |x: usize| &file[54 + row * (h / 2) + x * 3..][..3];
    println!("{w}x{h}");
    assert_eq!((line(w / 8), line(w * 5 / 8)), (&[0u8, 0, 255][..], &[255u8, 0, 0][..])); // blue, green, red
    let middles = |y, colour| pair.middles(y, colour);
    // Both ways to lay the interface give the same picture. (One came in 8 bits a colour, one in 10.)
    assert!(layered.file.len() == pair.file.len() && layered.file.iter().zip(&pair.file).all(|(a, b)| a.abs_diff(*b) <= 2), "the interface as a layer");
    assert!(wide.file == pair.file, "the picture from the middle of a wide window");
    // The bar is 3% of a picture apart: things at the horizon lie behind the screen.
    let [left, right] = middles(650, [255; 3]);
    assert!((right - left - 0.03).abs() < 0.002, "{left} {right}");
    // The menu is at the same place for both eyes. A little of the picture shines through it.
    let menu = |from: usize| -> Vec<u8> { (100..1000).flat_map(|y| with_menu.file[54 + row * (h * y / 1080) + (from + w * 340 / 1920) * 3..][..w / 7 * 3].to_vec()).collect() };
    let [left, right] = [menu(0), menu(w / 2)];
    assert!(left.iter().zip(&right).all(|(a, b)| a.abs_diff(*b) <= 26) && left.iter().any(|&b| b > 200), "the menu");
    // The line at the top lies in the screen.
    let [left, right] = middles(20, [0, 255, 0]);
    assert!((left - 0.5).abs() < 0.002 && (right - 0.5).abs() < 0.002, "{left} {right}");
    // The crosshair lies on what is 2 m away, in front of the screen, which is 4 m away. In the left
    // eye it is where the picture has it.
    let [left, right] = middles(710, [0, 255, 0]);
    assert!((left - 0.485).abs() < 0.002 && (right - left + 0.03).abs() < 0.002, "{left} {right}");

    // The fast way moves both eyes by half: the bar is as far in front of the screen as the horizon
    // lies behind it, the strip on the wall is 0.8 times as far behind. No second bar, no hole in it.
    // It has a depth of its own: 0.6 of the other way's.
    let half = 0.6 * 0.015;
    let [left, right] = fast.middles(300, [255; 3]);
    assert!((left - 0.5 - half).abs() < 0.002 && (right - 0.5 + half).abs() < 0.002, "{left} {right}");
    for from in [0, fast.w / 2] {
        let white = (0..fast.w / 2).filter(|x| fast.at(from + x, 300) == [255; 3]).count() as f32 / (fast.w / 2) as f32;
        assert!((white - 20.0 / 1920.0).abs() < 0.004, "the bar is {white} wide");
    }
    let strip = 1410.0 / 1920.0;
    let [left, right] = [0, fast.w / 2].map(|from| {
        let (a, b) = (fast.w / 2 * 7 / 10, fast.w / 2 * 8 / 10);
        let at: Vec<usize> = (a..b).filter(|x| fast.at(from + x, 300) == [0; 3]).collect();
        (at[0] + at[at.len() - 1]) as f32 / 2.0 / (fast.w / 2) as f32 - strip
    });
    assert!((left + 0.8 * half).abs() < 0.002 && (right - 0.8 * half).abs() < 0.002, "{left} {right}");
    // The crosshair lies on the bar, and the line at the top in the screen.
    let [left, right] = fast.middles(710, [0, 255, 0]);
    assert!((left - 0.5 - half).abs() < 0.002 && (right - 0.5 + half).abs() < 0.002, "{left} {right}");
    let [left, right] = fast.middles(20, [0, 255, 0]);
    assert!((left - 0.5).abs() < 0.002 && (right - 0.5).abs() < 0.002, "{left} {right}");
    // Above each other: each eye has its colour, the bar 3% apart, and the menu at the same place.
    // (On a wide screen it is narrower, with black beside it.)
    let wide = screen::fit((stacked.w as u32, stacked.h as u32), (SIZE.0.into(), SIZE.1), true)[0];
    let beside = ((0.5 - 0.4 * wide) * stacked.w as f32) as usize;
    let [(left, at_left), (right, at_right)] = [0, 540].map(|top| {
        let white: Vec<usize> = (0..stacked.w).filter(|&x| stacked.at(x, top + 520) == [255; 3]).collect();
        ((white[0] + white[white.len() - 1]) as f32 / 2.0 / stacked.w as f32, stacked.at(beside, top + 520).to_vec())
    });
    assert_eq!((at_left, at_right), (vec![0, 0, 255], vec![255, 0, 0]));
    assert!(((right - left) / wide - 0.03).abs() < 0.002, "{left} {right}");
    let menu = |top: usize| -> Vec<u8> { (60..480).flat_map(|y| (0..stacked.w / 7).flat_map(move |x| [x, y])).collect::<Vec<_>>().chunks(2).flat_map(|p| stacked.at(stacked.w * 340 / 1920 + p[0], top + p[1]).to_vec()).collect() };
    let [up, down] = [menu(0), menu(540)];
    assert!(up.iter().zip(&down).all(|(a, b)| a.abs_diff(*b) <= 26) && up.iter().any(|&b| b > 150), "the menu");

    // The panels are as wide as they were drawn, in the screen for both eyes, and half of the picture shines
    // through them: the strip of 20 dots at the left of each is at 860 and at 1760 of 1920.
    for (y, strip) in [(500, 860.0), (150, 1760.0)] {
        for (eye, from) in [0, squeezed.w / 2].into_iter().enumerate() {
            let half = squeezed.w / 2;
            let white: Vec<usize> = (0..half).filter(|&x| squeezed.at(from + x, y).iter().all(|&c| c > 250)).collect();
            let [first, last] = [white[0], white[white.len() - 1] + 1].map(|x| x as f32 / half as f32 * 1920.0);
            assert!((first - strip).abs() < 3.0 && (last - strip - 20.0).abs() < 3.0, "eye {eye}: {first} {last}");
            let c = squeezed.at(from + half * (strip as usize + 80) / 1920, y);
            let wanted = if eye == 0 { [0, 128, 128] } else { [128, 128, 0] };
            assert!(c.iter().zip(wanted).all(|(&a, b): (&u8, u8)| a.abs_diff(b) < 4), "eye {eye}: {c:?}");
            // Nothing is left where the runner would have drawn it, 200 dots of a picture of half the width.
            let c = squeezed.at(from + half * 780 / 1920, 500);
            assert!(c[1] == 0, "eye {eye}: {c:?}");
        }
    }

    // The menu has no depth.
    let [left, right] = flat.middles(300, [255; 3]);
    assert!((left - 0.5).abs() < 0.002 && (right - 0.5).abs() < 0.002, "{left} {right}");
}

/// Looks at the screen itself, because Windows puts such a window into ours.
unsafe fn overlay_is_in_each_eye(game: &Game, window: HWND) {
    use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
    use windows::Win32::Graphics::Gdi::*;
    unsafe {
        let mut at = RECT::default();
        GetWindowRect(window, &mut at).unwrap();
        let (w, h) = (at.right - at.left, at.bottom - at.top);
        let style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE;
        let over = CreateWindowExW(style, w!("STATIC"), w!("menu"), WS_POPUP, at.left, at.top, w, h, None, None, None, None).unwrap();
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut dots = std::ptr::null_mut();
        let picture = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut dots, None, 0).unwrap();
        SelectObject(memory, picture.into());
        for (i, dot) in std::slice::from_raw_parts_mut(dots.cast::<u32>(), (w * h) as usize).iter_mut().enumerate() {
            *dot = if i as i32 % w < w / 2 { 0 } else { 0x8080_8080 };
        }
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        UpdateLayeredWindow(over, None, None, Some(&SIZE { cx: w, cy: h }), Some(memory), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA).unwrap();
        let _ = ShowWindow(over, SW_SHOWNOACTIVATE);
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_millis(600) {
            vice_city_3d::eye_distance(1.0);
            screen::set_pass(Some(0));
            game.frame([1.0, 0.0, 0.0, 1.0]);
            screen::set_pass(Some(1));
            game.frame([0.0, 0.0, 1.0, 1.0]);
            screen::set_pass(None);
        }
        let ours = FindWindowW(w!("vice-city-3d"), None).unwrap();
        GetWindowRect(ours, &mut at).unwrap();
        let (w, h) = (at.right - at.left, at.bottom - at.top);
        let seen = [1, 3, 5, 7].map(|x| GetPixel(screen, at.left + w * x / 8, at.top + h * 7 / 8).0);
        println!("with another mod's window, blue green red: {seen:06x?}");
        let near = |a: u32, b: u32| (0..3).all(|i| (a >> (8 * i) & 0xFF).abs_diff(b >> (8 * i) & 0xFF) < 8);
        assert!(near(seen[0], 0x0000FF) && near(seen[1], 0x8080FF) && near(seen[2], 0xFF0000) && near(seen[3], 0xFF8080), "{seen:06x?}");

        // Windows shows a white picture with an icon in place of a window that is gone. Nobody must see that.
        let mut flashes = [0; 2];
        for i in 0..30 {
            let hides = i % 2 == 0; // (The last one shows it.)
            let _ = ShowWindow(over, if hides { SW_HIDE } else { SW_SHOWNOACTIVATE });
            let begun = Instant::now();
            let mut clean = true;
            while begun.elapsed() < Duration::from_millis(130 + i * 7 % 40) {
                clean &= near(GetPixel(screen, at.left + w / 8, at.top + h * 7 / 8).0, 0x0000FF);
            }
            flashes[usize::from(hides)] += u32::from(!clean);
        }
        println!("flashes as the other window comes, as it goes, of 15 each: {flashes:?}");
        assert_eq!(flashes, [0, 0]);
        DestroyWindow(over).unwrap();
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_millis(200) {
            let seen = GetPixel(screen, at.left + w / 8, at.top + h * 7 / 8).0;
            assert!(near(seen, 0x0000FF), "a flash as the other window ends: {seen:06x}");
        }
        let _ = (DeleteDC(memory), DeleteObject(picture.into()), ReleaseDC(None, screen));
    }
}

/// The file itself, as a runner loads it, in a program without the game: `S3D_DLL=<a copy of it in a folder of its own>`.
#[test]
fn the_file_asks_for_raw_shadows_and_says_so_where_there_is_no_game() {
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    let Some(dll) = std::env::var_os("S3D_DLL").map(std::path::PathBuf::from) else { return };
    let _ = std::fs::remove_file(dll.with_file_name("s3d.ini"));
    assert!(std::env::var_os("LARP_RAW_SHADOWS").is_none());
    unsafe {
        // As a launcher does it.
        std::env::set_var("LARP_FRAME_GENERATION", "2x");
        LoadLibraryW(&windows::core::HSTRING::from(dll.as_os_str())).unwrap();
        // The runner reads it at once.
        assert_eq!(std::env::var("LARP_RAW_SHADOWS").as_deref(), Ok("1"));
        for name in ["LARP_ALIAS_SHARE", "LARP_LIGHTING_SPLIT", "LARP_P11_SPLIT", "LARP_ASYNC_COMPUTE"] {
            assert_eq!(std::env::var(name).as_deref(), Ok("0"), "{name}");
        }
        for (name, value) in [("LARP_FRAME_GENERATION", "off"), ("LARP_FRAME_WARP", "off"), ("LARP_HDR", "0"), ("SUSPECT_NATIVE_FRAME_GENERATION", "off"), ("SUSPECT_NATIVE_FRAME_WARP", "off"), ("SUSPECT_NATIVE_HDR", "0"), ("SUSPECT_NATIVE_REFLEX", "off")] {
            assert_eq!(std::env::var(name).as_deref(), Ok(value), "{name}");
        }
        std::thread::sleep(Duration::from_millis(500));
        let window = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("game"), WS_POPUP | WS_VISIBLE, 0, 0, 640, 360, None, None, None, None).unwrap();
        let game = Game::new(window, SIZE, DXGI_FORMAT_R10G10B10A2_UNORM).unwrap();
        let said = |what: &str| std::fs::read_to_string(dll.with_file_name("s3d.log")).unwrap().contains(what);
        for i in 0..400 {
            if i == 250 {
                assert!(!said("3D stays off"), "too early");
            }
            game.frame([0.5, 0.5, 0.5, 1.0]);
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(said("3D stays off: no game of build 1.0.2.1"));
        assert!(std::fs::read_to_string(dll.with_file_name("s3d.ini")).unwrap().contains("raw_shadows=1"));
    }
}

/// A saved picture.
struct Shot {
    file: Vec<u8>,
    w: usize,
    h: usize,
    row: usize,
}

impl Shot {
    fn read(path: &std::path::Path) -> Self {
        let file = std::fs::read(path).unwrap();
        let number = |at: usize| i32::from_le_bytes(file[at..at + 4].try_into().unwrap());
        let (w, h) = (number(18) as usize, -number(22) as usize);
        Self { w, h, row: (w * 3).next_multiple_of(4), file }
    }

    /// Blue, green and red in line `y` of 1080.
    fn at(&self, x: usize, y: usize) -> &[u8] {
        &self.file[54 + self.row * (self.h * y / 1080) + x * 3..][..3]
    }

    /// The middle of what has `colour` in line `y`, for each eye, as a part of the picture's width.
    fn middles(&self, y: usize, colour: [u8; 3]) -> [f32; 2] {
        [0, self.w / 2].map(|from| {
            let at: Vec<usize> = (0..self.w / 2).filter(|x| self.at(from + x, y) == colour).collect();
            assert!(!at.is_empty(), "{colour:?} is not in line {y}");
            (at[0] + at[at.len() - 1]) as f32 / 2.0 / (self.w / 2) as f32
        })
    }
}
