//! The compiled liquid-glass warp pipeline: pixel shaders, the linear clamp
//! sampler, and the constant buffer they read.
//!
//! The shader source is compiled at runtime with `D3DCompile` from
//! `d3dcompiler_47.dll`, which ships with Windows, so the build needs no
//! offline shader tool. Textures and draws arrive in Task 3.

// The pipeline is built and tested here; Task 3 binds it to a draw, at which
// point every accessor below stops being dead.
#![allow(dead_code)]

use windows::core::{Error, PCSTR, Result};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Graphics::Direct3D::Fxc::{
    D3DCOMPILE_ENABLE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile,
};
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    ID3D11Buffer, ID3D11Device, ID3D11PixelShader, ID3D11SamplerState,
};

use super::Device;

/// The HLSL source for all three warp entries.
const SOURCE: &str = include_str!("glass_warp.hlsl");

/// The target profile every entry point is compiled for.
const PROFILE: &[u8] = b"ps_5_0\0";

/// The constant buffer the warp passes, matching the `Glass` cbuffer in
/// `glass_warp.hlsl` member for member.
///
/// The layout is 48 bytes, a multiple of the 16-byte constant-buffer
/// alignment, so no member straddles a register boundary.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct GlassParams {
    /// Shell top-left in image pixels.
    pub origin: [f32; 2],
    /// Shell half-size in image pixels.
    pub half_px: [f32; 2],
    /// Shell corner radius in image pixels.
    pub radius_px: f32,
    /// Image pixels per logical pixel.
    pub image_scale: f32,
    /// Logical desktop size.
    pub page: [f32; 2],
    /// Crop size in pixels.
    pub src_size: [f32; 2],
    /// Face blur sigma, already multiplied by `image_scale`.
    pub blur_sigma: f32,
    /// Padding to the 16-byte boundary.
    pub pad: f32,
}

/// The cbuffer is 48 bytes, a multiple of 16, so no member straddles a
/// constant register.
const PARAMS_BYTES: u32 = 48;
const _: () = assert!(size_of::<GlassParams>() == 48);

/// The immutable warp pipeline: one pixel shader per pass, one sampler, and
/// the constant buffer.
///
/// It owns no textures and records no draws; those belong to the frame that
/// calls it.
pub struct GlassGpu {
    /// Horizontal half of the separable Gaussian blur.
    pub(crate) blur_h: ID3D11PixelShader,
    /// Vertical half of the separable Gaussian blur.
    pub(crate) blur_v: ID3D11PixelShader,
    /// The SDF edge displacement.
    pub(crate) refract: ID3D11PixelShader,
    /// Bilinear, clamp-to-edge, for every sampling the warp does.
    pub(crate) sampler: ID3D11SamplerState,
    /// The `Glass` constant buffer.
    pub(crate) params: ID3D11Buffer,
}

impl GlassGpu {
    /// Compiles the three pixel shaders and creates the sampler and the
    /// constant buffer on `device`.
    ///
    /// # Errors
    ///
    /// Returns the `D3DCompile` or Direct3D failure, with the compiler's
    /// message attached when the shader source does not build.
    pub fn new(device: &Device) -> Result<Self> {
        let handle = device.device();
        Ok(Self {
            blur_h: compile_pixel_shader(handle, "BlurH")?,
            blur_v: compile_pixel_shader(handle, "BlurV")?,
            refract: compile_pixel_shader(handle, "Refract")?,
            sampler: create_sampler(handle)?,
            params: create_params(handle)?,
        })
    }
}

/// Compiles `entry` from [`SOURCE`] and wraps it in a pixel shader.
fn compile_pixel_shader(device: &ID3D11Device, entry: &str) -> Result<ID3D11PixelShader> {
    let blob = compile(entry)?;
    let mut shader: Option<ID3D11PixelShader> = None;
    // SAFETY: the blob owns the bytecode for the duration of the call and
    // `CreatePixelShader` copies it into the shader object. `bytecode` borrows
    // the blob's buffer for exactly its reported length.
    let bytecode = unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    };
    // SAFETY: `bytecode` outlives the call and `shader` is a local
    // out-parameter.
    unsafe {
        device.CreatePixelShader(bytecode, None, Some(&raw mut shader))?;
    }
    shader.ok_or_else(|| Error::from_hresult(E_POINTER))
}

/// Runs `D3DCompile` for one entry point against [`PROFILE`].
fn compile(entry: &str) -> Result<ID3DBlob> {
    let mut name = Vec::with_capacity(entry.len() + 1);
    name.extend_from_slice(entry.as_bytes());
    name.push(0);

    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let flags = D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3;

    // SAFETY: `SOURCE` outlives the call, `name` and `PROFILE` are
    // NUL-terminated, and both out-pointers refer to locals.
    let result = unsafe {
        D3DCompile(
            SOURCE.as_ptr().cast(),
            SOURCE.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(name.as_ptr()),
            PCSTR(PROFILE.as_ptr()),
            flags,
            0,
            &raw mut blob,
            Some(&raw mut errors),
        )
    };

    if let Err(error) = result {
        let message = errors.as_ref().map(compiler_message).unwrap_or_default();
        return Err(Error::new(
            error.code(),
            format!("D3DCompile {entry} failed: {message}"),
        ));
    }
    blob.ok_or_else(|| Error::from_hresult(E_POINTER))
}

/// Extracts the human-readable text out of a `D3DCompile` error blob.
fn compiler_message(blob: &ID3DBlob) -> String {
    // SAFETY: `D3DCompiler` returns a NUL-terminated message and the blob
    // reports its own length; both stay valid while `blob` is alive.
    unsafe {
        let len = blob.GetBufferSize();
        if len == 0 {
            return String::new();
        }
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), len);
        let end = bytes.iter().position(|byte| *byte == 0).unwrap_or(len);
        String::from_utf8_lossy(bytes.get(..end).unwrap_or(bytes)).into_owned()
    }
}

/// Creates the bilinear, clamp-to-edge sampler the warp samples through.
fn create_sampler(device: &ID3D11Device) -> Result<ID3D11SamplerState> {
    let desc = D3D11_SAMPLER_DESC {
        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: windows::Win32::Graphics::Direct3D11::D3D11_COMPARISON_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let mut sampler: Option<ID3D11SamplerState> = None;
    // SAFETY: `desc` outlives the call and `sampler` is a local out-parameter.
    unsafe {
        device.CreateSamplerState(&raw const desc, Some(&raw mut sampler))?;
    }
    sampler.ok_or_else(|| Error::from_hresult(E_POINTER))
}

/// Creates the zero-filled `Glass` constant buffer.
fn create_params(device: &ID3D11Device) -> Result<ID3D11Buffer> {
    let initial = GlassParams::default();
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: PARAMS_BYTES,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: (&raw const initial).cast(),
        SysMemPitch: 0,
        SysMemSlicePitch: 0,
    };
    let mut buffer: Option<ID3D11Buffer> = None;
    // SAFETY: `desc` and `data` outlive the call, `data.pSysMem` points at
    // `initial` for its whole length, and `buffer` is a local out-parameter.
    unsafe {
        device.CreateBuffer(&raw const desc, Some(&raw const data), Some(&raw mut buffer))?;
    }
    buffer.ok_or_else(|| Error::from_hresult(E_POINTER))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::GlassGpu;
    use crate::glass::gpu::Device;

    #[test]
    fn glass_gpu_shader_builds() {
        let Some(device) = Device::get() else {
            return;
        };
        let _gpu = GlassGpu::new(&device).expect("glass pipeline should build");
    }
}
