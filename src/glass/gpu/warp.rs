//! The one-shot glass warp on the private device: upload the crop, blur it
//! horizontally and vertically, refract it, and read the result back.
//!
//! Every pass is a compute dispatch, one thread per pixel: the warp owns no
//! swap chain and D3D11 has no fixed-function vertex stage, so a typed UAV
//! store is the shortest route from shader to texture. Pass order is fixed:
//! `BlurH` reads the uploaded crop into the first blur target, `BlurV` reads
//! that into the second, and `Refract` reads the second. `Refract` never
//! samples the raw crop, so the edge bands bend blurred content exactly like
//! [`crate::glass::optics::warp`] does.
//!
//! The textures are cached per crop size behind one mutex; the pipeline is
//! cached once per process beside them, because the shaders read the crop size
//! from the constant buffer and serve every size. The immediate context is
//! locked for the whole upload, dispatch, and readback, so no two callers can
//! interleave a frame on the shared device.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    ID3D11ComputeShader, ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11UnorderedAccessView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
};

use super::shader::GlassParams;
use super::{Device, GlassGpu};
use crate::glass::optics::{self, Shell};

/// Which path one warp takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WarpBackend {
    /// The private Direct3D device, with the CPU oracle behind it.
    Gpu,
    /// The CPU oracle only, which is how the tests force the fallback.
    #[allow(dead_code, reason = "only the tests construct `Cpu`; the app path uses `Gpu`")]
    Cpu,
}

/// Warps one crop on `backend` and returns the tight result.
///
/// The arguments are [`optics::warp`]'s, in its order. [`WarpBackend::Gpu`]
/// tries [`warp_rgba`] first and falls back to the oracle when the device
/// cannot answer — no device, an unusable size, or a latched removal — so a
/// GPU that cannot help never costs the caller a frame. [`WarpBackend::Cpu`]
/// is the oracle alone, which is what makes the fallback testable without a
/// card. A bad crop bytes out only when the oracle also refuses it.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the argument list is `optics::warp`'s, in its order, plus the backend"
)]
pub(crate) fn warp_with(
    src: &[u8],
    width: usize,
    height: usize,
    shell: Shell,
    image_scale: f32,
    page: (f32, f32),
    blur_sigma: f32,
    backend: WarpBackend,
) -> Option<Vec<u8>> {
    let cpu = || optics::warp(src, width, height, shell, image_scale, page, blur_sigma);
    match backend {
        WarpBackend::Gpu => {
            warp_rgba(src, width, height, shell, image_scale, page, blur_sigma).or_else(cpu)
        }
        WarpBackend::Cpu => cpu(),
    }
}

/// Threads per group along x and y, matching `[numthreads(8, 8, 1)]`.
const GROUP: usize = 8;

/// The five textures one crop size needs.
///
/// `src` is the uploaded crop, `blur_a` and `blur_b` ping-pong the two blur
/// halves, `out` holds the refracted result, and `staging` is the CPU-readable
/// mirror the frame is copied into. The pipeline these are dispatched through
/// is size-independent, so [`Slot`] owns none of it: [`PIPELINE`] does.
struct Slot {
    width: usize,
    height: usize,
    src: ID3D11Texture2D,
    #[allow(dead_code, reason = "owns the texture behind `a_srv`/`a_uav`")]
    blur_a: ID3D11Texture2D,
    #[allow(dead_code, reason = "owns the texture behind `b_srv`/`b_uav`")]
    blur_b: ID3D11Texture2D,
    #[allow(dead_code, reason = "owns the texture behind `out_uav`")]
    out: ID3D11Texture2D,
    #[allow(dead_code, reason = "owns the texture the readback maps")]
    staging: ID3D11Texture2D,
    src_srv: ID3D11ShaderResourceView,
    a_srv: ID3D11ShaderResourceView,
    b_srv: ID3D11ShaderResourceView,
    a_uav: ID3D11UnorderedAccessView,
    b_uav: ID3D11UnorderedAccessView,
    out_uav: ID3D11UnorderedAccessView,
}

/// The single cached crop size.
///
/// A frame at a new size replaces the slot rather than keeping a pool: the
/// glass crop is one per frame, so two sizes alive at once would only waste
/// video memory.
static SLOT: Mutex<Option<Slot>> = Mutex::new(None);

