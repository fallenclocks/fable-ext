//! Self-contained DX12 ImGui overlay renderer with SDR/HDR10/scRGB PSO support
//! and swapchain resize resource lifecycle hygiene.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Instant;

use fablex_bridge_api::{OverlayUiRegistry, UiDrawContext};
use imgui::{DrawCmd, DrawIdx, DrawVert, TextureId};
use windows::core::{s, w, Interface, PCSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, ID3DInclude, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D12SerializeRootSignature, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue,
    ID3D12DescriptorHeap, ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList,
    ID3D12PipelineState, ID3D12Resource, ID3D12RootSignature, D3D12_BLEND_DESC,
    D3D12_BLEND_INV_SRC_ALPHA, D3D12_BLEND_ONE, D3D12_BLEND_OP_ADD, D3D12_BLEND_SRC_ALPHA,
    D3D12_COLOR_WRITE_ENABLE_ALL, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMPARISON_FUNC_ALWAYS,
    D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CULL_MODE_NONE, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
    D3D12_DEPTH_STENCIL_DESC, D3D12_DESCRIPTOR_HEAP_DESC, D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
    D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_DESCRIPTOR_RANGE, D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
    D3D12_FENCE_FLAG_NONE, D3D12_FILL_MODE_SOLID, D3D12_FILTER_MIN_MAG_MIP_LINEAR,
    D3D12_GPU_DESCRIPTOR_HANDLE, D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_HEAP_FLAG_NONE,
    D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD,
    D3D12_INDEX_BUFFER_VIEW, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, D3D12_INPUT_ELEMENT_DESC,
    D3D12_INPUT_LAYOUT_DESC, D3D12_PIPELINE_STATE_FLAG_NONE, D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RANGE, D3D12_RASTERIZER_DESC,
    D3D12_RENDER_TARGET_BLEND_DESC, D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0,
    D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, D3D12_RESOURCE_BARRIER_FLAG_NONE,
    D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATES,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_GENERIC_READ,
    D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_PRESENT,
    D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_ROOT_CONSTANTS,
    D3D12_ROOT_DESCRIPTOR_TABLE, D3D12_ROOT_PARAMETER, D3D12_ROOT_PARAMETER_0,
    D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
    D3D12_ROOT_SIGNATURE_DESC, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    D3D12_SHADER_BYTECODE, D3D12_SHADER_RESOURCE_VIEW_DESC, D3D12_SHADER_RESOURCE_VIEW_DESC_0,
    D3D12_SHADER_VISIBILITY_PIXEL, D3D12_SHADER_VISIBILITY_VERTEX, D3D12_SRV_DIMENSION_TEXTURE2D,
    D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK, D3D12_STATIC_SAMPLER_DESC,
    D3D12_SUBRESOURCE_FOOTPRINT, D3D12_TEX2D_SRV, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    D3D12_TEXTURE_COPY_LOCATION, D3D12_TEXTURE_COPY_LOCATION_0,
    D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_VERTEX_BUFFER_VIEW,
    D3D12_VIEWPORT, D3D_ROOT_SIGNATURE_VERSION_1,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_TYPE, DXGI_FORMAT, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32G32_FLOAT,
    DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{IDXGISwapChain, IDXGISwapChain1, IDXGISwapChain3};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::dxgi_classify::{
    classify_swapchain, should_hook_command_queue_type, HdrColorMode, SwapchainColorSpaces,
};
use crate::recon::ReconLogger;
use crate::win32::input;

const IMGUI_HLSL_VS: &str = r"
cbuffer VertexConstantBuffer : register(b0)
{
    float4x4 ProjectionMatrix;
};
struct VS_INPUT
{
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
};
struct PS_INPUT
{
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
    float2 uv  : TEXCOORD0;
};
PS_INPUT main(VS_INPUT input)
{
    PS_INPUT output;
    output.pos = mul(ProjectionMatrix, float4(input.pos.xy, 0.f, 1.f));
    output.col = input.col;
    output.uv  = input.uv;
    return output;
}
";

const IMGUI_HLSL_PS_SDR: &str = r"
struct PS_INPUT
{
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
    float2 uv  : TEXCOORD0;
};
SamplerState sampler0 : register(s0);
Texture2D texture0 : register(t0);
float4 main(PS_INPUT input) : SV_Target
{
    return input.col * texture0.Sample(sampler0, input.uv);
}
";

const IMGUI_HLSL_PS_HDR10: &str = r"
struct PS_INPUT
{
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
    float2 uv  : TEXCOORD0;
};
SamplerState sampler0 : register(s0);
Texture2D texture0 : register(t0);
float3 srgb_to_linear(float3 c)
{
    return pow(saturate(c), 2.2);
}
float3 rec709_to_rec2020(float3 rgb)
{
    return float3(
        0.627404 * rgb.r + 0.329283 * rgb.g + 0.043313 * rgb.b,
        0.069097 * rgb.r + 0.919540 * rgb.g + 0.011362 * rgb.b,
        0.016391 * rgb.r + 0.088013 * rgb.g + 0.895595 * rgb.b
    );
}
float3 linear_to_pq(float3 L)
{
    float m1 = 2610.0 / 16384.0;
    float m2 = 2523.0 / 32.0;
    float c1 = 3424.0 / 4096.0;
    float c2 = 2413.0 / 128.0;
    float c3 = 2392.0 / 128.0;
    float3 Lm = pow(max(L, 0.0), m1);
    return pow((c1 + c2 * Lm) / (1.0 + c3 * Lm), m2);
}
float4 main(PS_INPUT input) : SV_Target
{
    float4 s = input.col * texture0.Sample(sampler0, input.uv);
    float3 lin2020 = rec709_to_rec2020(srgb_to_linear(s.rgb)) * (200.0 / 10000.0);
    return float4(linear_to_pq(lin2020), s.a);
}
";

const IMGUI_HLSL_PS_SCRGB: &str = r"
struct PS_INPUT
{
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
    float2 uv  : TEXCOORD0;
};
SamplerState sampler0 : register(s0);
Texture2D texture0 : register(t0);
float4 main(PS_INPUT input) : SV_Target
{
    float4 s = input.col * texture0.Sample(sampler0, input.uv);
    float3 lin = pow(saturate(s.rgb), 2.2) * (200.0 / 80.0);
    return float4(lin, s.a);
}
";

pub(crate) type OverlayUiPump = Arc<
    dyn Fn(&mut UiDrawContext) -> (Vec<String>, fablex_bridge_api::InputCaptureState) + Send + Sync,
>;

/// Longest a frame may wait for the GPU to release that frame's allocator before the
/// overlay skips drawing for the frame instead of stalling the game. Kept tiny: the
/// game's Present is blocked (with the overlay lock held) for the whole wait.
const FRAME_WAIT_MS: u32 = 2;
/// Longest `ResizeBuffers` / normal teardown waits for the overlay's in-flight work.
const IDLE_WAIT_MS: u32 = 2_000;
/// Consecutive skipped frames (about two seconds at 60 fps) after which the overlay
/// switches itself off. A GPU-bound game can skip a few frames without losing it.
const MAX_CONSECUTIVE_SKIPS: u32 = 120;
/// How many swapchain -> creation-queue bindings to remember.
const MAX_SWAPCHAIN_QUEUES: usize = 4;

/// Per-backbuffer resources: GPU work for frame N may still be in flight while frame
/// N+1 records, so allocators and upload buffers are never shared between frames.
struct FrameContext {
    alloc: ID3D12CommandAllocator,
    fence_value: u64,
    upload: FrameUploadBuffers,
}

struct FrameUploadBuffers {
    vtx_res: Option<ID3D12Resource>,
    vtx_capacity: usize,
    idx_res: Option<ID3D12Resource>,
    idx_capacity: usize,
}

struct OverlayRenderer {
    device: ID3D12Device,
    frames: Vec<FrameContext>,
    cmd_list: ID3D12GraphicsCommandList,
    rtv_heap: ID3D12DescriptorHeap,
    rtv_inc: u32,
    srv_heap: ID3D12DescriptorHeap,
    root_sig: ID3D12RootSignature,
    vs_blob: ID3DBlob,
    ps_sdr: ID3DBlob,
    ps_hdr10: ID3DBlob,
    ps_scrgb: ID3DBlob,
    /// By backbuffer format and color mode: a game can turn HDR on without a new format.
    psos: HashMap<(i32, HdrColorMode), ID3D12PipelineState>,
    font_tex: ID3D12Resource,
    /// Font atlas pixels in an upload buffer, copied into `font_tex` by the first frame's
    /// command list. Kept alive with the renderer (a few hundred KB) so the GPU copy can
    /// never outlive its source.
    font_upload: ID3D12Resource,
    font_upload_pitch: u32,
    font_size: (u32, u32),
    font_uploaded: bool,
    font_srv_gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    fence: ID3D12Fence,
    fence_event: HANDLE,
    fence_value: u64,
    backbuffers: Vec<ID3D12Resource>,
    rtv_handles: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    imgui_ctx: imgui::Context,
    swapchain_raw: usize,
    consecutive_skips: u32,
    /// What the last `draw_frame` did, for diagnostics.
    last_draw: &'static str,
    /// Interactive windows drawn by the last `draw_frame`.
    windows_drawn: usize,
    /// Pixels of window content outside the window's width in the last frame.
    cut_off: f32,
    /// Windows closed by the last `draw_frame` because their callback panicked.
    window_panics: Vec<(String, String)>,
    /// When the previous overlay frame was built (ImGui delta time).
    last_frame_at: Option<Instant>,
    /// How long `Drop` waits for in-flight work. Zero when giving up on a stuck GPU.
    teardown_wait_ms: u32,
    /// Effective UI scale factor applied to ImGui style and font atlas.
    ui_scale: f32,
}

// SAFETY: `OverlayRenderer` is exclusively accessed under `OVERLAY_STATE` Mutex.
unsafe impl Send for OverlayRenderer {}

impl Drop for OverlayRenderer {
    fn drop(&mut self) {
        // Let in-flight overlay work finish before anything it references is freed. If the
        // GPU still holds it after the bounded wait, leak every object the recorded work
        // can touch (allocators, command list, heaps, root signature, PSOs, font texture,
        // upload buffers, fence) and the fence event, which a pending
        // SetEventOnCompletion may still signal. Backbuffers are not leaked: they belong
        // to the swapchain, and ResizeBuffers needs every reference released.
        if !self.wait_fence(self.fence_value, self.teardown_wait_ms) {
            std::mem::forget(std::mem::take(&mut self.frames));
            std::mem::forget(std::mem::take(&mut self.psos));
            std::mem::forget(self.cmd_list.clone());
            std::mem::forget(self.rtv_heap.clone());
            std::mem::forget(self.srv_heap.clone());
            std::mem::forget(self.root_sig.clone());
            std::mem::forget(self.font_tex.clone());
            std::mem::forget(self.fence.clone());
            return;
        }
        if !self.fence_event.is_invalid() {
            let _ = unsafe { CloseHandle(self.fence_event) };
        }
    }
}

struct OverlayState {
    /// `(swapchain, queue it was created with)`, newest last. The overlay only ever
    /// submits on the queue that presents the swapchain it draws into.
    swapchain_queues: Vec<(usize, ID3D12CommandQueue)>,
    active_swapchain_raw: usize,
    current_format: u32,
    color_spaces: SwapchainColorSpaces,
    /// Format, color space and mode of the last overlay frame, to log each change once.
    logged_colors: Option<(i32, i32, HdrColorMode)>,
    current_hwnd: HWND,
    renderer: Option<OverlayRenderer>,
    ui_pump: Option<OverlayUiPump>,
    recon: Option<Arc<ReconLogger>>,
}

// SAFETY: `OverlayState` is strictly guarded by `Mutex`.
unsafe impl Send for OverlayState {}

/// Off by default until the overlay is verified on real hardware (AMD, frame generation).
static OVERLAY_ENABLED: AtomicBool = AtomicBool::new(false);
static OVERLAY_STATE: OnceLock<Mutex<OverlayState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<OverlayState> {
    OVERLAY_STATE.get_or_init(|| {
        Mutex::new(OverlayState {
            swapchain_queues: Vec::new(),
            active_swapchain_raw: 0,
            current_format: 0,
            color_spaces: SwapchainColorSpaces::new(),
            logged_colors: None,
            current_hwnd: HWND::default(),
            renderer: None,
            ui_pump: None,
            recon: None,
        })
    })
}

static FONT_CONFIG: Mutex<Option<crate::config::OverlayFontConfig>> = Mutex::new(None);
static UI_CONFIG: Mutex<Option<crate::config::OverlayUiConfig>> = Mutex::new(None);
static MODS_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Fonts the next renderer merges into its atlas (`[ui] fallback_fonts`, `fallback_font_path`).
pub(crate) fn set_font_config(cfg: crate::config::OverlayFontConfig) {
    *FONT_CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = Some(cfg);
}

fn font_config() -> crate::config::OverlayFontConfig {
    FONT_CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Scaling, font size, and layout persistence config for the next overlay renderer.
pub(crate) fn set_ui_config(cfg: crate::config::OverlayUiConfig) {
    *UI_CONFIG.lock().unwrap_or_else(|e| e.into_inner()) = Some(cfg);
}

fn ui_config() -> crate::config::OverlayUiConfig {
    UI_CONFIG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Active `FableExtMods/` directory (for persisting `_config/imgui.ini`).
pub(crate) fn set_mods_dir(dir: Option<PathBuf>) {
    *MODS_DIR.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

fn mods_dir() -> Option<PathBuf> {
    MODS_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Queries `GetDpiForWindow(hwnd)` dynamically from `user32.dll`, falling back to `96`.
fn query_window_dpi(hwnd: HWND) -> u32 {
    if hwnd.0.is_null() {
        return crate::overlay_layout::BASE_DPI;
    }
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;
    let Ok(user32) = (unsafe { GetModuleHandleW(w!("user32.dll")) }) else {
        return crate::overlay_layout::BASE_DPI;
    };
    let Some(proc) = (unsafe { GetProcAddress(user32, s!("GetDpiForWindow")) }) else {
        return crate::overlay_layout::BASE_DPI;
    };
    // SAFETY: `GetDpiForWindow` has signature `UINT WINAPI GetDpiForWindow(HWND)`.
    let func = unsafe {
        core::mem::transmute::<unsafe extern "system" fn() -> isize, GetDpiForWindowFn>(proc)
    };
    let dpi = unsafe { func(hwnd) };
    if dpi == 0 {
        crate::overlay_layout::BASE_DPI
    } else {
        dpi
    }
}

pub(crate) fn set_overlay_enabled(enabled: bool) {
    OVERLAY_ENABLED.store(enabled, Ordering::Release);
}

#[must_use]
pub(crate) fn is_overlay_enabled() -> bool {
    OVERLAY_ENABLED.load(Ordering::Acquire)
}

pub(crate) fn set_recon_logger(recon: Arc<ReconLogger>) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.recon = Some(recon);
}

static UI_REGISTRY: OnceLock<Mutex<Weak<OverlayUiRegistry>>> = OnceLock::new();

/// Registry whose interactive windows the overlay draws.
pub(crate) fn set_ui_registry(registry: &Arc<OverlayUiRegistry>) {
    let slot = UI_REGISTRY.get_or_init(|| Mutex::new(Weak::new()));
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(registry);
}

fn ui_registry() -> Option<Arc<OverlayUiRegistry>> {
    UI_REGISTRY
        .get()?
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
}

pub(crate) fn set_ui_pump(pump: OverlayUiPump) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.ui_pump = Some(pump);
}

pub(crate) fn observe_swapchain_created(
    raw_queue_or_device: *mut c_void,
    raw_swapchain: *mut c_void,
) {
    if !raw_queue_or_device.is_null() && !raw_swapchain.is_null() {
        // SAFETY: Borrow the `pDevice` argument of `CreateSwapChain*`; for D3D12 it is the
        // command queue that will present this swapchain.
        if let Some(unk) =
            unsafe { windows_core::IUnknown::from_raw_borrowed(&raw_queue_or_device) }
        {
            if let Ok(q) = unk.cast::<ID3D12CommandQueue>() {
                // SAFETY: Verify `DIRECT` queue type before binding.
                let desc = unsafe { q.GetDesc() };
                if should_hook_command_queue_type(desc.Type.0) {
                    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
                    let key = raw_swapchain as usize;
                    // A new swapchain at a recycled address must not reuse the old one's
                    // backbuffers and RTVs.
                    if guard
                        .renderer
                        .as_ref()
                        .is_some_and(|r| r.swapchain_raw == key)
                    {
                        guard.renderer = None;
                    }
                    guard.swapchain_queues.retain(|(sc, _)| *sc != key);
                    if guard.swapchain_queues.len() >= MAX_SWAPCHAIN_QUEUES {
                        guard.swapchain_queues.remove(0);
                    }
                    let q_raw = q.as_raw() as usize;
                    guard.swapchain_queues.push((key, q));
                    if let Some(ref recon) = guard.recon {
                        recon.record_dxgi(format!(
                            "overlay queue bound sc=0x{key:X} queue=0x{q_raw:X} (creation queue)"
                        ));
                    }
                }
            }
        }
    }
    if !raw_swapchain.is_null() {
        // SAFETY: Borrow created `IDXGISwapChain1` to record initial format and HWND.
        if let Some(sc1) = unsafe { IDXGISwapChain1::from_raw_borrowed(&raw_swapchain) } {
            let desc1 = unsafe { sc1.GetDesc1() }.ok();
            let hwnd = unsafe { sc1.GetHwnd() }.ok().unwrap_or_default();
            let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
            guard.active_swapchain_raw = raw_swapchain as usize;
            guard.color_spaces.on_created(raw_swapchain as usize);
            let cs = guard.color_spaces.get(raw_swapchain as usize);
            if let Some(d) = desc1 {
                guard.current_format = d.Format.0 as u32;
                if let Some(ref recon) = guard.recon {
                    recon.record_dxgi(format!(
                        "CreateSwapChainForHwnd format={} mode={:?} size={}x{}",
                        d.Format.0,
                        classify_swapchain(d.Format.0 as u32, cs),
                        d.Width,
                        d.Height
                    ));
                }
            }
            if !hwnd.0.is_null() {
                guard.current_hwnd = hwnd;
                drop(guard);
                input::attach_hwnd(hwnd);
            }
        }
    }
}

pub(crate) fn on_set_color_space1(raw_swapchain: *mut c_void, color_space: DXGI_COLOR_SPACE_TYPE) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.active_swapchain_raw = raw_swapchain as usize;
    let sc = guard.active_swapchain_raw;
    let cs = color_space.0;
    guard.color_spaces.on_set(sc, cs);
    let hwnd_raw = guard.current_hwnd.0 as usize;
    if let Some(ref recon) = guard.recon {
        recon.record_dxgi(format!(
            "SetColorSpace1 sc=0x{sc:X} hwnd=0x{hwnd_raw:X} colorspace={cs}"
        ));
    }
}

pub(crate) fn before_resize_buffers(raw_swapchain: *mut c_void, new_format: DXGI_FORMAT) {
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref mut renderer) = guard.renderer {
        if renderer.swapchain_raw == raw_swapchain as usize {
            // The only place the overlay waits for its own GPU work: backbuffer references
            // must be dropped before `ResizeBuffers`, and our last frame may still use them.
            let _ = renderer.wait_fence(renderer.fence_value, IDLE_WAIT_MS);
            renderer.release_backbuffers_for_resize();
        }
    }
    if let Some(ref recon) = guard.recon {
        recon.record_dxgi(format!(
            "ResizeBuffers releasing backbuffers target_format={} mode={:?}",
            new_format.0,
            classify_swapchain(
                new_format.0 as u32,
                guard.color_spaces.get(raw_swapchain as usize)
            )
        ));
    }
}

pub(crate) fn after_resize_buffers(raw_swapchain: *mut c_void) {
    let Some(sc) = (unsafe { IDXGISwapChain::from_raw_borrowed(&raw_swapchain) }) else {
        return;
    };
    let desc = unsafe { sc.GetDesc() }.ok();
    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    guard.active_swapchain_raw = raw_swapchain as usize;
    if let Some(d) = desc {
        guard.current_format = d.BufferDesc.Format.0 as u32;
        let sc = guard.active_swapchain_raw;
        let fmt = guard.current_format;
        let cs = guard.color_spaces.get(sc);
        if let Some(ref recon) = guard.recon {
            recon.record_dxgi(format!(
                "ResizeBuffers completed sc=0x{sc:X} format={fmt} cs={cs} mode={:?}",
                classify_swapchain(fmt, cs)
            ));
        }
    }
}

/// Last overlay outcome recorded to recon, so each change is logged once, not per frame.
static LAST_OVERLAY_OUTCOME: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Records why the overlay did (or did not) draw, once per change of outcome.
fn note_overlay_outcome(recon: Option<&Arc<ReconLogger>>, id: u8, detail: impl FnOnce() -> String) {
    if LAST_OVERLAY_OUTCOME.swap(id, Ordering::AcqRel) == id {
        return;
    }
    if let Some(recon) = recon {
        recon.record_dxgi(format!("overlay: {}", detail()));
    }
}

/// File name of the module that owns the swapchain's vtable (the game's DXGI, a
/// Streamline or frame-generation proxy, ...). Diagnostics only.
fn present_vtable_module(raw_swapchain: *mut c_void) -> String {
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    if raw_swapchain.is_null() {
        return "unknown".to_owned();
    }
    // SAFETY: A COM object starts with its vtable pointer.
    let vtbl = unsafe { *raw_swapchain.cast::<*const c_void>() };
    let mut hmod = windows::Win32::Foundation::HMODULE::default();
    // SAFETY: Looks up the module containing `vtbl` without touching its refcount.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            windows::core::PCWSTR(vtbl.cast()),
            &mut hmod,
        )
    };
    if ok.is_err() {
        return format!("unknown (vtbl {vtbl:p})");
    }
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is writable.
    let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
    let path = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned()
}

