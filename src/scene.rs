//! The scene that rays are traced through, for the right eye.
//!
//! The title builds it once a tick with the camera at nought, which is the left eye. Its programs take
//! a surface's place relative to the eye as a place in this scene, so the right eye's rays began beside
//! the surface or inside it, and what they bring (bounced light, reflections, shadows) was wrong there.
//!
//! While the left eye is drawn, each build's list of instances is also copied, moved by the distance of
//! the eyes. Before the right eye is drawn, when the card has nothing to do, the scene is built again
//! from the copy, in the same memory. The title's own note of where nought is moves with it.
//!
//! That the scene lies around the left eye is VI-vr-port's finding (`sps_d3d12.rs`, GPL-3.0-or-later).
//! It changes the programs instead.

use std::ffi::c_void;
use std::mem::{ManuallyDrop, offset_of};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{Interface, Result, s};

use crate::{hook, log, screen, settings};

/// Where the scene's nought lies in the world: as a viewport has it, and as plain numbers.
const CENTRE_CODE: usize = 0x0840_D8C0;
const CENTRE: usize = 0x0840_D8D0;
/// Where the title writes the first of them, from the viewport that is drawn.
#[cfg(test)]
pub const CENTRE_WRITTEN: (usize, [u8; 8]) = (0x016E_F6AC, [0xC5, 0xF9, 0x7F, 0x05, 0x0C, 0xE2, 0xD1, 0x06]);

const INSTANCE: u64 = 64;
/// Room for the instances of all of a frame's builds.
const ROOM: u64 = 16 << 20;

const PROGRAM: &str = r"
cbuffer Move : register(b0) { float3 Delta; uint Count; };
ByteAddressBuffer From : register(t0);
RWByteAddressBuffer To : register(u0);
[numthreads(64, 1, 1)] void main(uint i : SV_DispatchThreadID) {
    if (i >= Count) return;
    for (uint row = 0; row < 4; row++) {
        uint4 v = From.Load4(i * 64 + row * 16);
        if (row < 3) v.w = asuint(asfloat(v.w) - Delta[row]);
        To.Store4(i * 64 + row * 16, v);
    }
}";

type Build = unsafe extern "system" fn(
    *mut c_void,
    *const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC,
    u32,
    *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC,
);
static BUILD: AtomicUsize = AtomicUsize::new(0);

/// A build of the left eye's: where to, how, of how many, and where in our buffer they are.
struct Top {
    to: u64,
    flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS,
    count: u32,
    at: u64,
}

struct Scene {
    queue: ID3D12CommandQueue,
    device: ID3D12Device5,
    root: ID3D12RootSignature,
    program: ID3D12PipelineState,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList4,
    fence: ID3D12Fence,
    sent: u64,
    moved: ID3D12Resource,
    notes: Option<(ID3D12Resource, u64)>,
    delta: Option<[f32; 3]>,
    tops: Vec<Top>,
}
// SAFETY: D3D12 objects belong to no thread, and `SCENE` lets in one at a time.
unsafe impl Send for Scene {}

static SCENE: Mutex<Option<Scene>> = Mutex::new(None);
static FAILED: AtomicBool = AtomicBool::new(false);
/// Microseconds that the second builds took.
pub static SPENT: AtomicU32 = AtomicU32::new(0);

/// For the log: scenes that were built while the left eye was drawn, the right one, and neither.
pub static HEARD: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
/// How many lamps have a scene of their own now (title+0x4EAB820 picks a lamp's).
pub const LAMPS_APART: usize = 0x084C_EA50;

fn scene() -> MutexGuard<'static, Option<Scene>> {
    SCENE.lock().unwrap_or_else(|e| e.into_inner())
}

fn buffer(device: &ID3D12Device5, bytes: u64) -> Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made = None;
    // SAFETY: a plain creation with descriptions that live as long as the call.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)? };
    Ok(made.unwrap())
}

fn inputs(top: &Top, instances: u64) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        Flags: top.flags,
        NumDescs: top.count,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances + top.at },
    }
}