/// The process-wide pipeline: three compute shaders, the sampler, and the
/// constant buffer.
///
/// None of it depends on the crop size �� the shaders read `src_size` from the
/// constant buffer and every dispatch covers `div_ceil` groups �� so a frame at
/// a new size replaces the textures and keeps the pipeline. It is cached for
/// the process rather than dropped with a slot because the one device it was
/// built on is itself never recreated: once the device is gone the loss is
/// latched and no caller reaches the pipeline again.
static PIPELINE: OnceLock<GlassGpu> = OnceLock::new();

/// The pipeline, built on first use.
///
/// A failed build is not cached: the next frame retries instead of condemning
/// the GPU for what may be a transient allocation failure. When the build
/// fails because the device is gone, [`warp_rgba`] latches that through
/// [`device_is_gone`] on this path as well as on the texture path, and later
/// frames return before any creation call.
fn pipeline(device: &Device) -> Option<&'static GlassGpu> {
    if let Some(gpu) = PIPELINE.get() {
        return Some(gpu);
    }
    let built = GlassGpu::new(device).ok()?;
    Some(PIPELINE.get_or_init(|| built))
}

/// Whether Direct3D reports the process-wide device as gone, latching the loss
/// when the reason is a removal.
///
/// A healthy device returns `S_OK`. Only a removal, reset, or hang means every
/// handle built on the device is dead; any other failure is reported to the
/// caller without condemning the device for the rest of the process. A latched
/// loss is checked in [`warp_rgba`] before any creation call, so a device that
/// died before its first frame cannot be retried every frame.
fn device_is_gone(device: &Device) -> bool {
    // SAFETY: the device handle is live; the call reads a cached status.
    let Err(error) = (unsafe { device.device().GetDeviceRemovedReason() }) else {
        return false;
    };
    let code = error.code();
    let removed = code == DXGI_ERROR_DEVICE_REMOVED
        || code == DXGI_ERROR_DEVICE_HUNG
        || code == DXGI_ERROR_DEVICE_RESET;
    if removed {
        DEVICE_REMOVED.store(true, Ordering::Relaxed);
    }
    removed
}


/// Set once Direct3D reports the process-wide device as removed.
///
/// A removed device cannot be brought back: `Device::get()` caches its handle in
/// a `OnceLock` and hands out the same dead object for the rest of the process.
/// Rebuilding the pipeline against it would fail on every frame and cost a
/// device call per frame to find out, so the loss is latched here and later
/// frames return None before they touch Direct3D.
static DEVICE_REMOVED: AtomicBool = AtomicBool::new(false);

/// Warps one RGBA8 crop on the GPU and returns the tight result.
///
/// The arguments and the output match [`crate::glass::optics::warp`]:
/// `shell` is in image pixels relative to the crop, `image_scale` is image
/// pixels per logical pixel, `page` is the logical desktop size, and
/// `blur_sigma` is in logical pixels. Returns `None` when the buffer does not
/// match the size, when the scale is unusable, when the machine has no usable
/// device, or when the device was removed mid-frame. A removal is latched, so
/// every later call returns `None` without rebuilding anything: the cached
/// device is never recreated. The CPU fallback belongs to the caller.
#[must_use]
pub fn warp_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    shell: Shell,
    image_scale: f32,
    page: (f32, f32),
    blur_sigma: f32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || src.len() != width.checked_mul(height)?.checked_mul(4)? {
        return None;
    }
    if !image_scale.is_finite() || image_scale <= 0.0 {
        return None;
    }
    // A removed device is not recreated, so there is nothing to rebuild and no
    // reason to touch Direct3D again: answer before any device call.
    if DEVICE_REMOVED.load(Ordering::Relaxed) {
        return None;
    }
    let device = Device::get()?;
    // A shader that will not build on a removed device must latch the loss
    // here: `pipeline` returns before the slot exists, so the slot's check
    // never runs and the next frame would recreate the shaders again.
    let gpu = pipeline(&device).or_else(|| {
        // Latch a removed device. A transient failure returns false and is
        // retried next frame.
        let _gone = device_is_gone(&device);
        None
    })?;
    let mut cache = SLOT.lock().unwrap_or_else(PoisonError::into_inner);
    if cache
        .as_ref()
        .is_some_and(|slot| slot.width != width || slot.height != height)
    {
        *cache = None;
    }
    if cache.is_none() {
        let built = Slot::new(device.device(), width, height);
        if built.is_none() && device_is_gone(&device) {
            // The device died before the first frame landed: every creation
            // call above failed against a dead handle. The loss is latched, so
            // later frames answer `None` here instead of repeating the storm.
            return None;
        }
        *cache = built;
    }
    let slot = cache.as_ref()?;
    let params = GlassParams {
        origin: [shell.x, shell.y],
        half_px: [shell.width / 2.0, shell.height / 2.0],
        radius_px: shell.radius,
        image_scale,
        page: [page.0, page.1],
        src_size: [as_f32(width), as_f32(height)],
        // The shader's sigma is in image pixels; the caller's is logical.
        blur_sigma: blur_sigma * image_scale,
        pad: 0.0,
    };
    let frame = slot.run(&device.context(), gpu, src, &params);
    if frame.is_none() && device_is_gone(&device) {
        // The device is gone for good: release the slot's handles, and leave
        // the loss latched so later frames return `None` instead of rebuilding
        // the pipeline on a dead device. `Device::get()` keeps its `OnceLock`
        // entry; the device is not recreated.
        *cache = None;
    }
    frame
}