fn overlay_recon() -> Option<Arc<ReconLogger>> {
    state_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .recon
        .clone()
}

pub(crate) fn render_overlay_frame(raw_swapchain: *mut c_void) {
    if !is_overlay_enabled() {
        // Never leave the game's input held by a window nobody can see.
        if input::get_capture_state() != fablex_bridge_api::InputCaptureState::default() {
            input::release_capture_now();
        }
        input::set_plugins_can_read(false);
        return;
    }
    if raw_swapchain.is_null() {
        return;
    }

    // SAFETY: Borrow `IDXGISwapChain` across Present invocation.
    let Some(sc) = (unsafe { IDXGISwapChain::from_raw_borrowed(&raw_swapchain) }) else {
        return;
    };
    let Ok(sc3) = sc.cast::<IDXGISwapChain3>() else {
        note_overlay_outcome(overlay_recon().as_ref(), 1, || {
            "skipped: presented swapchain is not an IDXGISwapChain3".to_owned()
        });
        return;
    };
    let Ok(desc1) = (unsafe { sc3.GetDesc1() }) else {
        note_overlay_outcome(overlay_recon().as_ref(), 2, || {
            "skipped: GetDesc1 failed on the presented swapchain".to_owned()
        });
        return;
    };
    let hwnd = unsafe { sc3.GetHwnd() }.ok().unwrap_or_default();
    if !hwnd.0.is_null() {
        input::attach_hwnd(hwnd);
    }
    input::set_plugins_can_read(true);
    input::release_buttons_let_go_outside();

    let mut guard = state_lock().lock().unwrap_or_else(|e| e.into_inner());
    let swapchain_key = raw_swapchain as usize;
    let Some(queue) = guard
        .swapchain_queues
        .iter()
        .find(|(sc, _)| *sc == swapchain_key)
        .map(|(_, q)| q.clone())
    else {
        // Swapchain created before our hooks (or via an unhooked path): never guess a queue.
        let known: Vec<String> = guard
            .swapchain_queues
            .iter()
            .map(|(sc, _)| format!("0x{sc:X}"))
            .collect();
        note_overlay_outcome(guard.recon.as_ref(), 3, || {
            format!(
                "skipped: no creation queue for presented swapchain 0x{swapchain_key:X}; swapchains seen at creation: [{}]",
                known.join(", ")
            )
        });
        return;
    };
    let Ok(device) = (unsafe { sc3.GetDevice::<ID3D12Device>() }) else {
        note_overlay_outcome(guard.recon.as_ref(), 4, || {
            "skipped: presented swapchain has no ID3D12Device".to_owned()
        });
        return;
    };

    let format = desc1.Format;
    guard.active_swapchain_raw = swapchain_key;
    guard.current_format = format.0 as u32;
    if !hwnd.0.is_null() {
        guard.current_hwnd = hwnd;
    }

    let needs_recreate = guard
        .renderer
        .as_ref()
        .is_none_or(|r| r.device.as_raw() != device.as_raw() || r.swapchain_raw != swapchain_key);

    if needs_recreate {
        match OverlayRenderer::create(device, swapchain_key, hwnd) {
            Ok(r) => guard.renderer = Some(r),
            Err(e) => {
                guard.renderer = None;
                note_overlay_outcome(guard.recon.as_ref(), 5, || {
                    format!("renderer creation failed: {e}")
                });
            }
        }
    }

    static FRAME_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let frame_idx = FRAME_COUNTER.fetch_add(1, Ordering::Relaxed);
    let cs = guard.color_spaces.get(swapchain_key);
    let mode = classify_swapchain(format.0 as u32, cs);
    let colors = Some((format.0, cs, mode));
    if guard.logged_colors != colors {
        guard.logged_colors = colors;
        if let Some(ref recon) = guard.recon {
            recon.record_dxgi(format!(
                "overlay colors format={} colorspace={cs} mode={mode:?}",
                format.0
            ));
        }
    }
    let hdr_active = mode != HdrColorMode::Sdr8;
    let mut ctx = UiDrawContext {
        frame_index: frame_idx,
        viewport_width: desc1.Width.max(1),
        viewport_height: desc1.Height.max(1),
        hdr_active,
        commands: Vec::new(),
    };
    let (panel_titles, capture) = guard
        .ui_pump
        .as_ref()
        .map(|pump| pump(&mut ctx))
        .unwrap_or_default();
    input::publish_capture(capture);
    let registry = ui_registry();

    let mut give_up = false;
    let recon = guard.recon.clone();
    if let Some(ref mut renderer) = guard.renderer {
        let bb = renderer.ensure_backbuffers(&sc3, desc1.BufferCount);
        let drawn = renderer.draw_frame(
            &sc3,
            &queue,
            format,
            mode,
            hwnd,
            desc1.Width,
            desc1.Height,
            &panel_titles,
            &ctx.commands,
            registry.as_deref(),
            capture,
        );
        match (&bb, &drawn) {
            (Err(e), _) => note_overlay_outcome(recon.as_ref(), 6, || {
                format!("backbuffer setup failed: {e}")
            }),
            (Ok(()), Err(e)) => {
                note_overlay_outcome(recon.as_ref(), 7, || format!("draw failed: {e}"))
            }
            (Ok(()), Ok(())) => {
                let what = renderer.last_draw;
                if what == "submitted" {
                    crate::overlay_seen::note_frame(
                        [desc1.Width, desc1.Height],
                        hdr_active,
                        renderer.windows_drawn,
                        renderer.cut_off,
                        &ctx.commands,
                    );
                }
                if what == "submitted" && renderer.windows_drawn > 0 {
                    input::note_windows_drawn();
                }
                let id = match what {
                    "submitted" => 8,
                    "nothing to draw (no panel content)" => 9,
                    "backbuffer index out of range" => 10,
                    _ => 11,
                };
                let vtbl = present_vtable_module(raw_swapchain);
                note_overlay_outcome(recon.as_ref(), id, || {
                    format!(
                        "{what} on swapchain 0x{swapchain_key:X} format={} {}x{} buffers={} backbuffers={} present_vtable_module={vtbl}",
                        format.0,
                        desc1.Width,
                        desc1.Height,
                        desc1.BufferCount,
                        renderer.backbuffers.len()
                    )
                });
            }
        }
        for (id, msg) in std::mem::take(&mut renderer.window_panics) {
            tracing::warn!(window = %id, "overlay window closed: its draw callback panicked: {msg}");
            if let Some(ref recon) = recon {
                recon.record_dxgi(format!(
                    "overlay window '{id}' closed: its draw callback panicked: {msg}"
                ));
            }
        }
        give_up = renderer.consecutive_skips >= MAX_CONSECUTIVE_SKIPS;
    }
    if give_up {
        // The GPU keeps holding our previous frames: stop drawing rather than stall the game.
        set_overlay_enabled(false);
        if let Some(ref mut renderer) = guard.renderer {
            // The GPU is evidently stuck on our work: don't add a teardown stall on top.
            renderer.teardown_wait_ms = 0;
        }
        guard.renderer = None;
        input::release_capture_now();
        if let Some(ref recon) = guard.recon {
            recon.record_dxgi(format!(
                "overlay disabled: GPU did not release overlay frames {MAX_CONSECUTIVE_SKIPS} times in a row"
            ));
        }
    }
}

