//! The liquid-glass warp pipeline: committed pixel-shader bytecode, the linear
//! clamp sampler, and the constant buffer they read.
//!
//! The three `ps_5_0` blobs are compiled offline from `glass_warp.hlsl` and
//! committed as `.cso` files beside this module, so the process links no
//! shader compiler and loads no `d3dcompiler_47.dll`.
//!
//! Pass order, bound in Task 3: `Refract` samples `BlurV`'s output, never the
//! raw crop, and the sigma it is handed is `FACE_BLUR_SIGMA * image_scale`.

// The pipeline is built and tested here; Task 3 binds it to a draw, at which
// point every accessor below stops being dead.
#![allow(dead_code)]

use windows::core::{Error, Result};
use windows::Win32::Foundation::E_POINTER;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_SAMPLER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    ID3D11Buffer, ID3D11Device, ID3D11PixelShader, ID3D11SamplerState,
};

use super::Device;

/// `BlurH` bytecode, `ps_5_0`, from `glass_warp.hlsl`.
const BLUR_H_BYTES: &[u8] = include_bytes!("BlurH.cso");
/// `BlurV` bytecode, `ps_5_0`, from `glass_warp.hlsl`.
const BLUR_V_BYTES: &[u8] = include_bytes!("BlurV.cso");
/// `Refract` bytecode, `ps_5_0`, from `glass_warp.hlsl`.
const REFRACT_BYTES: &[u8] = include_bytes!("Refract.cso");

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
/// calls it. The frame must run `BlurH`, then `BlurV`, then `Refract`, and
/// `Refract` samples `BlurV`'s output, never the raw crop. The blur sigma it
/// uploads is `FACE_BLUR_SIGMA * image_scale`.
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
    /// Creates the three pixel shaders from the committed bytecode, plus the
    /// sampler and the constant buffer, on `device`.
    ///
    /// # Errors
    ///
    /// Returns the Direct3D failure if the device rejects a shader, a state,
    /// or a buffer.
    pub fn new(device: &Device) -> Result<Self> {
        let handle = device.device();
        Ok(Self {
            blur_h: create_pixel_shader(handle, BLUR_H_BYTES)?,
            blur_v: create_pixel_shader(handle, BLUR_V_BYTES)?,
            refract: create_pixel_shader(handle, REFRACT_BYTES)?,
            sampler: create_sampler(handle)?,
            params: create_params(handle)?,
        })
    }
}

/// Wraps already-compiled `ps_5_0` bytecode in a pixel shader.
fn create_pixel_shader(device: &ID3D11Device, bytecode: &[u8]) -> Result<ID3D11PixelShader> {
    let mut shader: Option<ID3D11PixelShader> = None;
    // SAFETY: `bytecode` is a Rust slice whose length is passed alongside it,
    // and `CreatePixelShader` copies the bytes into the shader object.
    // `shader` is a local out-parameter.
    unsafe {
        device.CreatePixelShader(bytecode, None, Some(&raw mut shader))?;
    }
    shader.ok_or_else(|| Error::from_hresult(E_POINTER))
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

    use super::{BLUR_H_BYTES, BLUR_V_BYTES, GlassGpu, REFRACT_BYTES};
    use crate::glass::gpu::Device;

    #[test]
    fn glass_gpu_shader_builds() {
        // Unconditional: a missing, truncated, or non-DXBC blob fails here
        // even on a machine with no usable GPU.
        for (name, bytecode) in [
            ("BlurH", BLUR_H_BYTES),
            ("BlurV", BLUR_V_BYTES),
            ("Refract", REFRACT_BYTES),
        ] {
            assert_eq!(
                bytecode.get(..4),
                Some(b"DXBC".as_slice()),
                "{name} is not DXBC bytecode ({} bytes)",
                bytecode.len()
            );
        }

        let Some(device) = Device::get() else {
            return;
        };
        let _gpu = GlassGpu::new(&device).expect("glass pipeline should build");
    }
}