/// Hears from now on what is built on the device of `queue`, the one the game presents on.
pub fn install(queue: &ID3D12CommandQueue) -> Result<()> {
    // SAFETY: plain calls of D3D12 with descriptions that live as long as each call.
    let made = unsafe {
        let mut device: Option<ID3D12Device5> = None;
        queue.GetDevice(&mut device)?;
        let device = device.unwrap();
        let one = |kind, value| D3D12_ROOT_PARAMETER { ParameterType: kind, Anonymous: value, ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL };
        let parameters = [
            one(
                D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { Num32BitValues: 4, ..Default::default() } },
            ),
            one(D3D12_ROOT_PARAMETER_TYPE_SRV, D3D12_ROOT_PARAMETER_0::default()),
            one(D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_ROOT_PARAMETER_0::default()),
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 3, pParameters: parameters.as_ptr(), ..Default::default() };
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let root: ID3D12RootSignature = device.CreateRootSignature(0, screen::bytes(&blob.unwrap()))?;
        let code = screen::compiled(PROGRAM, s!("main"), s!("cs_5_0"))?;
        let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root.clone())),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.GetBufferPointer(), BytecodeLength: code.GetBufferSize() },
            ..Default::default()
        };
        let program = device.CreateComputePipelineState(&desc);
        ManuallyDrop::drop(&mut desc.pRootSignature);
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
        let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
        // The kinds of list can have tables of their own.
        let other: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COMPUTE)?;
        let compute: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COMPUTE, &other, None)?;
        hear(list.as_raw());
        hear(compute.as_raw());
        list.Close()?;
        compute.Close()?;
        hear(list.as_raw());
        hear(compute.as_raw());
        Scene {
            queue: queue.clone(),
            root,
            program: program?,
            allocator,
            list,
            fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
            sent: 0,
            moved: buffer(&device, ROOM)?,
            notes: None,
            delta: None,
            tops: Vec::new(),
            device,
        }
    };
    *scene() = Some(made);
    Ok(())
}

const SLOT: usize = offset_of!(ID3D12GraphicsCommandList4_Vtbl, BuildRaytracingAccelerationStructure) / 8;

/// The slot of a list's table that is ours, with what goes there and the place for what was there.
pub fn slot() -> (usize, usize, &'static AtomicUsize) {
    (SLOT, build as *const () as usize, &BUILD)
}

/// # Safety
/// `list` is a live command list with ray tracing.
unsafe fn hear(list: *mut c_void) {
    // SAFETY: by the caller.
    unsafe {
        let there = (*(list as *const *const usize)).add(SLOT).read_volatile();
        let known = BUILD.load(Ordering::Acquire);
        if there == build as *const () as usize || known != 0 && there != known {
            if there != build as *const () as usize {
                log("rays: a kind of list has a build of its own, which is not heard");
            }
            return;
        }
        hook::slot(list, SLOT, build as *const () as usize, &BUILD);
    }
}

unsafe extern "system" fn build(
    this: *mut c_void,
    desc: *const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC,
    count: u32,
    infos: *const D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC,
) {
    // SAFETY: what was there before us, with what it was called with, and a list that is recorded now.
    unsafe {
        if let Some(desc) = desc.as_ref()
            && desc.Inputs.Type == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL
            && let Some(list) = ID3D12GraphicsCommandList::from_raw_borrowed(&this)
        {
            HEARD[screen::pass().map_or(2, |p| p as usize)].fetch_add(1, Ordering::Relaxed);
            if screen::pass() == Some(0) {
                keep(list, desc);
            }
        }
        let original: Build = std::mem::transmute(BUILD.load(Ordering::Acquire));
        original(this, desc, count, infos);
    }
}