impl OverlayRenderer {
    fn create(
        device: ID3D12Device,
        swapchain_raw: usize,
        hwnd: HWND,
    ) -> windows_core::Result<Self> {
        let first_alloc: ID3D12CommandAllocator =
            unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }?;
        let cmd_alloc = &first_alloc;
        let cmd_list: ID3D12GraphicsCommandList = unsafe {
            device.CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                cmd_alloc,
                None::<&ID3D12PipelineState>,
            )
        }?;
        unsafe { cmd_list.Close() }?;

        let rtv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 8,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
        }?;
        let rtv_inc =
            unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) };

        let srv_heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
        }?;

        let root_sig = create_root_signature(&device)?;
        let vs_blob = compile_shader(IMGUI_HLSL_VS, s!("main"), s!("vs_5_0"))?;
        let ps_sdr = compile_shader(IMGUI_HLSL_PS_SDR, s!("main"), s!("ps_5_0"))?;
        let ps_hdr10 = compile_shader(IMGUI_HLSL_PS_HDR10, s!("main"), s!("ps_5_0"))?;
        let ps_scrgb = compile_shader(IMGUI_HLSL_PS_SCRGB, s!("main"), s!("ps_5_0"))?;

        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
        let fence_event = unsafe { CreateEventW(None, false, false, None) }?;

        let ui_cfg = ui_config();
        let dpi = query_window_dpi(hwnd);
        let ui_scale = crate::overlay_layout::resolve_ui_scale(&ui_cfg, dpi);
        let font_px = crate::overlay_layout::resolve_font_pixels(&ui_cfg, ui_scale);

        let mut imgui_ctx = imgui::Context::create();
        let ini_path = if ui_cfg.persist_layout {
            mods_dir().and_then(|dir| {
                let cfg_dir = dir.join("_config");
                std::fs::create_dir_all(&cfg_dir).ok()?;
                Some(cfg_dir.join("imgui.ini"))
            })
        } else {
            None
        };
        imgui_ctx.set_ini_filename(ini_path);
        imgui_ctx.io_mut().config_flags |=
            imgui::ConfigFlags::NAV_ENABLE_KEYBOARD | imgui::ConfigFlags::NAV_ENABLE_GAMEPAD;
        imgui_ctx.style_mut().scale_all_sizes(ui_scale);
        // Non-Latin text (mod names, settings) needs glyphs the built-in font lacks.
        let font_plan = crate::overlay_fonts::plan_fallback_fonts(&font_config());
        let font_report =
            crate::overlay_fonts::build_font_atlas_scaled(&mut imgui_ctx, &font_plan, font_px);
        for (path, reason) in &font_report.failed {
            tracing::warn!("overlay font {} not loaded: {reason}", path.display());
        }
        tracing::info!(
            "overlay fonts: dpi={dpi} scale={ui_scale:.2} font_px={font_px:.1} fallback={} {:?}",
            font_report.loaded.len(),
            font_report.loaded
        );
        imgui_ctx.set_clipboard_backend(super::clipboard::Win32Clipboard);
        // The font atlas also holds the white texel ImGui samples for solid fills, so
        // without it every window and every glyph is fully transparent.
        let (font_w, font_h, font_upload, font_upload_pitch) = {
            let font_tex_data = imgui_ctx.fonts().build_rgba32_texture();
            let w = font_tex_data.width.max(1);
            let h = font_tex_data.height.max(1);
            let row_bytes = w as usize * 4;
            let pitch = row_bytes.div_ceil(256) * 256;
            let upload = create_upload_buffer(&device, (pitch * h as usize) as u64)?;
            let mut dst: *mut c_void = core::ptr::null_mut();
            let none_read = D3D12_RANGE { Begin: 0, End: 0 };
            unsafe { upload.Map(0, Some(&none_read), Some(&mut dst)) }?;
            let src = font_tex_data.data;
            for row in 0..h as usize {
                let from = row * row_bytes;
                let len = row_bytes.min(src.len().saturating_sub(from));
                // SAFETY: `dst` maps `pitch * h` bytes; each row writes at most `row_bytes`
                // (<= pitch) bytes at `row * pitch`.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        src.as_ptr().add(from),
                        dst.cast::<u8>().add(row * pitch),
                        len,
                    );
                }
            }
            unsafe { upload.Unmap(0, None) };
            (w, h, upload, pitch as u32)
        };
        let font_srv_cpu = unsafe { srv_heap.GetCPUDescriptorHandleForHeapStart() };
        let font_srv_gpu = unsafe { srv_heap.GetGPUDescriptorHandleForHeapStart() };
        let font_tex = create_default_texture2d(&device, font_w, font_h, font_srv_cpu)?;
        imgui_ctx.fonts().tex_id = TextureId::from(font_srv_gpu.ptr as usize);

        Ok(Self {
            device,
            frames: vec![FrameContext {
                alloc: first_alloc,
                fence_value: 0,
                upload: FrameUploadBuffers {
                    vtx_res: None,
                    vtx_capacity: 0,
                    idx_res: None,
                    idx_capacity: 0,
                },
            }],
            cmd_list,
            rtv_heap,
            rtv_inc,
            srv_heap,
            root_sig,
            vs_blob,
            ps_sdr,
            ps_hdr10,
            ps_scrgb,
            psos: HashMap::new(),
            font_tex,
            font_upload,
            font_upload_pitch,
            font_size: (font_w, font_h),
            font_uploaded: false,
            font_srv_gpu,
            fence,
            fence_event,
            fence_value: 0,
            backbuffers: Vec::new(),
            rtv_handles: Vec::new(),
            imgui_ctx,
            swapchain_raw,
            consecutive_skips: 0,
            last_draw: "none",
            windows_drawn: 0,
            cut_off: 0.0,
            window_panics: Vec::new(),
            last_frame_at: None,
            teardown_wait_ms: IDLE_WAIT_MS,
            ui_scale,
        })
    }

    fn release_backbuffers_for_resize(&mut self) {
        self.backbuffers.clear();
        self.rtv_handles.clear();
    }

    /// Waits (bounded) until the overlay fence reaches `value`. Returns `true` when the
    /// GPU is done with that work. Never waits on the game's own work.
    fn wait_fence(&self, value: u64, timeout_ms: u32) -> bool {
        wait_fence(&self.fence, self.fence_event, value, timeout_ms)
    }

    fn ensure_frames(&mut self, count: usize) -> windows_core::Result<()> {
        while self.frames.len() < count {
            let alloc: ID3D12CommandAllocator = unsafe {
                self.device
                    .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            }?;
            self.frames.push(FrameContext {
                alloc,
                fence_value: 0,
                upload: FrameUploadBuffers {
                    vtx_res: None,
                    vtx_capacity: 0,
                    idx_res: None,
                    idx_capacity: 0,
                },
            });
        }
        Ok(())
    }

    fn ensure_backbuffers(
        &mut self,
        sc3: &IDXGISwapChain3,
        buffer_count: u32,
    ) -> windows_core::Result<()> {
        let count = (buffer_count as usize).clamp(1, 8);
        self.ensure_frames(count)?;
        if self.backbuffers.len() == count {
            return Ok(());
        }
        self.backbuffers.clear();
        self.rtv_handles.clear();
        let base_rtv = unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() };
        for i in 0..count {
            let bb: ID3D12Resource = unsafe { sc3.GetBuffer(i as u32) }?;
            let rtv = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base_rtv.ptr + i * (self.rtv_inc as usize),
            };
            unsafe { self.device.CreateRenderTargetView(&bb, None, rtv) };
            self.backbuffers.push(bb);
            self.rtv_handles.push(rtv);
        }
        Ok(())
    }

    fn ensure_pso(
        &mut self,
        format: DXGI_FORMAT,
        mode: HdrColorMode,
    ) -> windows_core::Result<ID3D12PipelineState> {
        if let Some(pso) = self.psos.get(&(format.0, mode)) {
            return Ok(pso.clone());
        }
        let ps_blob = match mode {
            HdrColorMode::Sdr8 => &self.ps_sdr,
            HdrColorMode::Hdr10 => &self.ps_hdr10,
            HdrColorMode::ScRgb16 => &self.ps_scrgb,
        };
        let input_elements = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 8,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                InputSlot: 0,
                AlignedByteOffset: 16,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];

        let rt_blend = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };

        let mut blend = D3D12_BLEND_DESC::default();
        blend.RenderTarget[0] = rt_blend;

        let raster = D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: D3D12_CULL_MODE_NONE,
            DepthClipEnable: true.into(),
            ..Default::default()
        };

        let mut pso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            // SAFETY: Non-owning reference wrapped in ManuallyDrop; `self.root_sig` remains alive.
            pRootSignature: ManuallyDrop::new(Some(unsafe {
                ID3D12RootSignature::from_raw(self.root_sig.as_raw())
            })),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { self.vs_blob.GetBufferPointer() },
                BytecodeLength: unsafe { self.vs_blob.GetBufferSize() },
            },
            PS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: unsafe { ps_blob.GetBufferPointer() },
                BytecodeLength: unsafe { ps_blob.GetBufferSize() },
            },
            BlendState: blend,
            SampleMask: u32::MAX,
            RasterizerState: raster,
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC::default(),
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: input_elements.as_ptr(),
                NumElements: input_elements.len() as u32,
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: D3D12_PIPELINE_STATE_FLAG_NONE,
            ..Default::default()
        };
        pso_desc.RTVFormats[0] = format;

        let pso: ID3D12PipelineState =
            unsafe { self.device.CreateGraphicsPipelineState(&pso_desc) }?;
        self.psos.insert((format.0, mode), pso.clone());
        Ok(pso)
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_frame(
        &mut self,
        sc3: &IDXGISwapChain3,
        queue: &ID3D12CommandQueue,
        format: DXGI_FORMAT,
        mode: HdrColorMode,
        hwnd: HWND,
        width: u32,
        height: u32,
        panel_titles: &[String],
        commands: &[String],
        registry: Option<&OverlayUiRegistry>,
        capture: fablex_bridge_api::InputCaptureState,
    ) -> windows_core::Result<()> {
        let mut rect = RECT::default();
        if !hwnd.0.is_null() {
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
        }
        if let Some(reg) = registry {
            reg.plugin_input().set_client_size(
                (rect.right - rect.left).max(0) as u32,
                (rect.bottom - rect.top).max(0) as u32,
            );
        }
        let disp_w = (rect.right - rect.left).max(width.max(1) as i32) as f32;
        let disp_h = (rect.bottom - rect.top).max(height.max(1) as i32) as f32;

        {
            input::poll_gamepad_for_overlay();
            let now = Instant::now();
            let dt = self
                .last_frame_at
                .map_or(1.0 / 60.0, |t| now.duration_since(t).as_secs_f32())
                .clamp(1.0 / 1000.0, 0.25);
            self.last_frame_at = Some(now);
            let io = self.imgui_ctx.io_mut();
            io.display_size = [disp_w, disp_h];
            io.delta_time = dt;
            crate::overlay_imgui::begin_frame_input(
                io,
                capture.keyboard || capture.mouse || capture.gamepad,
                capture.mouse && registry.is_none_or(OverlayUiRegistry::wants_cursor),
            );
        }

        let ui = self.imgui_ctx.new_frame();
        if !commands.is_empty() {
            crate::overlay_imgui::draw_panels(ui, panel_titles, commands, self.ui_scale);
        }
        self.windows_drawn = 0;
        self.cut_off = 0.0;
        if let Some(reg) = registry {
            let drawn = crate::overlay_imgui::draw_windows_scaled(ui, reg, self.ui_scale);
            self.windows_drawn = drawn.drawn - drawn.panicked.len();
            self.window_panics = drawn.panicked;
            self.cut_off = drawn.cut_off;
        }
        let pso = self.ensure_pso(format, mode)?;
        let draw_data = self.imgui_ctx.render();

        let total_vtx = draw_data.total_vtx_count.max(0) as usize;
        let total_idx = draw_data.total_idx_count.max(0) as usize;
        if total_vtx == 0 || total_idx == 0 {
            self.last_draw = "nothing to draw (no panel content)";
            return Ok(());
        }

        let bb_idx = (unsafe { sc3.GetCurrentBackBufferIndex() }) as usize;
        if bb_idx >= self.backbuffers.len() || bb_idx >= self.frames.len() {
            self.last_draw = "backbuffer index out of range";
            return Ok(());
        }
        // Reuse this backbuffer's allocator and upload buffers only once the GPU has
        // finished the overlay work recorded for it last time. Normally that completed
        // long ago (the swapchain throttles the game); if not, skip this frame's overlay
        // rather than stall the game thread.
        if !wait_fence(
            &self.fence,
            self.fence_event,
            self.frames[bb_idx].fence_value,
            FRAME_WAIT_MS,
        ) {
            self.consecutive_skips += 1;
            self.last_draw = "skipped: GPU still busy with the previous overlay frame";
            return Ok(());
        }
        self.consecutive_skips = 0;

        // Upload vertex and index data into this frame's host-visible upload buffers.
        let device = self.device.clone();
        let upload = &mut self.frames[bb_idx].upload;
        let vtx_needed = total_vtx.max(4096);
        let idx_needed = total_idx.max(8192);
        if upload.vtx_capacity < vtx_needed || upload.vtx_res.is_none() {
            upload.vtx_res = Some(create_upload_buffer(
                &device,
                (vtx_needed * core::mem::size_of::<DrawVert>()) as u64,
            )?);
            upload.vtx_capacity = vtx_needed;
        }
        if upload.idx_capacity < idx_needed || upload.idx_res.is_none() {
            upload.idx_res = Some(create_upload_buffer(
                &device,
                (idx_needed * core::mem::size_of::<DrawIdx>()) as u64,
            )?);
            upload.idx_capacity = idx_needed;
        }

        let vtx_res = upload.vtx_res.as_ref().expect("vtx buffer exists").clone();
        let idx_res = upload.idx_res.as_ref().expect("idx buffer exists").clone();
        let range = D3D12_RANGE { Begin: 0, End: 0 };
        let mut vtx_ptr: *mut c_void = core::ptr::null_mut();
        let mut idx_ptr: *mut c_void = core::ptr::null_mut();
        unsafe {
            vtx_res.Map(0, Some(&range), Some(&mut vtx_ptr))?;
            idx_res.Map(0, Some(&range), Some(&mut idx_ptr))?;
        }
        let mut vtx_dst = vtx_ptr.cast::<DrawVert>();
        let mut idx_dst = idx_ptr.cast::<DrawIdx>();
        for list in draw_data.draw_lists() {
            let vbuf = list.vtx_buffer();
            let ibuf = list.idx_buffer();
            unsafe {
                core::ptr::copy_nonoverlapping(vbuf.as_ptr(), vtx_dst, vbuf.len());
                core::ptr::copy_nonoverlapping(ibuf.as_ptr(), idx_dst, ibuf.len());
                vtx_dst = vtx_dst.add(vbuf.len());
                idx_dst = idx_dst.add(ibuf.len());
            }
        }
        unsafe {
            vtx_res.Unmap(0, None);
            idx_res.Unmap(0, None);
        }

        let backbuffer = self.backbuffers[bb_idx].clone();
        let rtv = self.rtv_handles[bb_idx];

        unsafe {
            self.frames[bb_idx].alloc.Reset()?;
            self.cmd_list
                .Reset(&self.frames[bb_idx].alloc, Some(&pso))?;
        }
        if !self.font_uploaded {
            record_font_upload(
                &self.cmd_list,
                &self.font_tex,
                &self.font_upload,
                self.font_upload_pitch,
                self.font_size,
            );
            self.font_uploaded = true;
        }

        // Transition backbuffer PRESENT -> RENDER_TARGET (non-owning ManuallyDrop ref).
        let to_rt = transition_barrier(
            &backbuffer,
            D3D12_RESOURCE_STATE_PRESENT,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        );
        unsafe { self.cmd_list.ResourceBarrier(&[to_rt]) };

        let l = draw_data.display_pos[0];
        let r = draw_data.display_pos[0] + draw_data.display_size[0];
        let t = draw_data.display_pos[1];
        let b = draw_data.display_pos[1] + draw_data.display_size[1];
        let ortho: [f32; 16] = [
            2.0 / (r - l).max(1.0),
            0.0,
            0.0,
            0.0,
            0.0,
            2.0 / (t - b).min(-1.0),
            0.0,
            0.0,
            0.0,
            0.0,
            0.5,
            0.0,
            (r + l) / (l - r).min(-1.0),
            (t + b) / (b - t).max(1.0),
            0.5,
            1.0,
        ];

        let vp = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: disp_w,
            Height: disp_h,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let vbv = D3D12_VERTEX_BUFFER_VIEW {
            BufferLocation: unsafe { vtx_res.GetGPUVirtualAddress() },
            SizeInBytes: (total_vtx * core::mem::size_of::<DrawVert>()) as u32,
            StrideInBytes: core::mem::size_of::<DrawVert>() as u32,
        };
        let ibv = D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: unsafe { idx_res.GetGPUVirtualAddress() },
            SizeInBytes: (total_idx * core::mem::size_of::<DrawIdx>()) as u32,
            Format: DXGI_FORMAT_R16_UINT,
        };

        unsafe {
            self.cmd_list.OMSetRenderTargets(1, Some(&rtv), false, None);
            self.cmd_list
                .SetDescriptorHeaps(&[Some(self.srv_heap.clone())]);
            self.cmd_list.SetGraphicsRootSignature(&self.root_sig);
            self.cmd_list
                .SetGraphicsRoot32BitConstants(0, 16, ortho.as_ptr().cast(), 0);
            self.cmd_list.RSSetViewports(&[vp]);
            self.cmd_list.IASetVertexBuffers(0, Some(&[vbv]));
            self.cmd_list.IASetIndexBuffer(Some(&ibv));
            self.cmd_list
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        }

        let mut global_vtx_offset = 0u32;
        let mut global_idx_offset = 0u32;
        for list in draw_data.draw_lists() {
            for cmd in list.commands() {
                if let DrawCmd::Elements { count, cmd_params } = cmd {
                    let clip = RECT {
                        left: (cmd_params.clip_rect[0] - l) as i32,
                        top: (cmd_params.clip_rect[1] - t) as i32,
                        right: (cmd_params.clip_rect[2] - l) as i32,
                        bottom: (cmd_params.clip_rect[3] - t) as i32,
                    };
                    if clip.right > clip.left && clip.bottom > clip.top {
                        unsafe {
                            self.cmd_list.RSSetScissorRects(&[clip]);
                            self.cmd_list
                                .SetGraphicsRootDescriptorTable(1, self.font_srv_gpu);
                            self.cmd_list.DrawIndexedInstanced(
                                count as u32,
                                1,
                                (cmd_params.idx_offset as u32).saturating_add(global_idx_offset),
                                (cmd_params.vtx_offset as i32)
                                    .saturating_add(global_vtx_offset as i32),
                                0,
                            );
                        }
                    }
                }
            }
            global_idx_offset = global_idx_offset.saturating_add(list.idx_buffer().len() as u32);
            global_vtx_offset = global_vtx_offset.saturating_add(list.vtx_buffer().len() as u32);
        }

        let to_present = transition_barrier(
            &backbuffer,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_PRESENT,
        );
        unsafe {
            self.cmd_list.ResourceBarrier(&[to_present]);
            self.cmd_list.Close()?;
        }

        let list_base: ID3D12CommandList = self.cmd_list.cast()?;
        unsafe { queue.ExecuteCommandLists(&[Some(list_base)]) };
        // Signal only; never wait here. The next use of this frame's resources checks it.
        self.fence_value = self.fence_value.saturating_add(1);
        unsafe { queue.Signal(&self.fence, self.fence_value) }?;
        self.frames[bb_idx].fence_value = self.fence_value;
        let _ = &self.font_tex;
        self.last_draw = "submitted";
        Ok(())
    }
}