/// Pixel counts are far under f32's 24-bit mantissa.
#[allow(clippy::cast_precision_loss, reason = "crop sizes are small integers")]
fn as_f32(value: usize) -> f32 {
    value as f32
}

impl Slot {
    /// Builds the textures for one crop size.
    ///
    /// The pipeline is taken from [`PIPELINE`] by the caller, not built here:
    /// a new size must cost texture memory, not a shader compile.
    fn new(handle: &ID3D11Device, width: usize, height: usize) -> Option<Self> {
        let sampled = D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0;
        let src = create_texture(
            handle,
            width,
            height,
            D3D11_BIND_SHADER_RESOURCE.0,
            D3D11_USAGE_DEFAULT,
            0,
        )?;
        let blur_a = create_texture(handle, width, height, sampled, D3D11_USAGE_DEFAULT, 0)?;
        let blur_b = create_texture(handle, width, height, sampled, D3D11_USAGE_DEFAULT, 0)?;
        let out = create_texture(handle, width, height, sampled, D3D11_USAGE_DEFAULT, 0)?;
        let staging = create_texture(
            handle,
            width,
            height,
            0,
            D3D11_USAGE_STAGING,
            D3D11_CPU_ACCESS_READ.0,
        )?;
        Some(Self {
            width,
            height,
            src_srv: create_srv(handle, &src)?,
            a_srv: create_srv(handle, &blur_a)?,
            b_srv: create_srv(handle, &blur_b)?,
            a_uav: create_uav(handle, &blur_a)?,
            b_uav: create_uav(handle, &blur_b)?,
            out_uav: create_uav(handle, &out)?,
            src,
            blur_a,
            blur_b,
            out,
            staging,
        })
    }

    /// Runs the three dispatches and reads the result back.
    fn run(
        &self,
        context: &MutexGuard<'_, ID3D11DeviceContext>,
        gpu: &GlassGpu,
        crop: &[u8],
        params: &GlassParams,
    ) -> Option<Vec<u8>> {
        let row_bytes = u32::try_from(self.width.checked_mul(4)?).ok()?;
        let groups_x = u32::try_from(self.width.div_ceil(GROUP)).ok()?;
        let groups_y = u32::try_from(self.height.div_ceil(GROUP)).ok()?;
        let samplers = [Some(gpu.sampler.clone())];
        let constant_buffers = [Some(gpu.params.clone())];

        // SAFETY: every handle lives in `self` or `gpu`, the uploaded slices
        // outlive their copies, and the mapped struct is a stack local that
        // lives until the map is released. `UpdateSubresource` copies the
        // source before returning, so the reads never outlive the borrows.
        unsafe {
            context.UpdateSubresource(&self.src, 0, None, crop.as_ptr().cast(), row_bytes, 0);
            context.UpdateSubresource(
                &gpu.params,
                0,
                None,
                std::ptr::from_ref(params).cast(),
                0,
                0,
            );
            context.CSSetConstantBuffers(0, Some(&constant_buffers));
            context.CSSetSamplers(0, Some(&samplers));
            Self::dispatch(
                context,
                &gpu.blur_h,
                &self.src_srv,
                &self.a_uav,
                (groups_x, groups_y),
            );
            Self::dispatch(
                context,
                &gpu.blur_v,
                &self.a_srv,
                &self.b_uav,
                (groups_x, groups_y),
            );
            Self::dispatch(
                context,
                &gpu.refract,
                &self.b_srv,
                &self.out_uav,
                (groups_x, groups_y),
            );
            context.CopyResource(&self.staging, &self.out);

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
                .ok()?;
            let mut frame = vec![0u8; self.width * self.height * 4];
            let base = mapped.pData.cast::<u8>();
            let pitch = mapped.RowPitch as usize;
            for (row_index, row) in frame.chunks_exact_mut(row_bytes as usize).enumerate() {
                let start = base.add(row_index * pitch);
                row.copy_from_slice(std::slice::from_raw_parts(start, row.len()));
            }
            context.Unmap(&self.staging, 0);
            Some(frame)
        }
    }