/// Has `list` copy the instances of a build, moved to where the right eye sees them.
///
/// The runner's own program for instances ran just before in the same list, so it sets its programs
/// anew after this anyway (Tequila, `render/structures.rs`, `finish`).
unsafe fn keep(list: &ID3D12GraphicsCommandList, desc: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC) {
    let mut scene = scene();
    let Some(scene) = scene.as_mut() else { return };
    let Some([x, y, z]) = scene.delta else { return };
    let number = desc.Inputs.NumDescs;
    if number == 0 || desc.Inputs.DescsLayout != D3D12_ELEMENTS_LAYOUT_ARRAY {
        return;
    }
    // The last build into a place is the one that counts.
    scene.tops.retain(|t| t.to != desc.DestAccelerationStructureData);
    let at = scene.tops.iter().map(|t| t.at + u64::from(t.count) * INSTANCE).max().unwrap_or(0).next_multiple_of(256);
    if at + u64::from(number) * INSTANCE > ROOM {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::Relaxed) {
            log(&format!("rays: no room for {number} instances"));
        }
        return;
    }
    let words = [x.to_bits(), y.to_bits(), z.to_bits(), number];
    // SAFETY: the list is being recorded; our objects live on; the runner made the instances ready to be read.
    unsafe {
        list.SetComputeRootSignature(&scene.root);
        list.SetPipelineState(&scene.program);
        list.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
        list.SetComputeRootShaderResourceView(1, desc.Inputs.Anonymous.InstanceDescs);
        list.SetComputeRootUnorderedAccessView(2, scene.moved.GetGPUVirtualAddress() + at);
        list.Dispatch(number.div_ceil(64), 1, 1);
    }
    let flags = desc.Inputs.Flags & !D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
    scene.tops.push(Top { to: desc.DestAccelerationStructureData, flags, count: number, at });
}

/// Before the left eye is drawn: the right one will be `delta` away. `None`: there is no right one.
pub fn left_eye(delta: Option<[f32; 3]>) {
    if let Some(scene) = scene().as_mut() {
        scene.delta = delta.filter(|_| settings().light && !FAILED.load(Ordering::Relaxed));
        scene.tops.clear();
    }
}

impl Scene {
    /// Builds all again, and waits for it. The card must have nothing to do.
    fn again(&mut self) -> Result<bool> {
        // SAFETY: descriptions and buffers that live until the card is done.
        unsafe {
            let from = self.moved.GetGPUVirtualAddress();
            let mut notes = Vec::with_capacity(self.tops.len());
            let mut bytes = 0;
            for top in &self.tops {
                let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
                self.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs(top, from), &mut info);
                notes.push(bytes);
                bytes += info.ScratchDataSizeInBytes.next_multiple_of(256);
            }
            if self.notes.as_ref().is_none_or(|n| n.1 < bytes) {
                self.notes = Some((buffer(&self.device, bytes * 2)?, bytes * 2));
            }
            let work = self.notes.as_ref().unwrap().0.GetGPUVirtualAddress();
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            // Not through our own hook: it waits for the lock that is held here.
            let original: Build = std::mem::transmute(BUILD.load(Ordering::Acquire));
            for (top, at) in self.tops.iter().zip(notes) {
                let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: top.to,
                    Inputs: inputs(top, from),
                    SourceAccelerationStructureData: 0,
                    ScratchAccelerationStructureData: work + at,
                };
                original(self.list.as_raw(), &desc, 0, std::ptr::null());
            }
            self.list.Close()?;
            let list = self.list.cast()?;
            screen::ours(|| self.queue.ExecuteCommandLists(&[Some(list)]));
            self.sent += 1;
            self.queue.Signal(&self.fence, self.sent)?;
            let until = Instant::now() + Duration::from_millis(500);
            while self.fence.GetCompletedValue() < self.sent {
                if Instant::now() >= until {
                    return Ok(false);
                }
                std::hint::spin_loop();
            }
            Ok(true)
        }
    }
}

/// Puts the title's note of the scene's nought back.
pub struct Centre(usize, [u8; 32]);

impl Drop for Centre {
    fn drop(&mut self) {
        // SAFETY: the title's own two numbers, on its render thread.
        unsafe { ((self.0 + CENTRE_CODE) as *mut [u8; 32]).write_unaligned(self.1) };
    }
}