/// Bounded wait for `fence` to reach `value`; `true` once the GPU got there.
fn wait_fence(fence: &ID3D12Fence, event: HANDLE, value: u64, timeout_ms: u32) -> bool {
    if value == 0 || unsafe { fence.GetCompletedValue() } >= value {
        return true;
    }
    // A completion registered by an earlier, timed-out wait may have signalled the event
    // since; clear it so it cannot satisfy this wait.
    let _ = unsafe { ResetEvent(event) };
    if unsafe { fence.SetEventOnCompletion(value, event) }.is_err() {
        return false;
    }
    let _ = unsafe { WaitForSingleObject(event, timeout_ms) };
    // Trust the fence, not the event.
    (unsafe { fence.GetCompletedValue() }) >= value
}

/// Records the font atlas copy (upload buffer -> texture) on the open command list.
fn record_font_upload(
    cmd_list: &ID3D12GraphicsCommandList,
    font_tex: &ID3D12Resource,
    font_upload: &ID3D12Resource,
    pitch: u32,
    (w, h): (u32, u32),
) {
    let to_copy = transition_barrier(
        font_tex,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    let dst = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: Non-owning borrow; the renderer keeps `font_tex` alive past the recorded copy.
        pResource: ManuallyDrop::new(Some(unsafe { ID3D12Resource::from_raw(font_tex.as_raw()) })),
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let src = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: Non-owning borrow; the renderer keeps `font_upload` alive.
        pResource: ManuallyDrop::new(Some(unsafe {
            ID3D12Resource::from_raw(font_upload.as_raw())
        })),
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: w,
                    Height: h,
                    Depth: 1,
                    RowPitch: pitch,
                },
            },
        },
    };
    let to_srv = transition_barrier(
        font_tex,
        D3D12_RESOURCE_STATE_COPY_DEST,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
    );
    unsafe {
        cmd_list.ResourceBarrier(&[to_copy]);
        cmd_list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        cmd_list.ResourceBarrier(&[to_srv]);
    }
}