    /// Binds one compute shader, its source view, and its destination view,
    /// dispatches one thread per pixel, then releases both views.
    ///
    /// Releasing the UAV matters: the next pass samples the texture this one
    /// just wrote, and a texture cannot be a shader resource and an unordered
    /// access view in the same dispatch.
    ///
    /// # Safety
    ///
    /// The caller must hold the immediate-context guard, and `srv` must not be
    /// a view of `uav`'s texture.
    unsafe fn dispatch(
        context: &ID3D11DeviceContext,
        shader: &ID3D11ComputeShader,
        srv: &ID3D11ShaderResourceView,
        uav: &ID3D11UnorderedAccessView,
        groups: (u32, u32),
    ) {
        let sources = [Some(srv.clone())];
        let targets = [Some(uav.clone())];
        let released: [Option<ID3D11UnorderedAccessView>; 1] = [None];
        // SAFETY: the shader and both views belong to this slot's device, and
        // every slice lives until the dispatch has been recorded.
        unsafe {
            context.CSSetShaderResources(0, Some(&sources));
            context.CSSetUnorderedAccessViews(0, 1, Some(targets.as_ptr()), None);
            context.CSSetShader(shader, None);
            context.Dispatch(groups.0, groups.1, 1);
            context.CSSetUnorderedAccessViews(0, 1, Some(released.as_ptr()), None);
            context.CSSetShaderResources(0, Some(&[None]));
        }
    }
}

/// Creates a crop-sized `R8G8B8A8_UNORM` texture with one mip and one sample.
#[allow(
    clippy::cast_sign_loss,
    reason = "Direct3D bind and CPU-access flags are non-negative bit sets"
)]
fn create_texture(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    width: usize,
    height: usize,
    bind: i32,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    cpu: i32,
) -> Option<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: u32::try_from(width).ok()?,
        Height: u32::try_from(height).ok()?,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind as u32,
        CPUAccessFlags: cpu as u32,
        MiscFlags: 0,
    };
    let mut texture: Option<ID3D11Texture2D> = None;
    // SAFETY: `desc` outlives the call, no initial data is supplied, and
    // `texture` is a local out-parameter.
    unsafe {
        device
            .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
            .ok()?;
    }
    texture
}

/// Creates the full-view shader resource view the dispatches sample through.
fn create_srv(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    texture: &ID3D11Texture2D,
) -> Option<ID3D11ShaderResourceView> {
    let mut view: Option<ID3D11ShaderResourceView> = None;
    // SAFETY: `texture` is live and typed, so a null description describes the
    // whole resource; `view` is a local out-parameter.
    unsafe {
        device
            .CreateShaderResourceView(texture, None, Some(&raw mut view))
            .ok()?;
    }
    view
}

/// Creates the full-target unordered access view a dispatch writes into.
fn create_uav(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    texture: &ID3D11Texture2D,
) -> Option<ID3D11UnorderedAccessView> {
    let mut view: Option<ID3D11UnorderedAccessView> = None;
    // SAFETY: as `create_srv`; a null description describes the whole mip.
    unsafe {
        device
            .CreateUnorderedAccessView(texture, None, Some(&raw mut view))
            .ok()?;
    }
    view
}