/// Before the right eye is drawn: builds the scene around it, which is at `code` in the title's way of
/// writing places, `delta` away from `from`.
///
/// # Safety
/// On the title's render thread, with the title at `base`, while neither it nor the card works on a pass.
pub unsafe fn right_eye(base: usize, from: [f32; 3], delta: [f32; 3], code: [u8; 16]) -> Option<Centre> {
    static SAID: [AtomicBool; 3] = [const { AtomicBool::new(false) }; 3];
    let say = |i: usize, text: String| {
        if !SAID[i].swap(true, Ordering::Relaxed) {
            log(&text);
        }
    };
    let clock = Instant::now();
    let mut scene = scene();
    let scene = scene.as_mut().filter(|s| s.delta.is_some())?;
    if scene.tops.is_empty() {
        say(0, "rays: no scene was built for the left eye".into());
        return None;
    }
    // SAFETY: by the caller.
    let was = unsafe { ((base + CENTRE_CODE) as *const [u8; 32]).read_unaligned() };
    let number = |i: usize| f32::from_le_bytes(was[CENTRE - CENTRE_CODE + 4 * i..][..4].try_into().unwrap());
    let nought = [number(0), number(1), number(2)];
    if (0..3).any(|i| (nought[i] - from[i]).abs() > 0.005) {
        say(1, format!("rays: the scene is built around {nought:?}, not around the left eye at {from:?}: it stays"));
        return None;
    }
    match scene.again() {
        Ok(true) => {}
        other => {
            log(&format!("rays: the right eye's scene failed, both eyes share one from now on: {other:?}"));
            // (What the card may still use stays: only the flag changes.)
            FAILED.store(true, Ordering::Relaxed);
            return None;
        }
    }
    let counts: Vec<u32> = scene.tops.iter().map(|t| t.count).collect();
    say(2, format!("rays: the right eye has its own scene, {counts:?} instances"));
    let mut now = was;
    now[..16].copy_from_slice(&code);
    for i in 0..3 {
        now[CENTRE - CENTRE_CODE + 4 * i..][..4].copy_from_slice(&(nought[i] + delta[i]).to_le_bytes());
    }
    // SAFETY: by the caller.
    unsafe { ((base + CENTRE_CODE) as *mut [u8; 32]).write_unaligned(now) };
    SPENT.fetch_add(clock.elapsed().as_micros() as u32, Ordering::Relaxed);
    Some(Centre(base, was))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;

    /// A buffer the processor writes, or reads.
    unsafe fn near(device: &ID3D12Device5, kind: D3D12_HEAP_TYPE, bytes: &[u8]) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COPY_DEST };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes.len() as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        unsafe {
            let mut made: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
            let made = made.unwrap();
            let mut at = std::ptr::null_mut();
            made.Map(0, None, Some(&mut at)).unwrap();
            if kind == D3D12_HEAP_TYPE_UPLOAD {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), at as *mut u8, bytes.len());
            }
            made
        }
    }

    unsafe fn structures(device: &ID3D12Device5, bytes: u64) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let state = D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE;
        let mut made = None;
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap() };
        made.unwrap()
    }

    /// On the real card, if it traces rays: 100 instances of a triangle are built as the title does it.
    #[test]
    fn the_scene_is_built_again_around_the_right_eye() {
        // SAFETY: plain D3D12; everything lives until the card is done.
        unsafe {
            let mut device: Option<ID3D12Device5> = None;
            // `S3D_D3D12`: as in the card test. There each open list has a table of its own.
            if let Ok(folder) = std::env::var("S3D_D3D12") {
                let mut all: Option<ID3D12SDKConfiguration1> = None;
                D3D12GetInterface(&CLSID_D3D12SDKConfiguration, &mut all).unwrap();
                let folder = format!("{folder}\0");
                let factory: ID3D12DeviceFactory = all.unwrap().CreateDeviceFactory(620, windows::core::PCSTR(folder.as_ptr())).unwrap();
                factory.CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            } else if D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
                return;
            }
            let device = device.unwrap();
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
            let size = size_of_val(&options) as u32;
            device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut options).cast(), size).unwrap();
            if options.RaytracingTier.0 < D3D12_RAYTRACING_TIER_1_0.0 {
                return;
            }
            let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
            // Lists from before us are heard too, once they are opened again.
            let old = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE].map(|kind| {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
                let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, kind, &allocator, None).unwrap();
                (allocator, list)
            });
            install(&queue).unwrap();
            crate::interface::install(&queue).unwrap();
            for (allocator, list) in &old {
                list.Close().unwrap();
                list.Reset(allocator, None).unwrap();
                assert_eq!((*(list.as_raw() as *const *const usize)).add(SLOT).read_volatile(), build as *const () as usize);
            }

            let corners: Vec<u8> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.].iter().flat_map(|v| v.to_le_bytes()).collect();
            let corners = near(&device, D3D12_HEAP_TYPE_UPLOAD, &corners);
            let (one, all, work) = (structures(&device, 1 << 16), structures(&device, 1 << 20), buffer(&device, 1 << 20).unwrap());
            let mut instances = Vec::new();
            for i in 0..100 {
                let rows = [1.0, 0.0, 0.0, i as f32, 0.0, 1.0, 0.0, 20.0, 0.0, 0.0, 1.0, 30.0f32];
                rows.iter().for_each(|v| instances.extend(v.to_le_bytes()));
                instances.extend((0xff00_0000u32 | i).to_le_bytes());
                instances.extend(0u32.to_le_bytes());
                instances.extend(one.GetGPUVirtualAddress().to_le_bytes());
            }
            let given = near(&device, D3D12_HEAP_TYPE_UPLOAD, &instances);
            let geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        VertexCount: 3,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: corners.GetGPUVirtualAddress(), StrideInBytes: 12 },
                        ..Default::default()
                    },
                },
                ..Default::default()
            };
            let mut desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: one.GetGPUVirtualAddress(),
                Inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                    Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
                    NumDescs: 1,
                    Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &geometry },
                    ..Default::default()
                },
                ScratchAccelerationStructureData: work.GetGPUVirtualAddress(),
                ..Default::default()
            };
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList4 = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let run = |number| {
                list.Close().unwrap();
                queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
                queue.Signal(&fence, number).unwrap();
                fence.SetEventOnCompletion(number, Default::default()).unwrap();
                list.Reset(&allocator, None).unwrap();
            };
            let delta = [0.06, -0.01, 0.0];
            left_eye(Some(delta));
            screen::set_pass(Some(0));
            list.BuildRaytracingAccelerationStructure(&desc, None);
            run(1);
            desc.DestAccelerationStructureData = all.GetGPUVirtualAddress();
            desc.Inputs.Type = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL;
            desc.Inputs.Flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE;
            desc.Inputs.NumDescs = 100;
            desc.Inputs.Anonymous.InstanceDescs = given.GetGPUVirtualAddress();
            list.BuildRaytracingAccelerationStructure(&desc, None);
            run(2);
            // (The pass is still the left eye's when the scene is built again, as in the game.)

            // The title's note: the centre as a code, then as numbers.
            let from = [40.0f32, -7.0, 12.0];
            let mut note = [0u8; 32];
            (0..3).for_each(|i| note[16 + 4 * i..][..4].copy_from_slice(&from[i].to_le_bytes()));
            let before = note;
            let base = (note.as_mut_ptr() as usize).wrapping_sub(CENTRE_CODE);
            let read = |at: *const [u8; 32]| at.read_volatile();
            assert!(right_eye(base, [0.0; 3], delta, [7; 16]).is_none(), "a scene around another place stays");
            let centre = right_eye(base, from, delta, [7; 16]).expect("a scene of its own");
            let now = read(&raw const note);
            assert_eq!(now[..16], [7; 16]);
            assert_eq!(f32::from_le_bytes(now[16..20].try_into().unwrap()), 40.0 + 0.06);
            drop(centre);
            assert_eq!(read(&raw const note), before);
            screen::set_pass(None);

            let answer = near(&device, D3D12_HEAP_TYPE_READBACK, &vec![0; 6400]);
            list.CopyBufferRegion(&answer, 0, &scene().as_ref().unwrap().moved, 0, 6400);
            run(3);
            let mut at = std::ptr::null_mut();
            answer.Map(0, None, Some(&mut at)).unwrap();
            let got = std::slice::from_raw_parts(at as *const u8, 6400);
            for i in 0..100 {
                for (row, was) in [i as f32, 20.0, 30.0].into_iter().enumerate() {
                    let at = i * 64 + row * 16 + 12;
                    let v = f32::from_le_bytes(got[at..at + 4].try_into().unwrap());
                    assert!((v - (was - delta[row])).abs() < 1e-5, "{i} {row}: {v}");
                }
                assert_eq!(got[i * 64 + 48..][..16], instances[i * 64 + 48..][..16]);
            }
            device.GetDeviceRemovedReason().unwrap();
        }
    }
}
