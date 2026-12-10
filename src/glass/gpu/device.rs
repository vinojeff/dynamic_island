//! The process-wide D3D11 device the glass warp renders on.
//!
//! The device is created on first use and kept for the life of the process.
//! A machine without a usable D3D11 GPU stores `None`, so the warp falls back
//! to the CPU path instead of paying a device-creation attempt every frame.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext,
};

/// The private Direct3D 11 device shared by every glass warp.
///
/// Created once, hardware-backed, feature level `11_0`, with BGRA support so the
/// captured wallpaper can be uploaded without a channel swizzle on the CPU.
/// The handles stay private. `device()` hands out the free-threaded device and
/// `context()` hands out a lock guard over the immediate context, which is the
/// one Direct3D object here that is not thread-safe.
pub struct Device {
    device: ID3D11Device,
    context: Mutex<ID3D11DeviceContext>,
}

// SAFETY: both handles are reference-counted COM objects with process-wide
// identity, so moving `Device` to another thread is sound. The one Direct3D
// rule that is not free-threaded is the immediate context: it must not be used
// by two threads at once. That rule is enforced by the type, not by a comment —
// the context lives in a `Mutex` and the only route to it is
// [`Device::context`], which returns a guard. `ID3D11Device` methods are
// free-threaded per the D3D11 documentation, so `device()` needs no lock.
unsafe impl Send for Device {}
// SAFETY: as above. `&Device` exposes `&ID3D11Device` (free-threaded) and a
// `MutexGuard` over the immediate context; it never exposes a bare
// `&ID3D11DeviceContext`, so two threads cannot drive the context at once.
unsafe impl Sync for Device {}

impl Device {
    /// Returns the shared device, creating it on first use.
    ///
    /// `None` means this machine cannot bring up a feature level `11_0` device
    /// with BGRA support. Creation is not retried: the answer is cached for
    /// the process, because a failure here is a property of the GPU, not of
    /// the frame.
    pub fn get() -> Option<Arc<Self>> {
        static DEVICE: OnceLock<Option<Arc<Device>>> = OnceLock::new();
        DEVICE
            .get_or_init(|| Device::create().map(Arc::new))
            .clone()
    }

    /// Creates the hardware device. Runs at most once per process.
    fn create() -> Option<Self> {
        let mut device = None;
        let mut context = None;
        let levels = [D3D_FEATURE_LEVEL_11_0];

        // SAFETY: `levels` outlives the call and both out-pointers point at
        // locals that live until the call returns. A null adapter asks
        // Direct3D to pick the default hardware adapter.
        let created = unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&raw mut device),
                None,
                Some(&raw mut context),
            )
        };

        // The failure is permanent and cached, so it is reported exactly once:
        // on a machine that cannot create a device, glass runs on the CPU for
        // the rest of the process and nothing else says why.
        if let Err(error) = created {
            eprintln!(
                "glass gpu: D3D11CreateDevice failed ({:#010X}), warping on the CPU",
                error.code().0
            );
            return None;
        }
        Some(Self {
            device: device?,
            context: Mutex::new(context?),
        })
    }

    /// The D3D11 device handle.
    ///
    /// Device-level calls (creating textures, samplers, shaders) are
    /// free-threaded, so no lock is needed here.
    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Locks the immediate context for the duration of the returned guard.
    ///
    /// This is the only route to the context: holding the guard is what
    /// serializes every record and dispatch a warp issues, and the borrow it
    /// keeps prevents the context from escaping the lock. The mutex is not
    /// re-entrant, so a caller must not lock it twice on one thread.
    ///
    /// A panic while a guard was held leaves the lock poisoned. The context
    /// holds no Rust-side invariants that such a panic could break, so the
    /// poison is cleared rather than propagated.
    pub fn context(&self) -> MutexGuard<'_, ID3D11DeviceContext> {
        self.context.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use std::sync::Arc;

    use super::Device;

    #[test]
    fn device_comes_up_once() {
        let Some(first) = Device::get() else {
            return;
        };
        let second = Device::get().expect("same device");
        assert!(Arc::ptr_eq(&first, &second));
    }
}