fn transition_barrier(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    // SAFETY: Non-owning borrow wrapped in ManuallyDrop; caller holds `resource` alive.
    let borrowed = ManuallyDrop::new(Some(unsafe { ID3D12Resource::from_raw(resource.as_raw()) }));
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: borrowed,
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn compile_shader(src: &str, entry: PCSTR, target: PCSTR) -> windows_core::Result<ID3DBlob> {
    let mut blob = None;
    let mut err_blob = None;
    let res = unsafe {
        D3DCompile(
            src.as_ptr().cast(),
            src.len(),
            s!("fablex_imgui.hlsl"),
            None,
            None::<&ID3DInclude>,
            entry,
            target,
            0,
            0,
            &mut blob,
            Some(&mut err_blob),
        )
    };
    res?;
    Ok(blob.expect("D3DCompile succeeded with empty blob"))
}

fn create_root_signature(device: &ID3D12Device) -> windows_core::Result<ID3D12RootSignature> {
    let srv_range = D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    };

    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: 16,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_VERTEX,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: 1,
                    pDescriptorRanges: &srv_range,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        },
    ];

    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 0,
        ComparisonFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
        MinLOD: 0.0,
        MaxLOD: 0.0,
        ShaderRegister: 0,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };

    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &sampler,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };

    let mut sig_blob = None;
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut sig_blob, None)
    }?;
    let blob = sig_blob.expect("root sig serialized");
    let slice = unsafe {
        core::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    unsafe { device.CreateRootSignature(0, slice) }
}

fn create_upload_buffer(device: &ID3D12Device, size: u64) -> windows_core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT::default(),
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut res = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut res,
        )?;
    }
    Ok(res.expect("upload resource created"))
}

fn create_default_texture2d(
    device: &ID3D12Device,
    width: u32,
    height: u32,
    srv_cpu: D3D12_CPU_DESCRIPTOR_HANDLE,
) -> windows_core::Result<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Alignment: 0,
        Width: width as u64,
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut res: Option<ID3D12Resource> = None;
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            None,
            &mut res,
        )?;
    }
    let tex = res.expect("font texture created");
    let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: 1,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    };
    unsafe { device.CreateShaderResourceView(&tex, Some(&srv_desc), srv_cpu) };
    Ok(tex)
}
