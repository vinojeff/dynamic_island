use super::{Reading, VolumeCommand, is_bluetooth_enumerator, is_headset_form_factor};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, STGM_READ,
};
use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{BOOL, GUID};
use windows_implement::implement;

/// `PKEY_Device_EnumeratorName`. The windows crate does not export property
/// keys, so the fmtid and pid are spelled out here.
const PKEY_DEVICE_ENUMERATOR_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c_254e_df1c_4efd_8020_67d1_46a8_50e0),
    pid: 24,
};

/// `PKEY_AudioEndpoint_FormFactor`. `PROPVARIANT::ulVal` is a
/// `EndpointFormFactor` value.
const PKEY_AUDIOENDPOINT_FORMFACTOR: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x1da5_d803_d492_4edd_8c23_e0c0_ffee_7f0e),
    pid: 0,
};

/// Owns the endpoint thread. Drop closes the command channel and joins.
pub struct Endpoint {
    commands: Option<Sender<VolumeCommand>>,
    readings: Receiver<Reading>,
    thread: Option<JoinHandle<()>>,
}

impl Endpoint {
    /// Starts the STA thread and asks it for the current master volume.
    ///
    /// The first [`Reading`] arrives on [`Self::poll`]. If the device is missing
    /// that reading has `available == false`.
    #[must_use]
    pub fn spawn() -> Self {
        let (commands_tx, commands_rx) = mpsc::channel();
        let (readings_tx, readings_rx) = mpsc::channel();
        let thread = thread::spawn(move || run_endpoint(&commands_rx, &readings_tx));
        Self {
            commands: Some(commands_tx),
            readings: readings_rx,
            thread: Some(thread),
        }
    }

    /// Asks the endpoint thread to apply one change. A dead thread is ignored.
    pub fn send(&self, command: VolumeCommand) {
        if let Some(commands) = &self.commands {
            let _sent = commands.send(command);
        }
    }

    /// Readings posted since the last poll. The newest one wins.
    #[must_use]
    pub fn poll(&self) -> Option<Reading> {
        self.readings.try_iter().last()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        // Drop the sender first. The thread's `recv` then returns disconnected,
        // the same as closing the write end of a pipe. Join after that, so the
        // thread can leave the loop and call `CoUninitialize`. Joining first
        // waits on a thread that is waiting on this drop.
        self.commands.take();
        if let Some(thread) = self.thread.take() {
            let _joined = thread.join();
        }
    }
}

/// How often the endpoint thread checks for a different default render device.
pub const DEVICE_POLL: Duration = Duration::from_millis(500);

/// A render endpoint the thread is bound to. Drop unregisters the callback.
struct BoundEndpoint {
    device_epoch: u64,
    bluetooth_headset: bool,
    volume: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Drop for BoundEndpoint {
    fn drop(&mut self) {
        // SAFETY: `callback` is the interface registered in `bind_device`.
        let _removed = unsafe { self.volume.UnregisterControlChangeNotify(&self.callback) };
    }
}

fn run_endpoint(commands: &Receiver<VolumeCommand>, readings: &Sender<Reading>) {
    // SAFETY: this thread has not initialized COM. STA matches the audio
    // endpoint, which is not `Send`. Uninitialize only when this call succeeded.
    let apartment = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let Some(enumerator) = create_enumerator() else {
        let _sent = readings.send(Reading::unavailable());
        uninitialize(apartment);
        return;
    };
    let mut epoch = 0_u64;
    let mut last_id: Option<String> = None;
    let mut bound = if let Some(device) = default_device(&enumerator) {
        epoch = 1;
        last_id = device_id(&device);
        let bound = last_id
            .as_ref()
            .and_then(|_| bind_device(&device, epoch, readings));
        if bound.is_none() {
            let _sent = readings.send(Reading::missing(epoch));
        }
        bound
    } else {
        let _sent = readings.send(Reading::unavailable());
        None
    };
    let mut checked = Instant::now();
    loop {
        let wait = DEVICE_POLL.saturating_sub(checked.elapsed());
        match commands.recv_timeout(wait) {
            Ok(command) => {
                if let Some(endpoint) = &bound {
                    apply(&endpoint.volume, command);
                    publish(endpoint, readings);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if checked.elapsed() < DEVICE_POLL {
            continue;
        }
        checked = Instant::now();
        let next = default_device(&enumerator);
        let next_id = next.as_ref().and_then(device_id);
        // Retry a device that is present but not bound yet; skip an unchanged
        // one that is already bound, or a missing one that was missing before.
        if next_id == last_id && (bound.is_some() || next.is_none()) {
            continue;
        }
        drop(bound.take());
        // Either the device changed, or it is present but not bound yet. Both
        // are a new generation, so a retry that finally activates can announce.
        epoch = epoch.saturating_add(1);
        last_id = next_id;
        bound = match &next {
            Some(device) => {
                last_id
                    .as_ref()
                    .and_then(|_| bind_device(device, epoch, readings))
            }
            None => None,
        };
        if bound.is_none() {
            let _sent = readings.send(Reading::missing(epoch));
        }
    }
    drop(bound);
    drop(enumerator);
    uninitialize(apartment);
}

/// Creates the default-endpoint enumerator. It stays on this thread.
fn create_enumerator() -> Option<IMMDeviceEnumerator> {
    // SAFETY: COM is initialized on this thread. The enumerator is in-proc and
    // stays on this thread.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER) }.ok()
}

fn default_device(enumerator: &IMMDeviceEnumerator) -> Option<IMMDevice> {
    // SAFETY: `eRender` + `eMultimedia` is the documented default playback endpoint.
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.ok()
}

fn bind_device(
    device: &IMMDevice,
    device_epoch: u64,
    readings: &Sender<Reading>,
) -> Option<BoundEndpoint> {
    let bluetooth_headset = is_bluetooth_headset(device);
    // SAFETY: `IAudioEndpointVolume` is the activation contract for a render device.
    let volume =
        unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_INPROC_SERVER, None) }.ok()?;
    let callback = VolumeCallback {
        readings: readings.clone(),
        device_epoch,
        bluetooth_headset,
    };
    let callback: IAudioEndpointVolumeCallback = callback.into();
    // SAFETY: `callback` lives in the returned struct; Drop unregisters it.
    let _registered = unsafe { volume.RegisterControlChangeNotify(&callback) }.is_ok();
    let endpoint = BoundEndpoint {
        device_epoch,
        bluetooth_headset,
        volume,
        callback,
    };
    publish(&endpoint, readings);
    Some(endpoint)
}

/// Frees the COM string. `PWSTR::to_string` does not take ownership.
fn device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: `GetId` allocates a NUL-terminated string with the task allocator.
    let raw = unsafe { device.GetId() }.ok()?;
    // SAFETY: `raw` is a live NUL-terminated string for the duration of this call.
    let text = unsafe { raw.to_string() }.ok();
    // SAFETY: `raw` came from `GetId` and is not used after this call.
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    text
}

fn is_bluetooth_headset(device: &IMMDevice) -> bool {
    // SAFETY: `OpenPropertyStore` reads from the device without changing it.
    let Ok(store) = (unsafe { device.OpenPropertyStore(STGM_READ) }) else {
        return false;
    };
    let enumerator = property_string(&store, &PKEY_DEVICE_ENUMERATOR_NAME).unwrap_or_default();
    if !is_bluetooth_enumerator(&enumerator) {
        return false;
    }
    property_u32(&store, &PKEY_AUDIOENDPOINT_FORMFACTOR)
        .and_then(|form| i32::try_from(form).ok())
        .is_some_and(is_headset_form_factor)
}

fn property_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    // SAFETY: `store` is a live property store and `key` a valid PROPERTYKEY.
    let mut value = unsafe { store.GetValue(key) }.ok()?;
    // SAFETY: the tag decides which union arm may be read. `pwszVal` is a
    // borrowed, NUL-terminated string that is copied before the clear below.
    let text = unsafe {
        let inner = &value.Anonymous.Anonymous;
        if inner.vt == VT_LPWSTR {
            inner.Anonymous.pwszVal.to_string().ok()
        } else {
            None
        }
    };
    // SAFETY: `value` came from `GetValue` and is cleared exactly once.
    unsafe { let _cleared = PropVariantClear(&raw mut value); }
    text
}

fn property_u32(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<u32> {
    // SAFETY: `store` is a live property store and `key` a valid PROPERTYKEY.
    let mut value = unsafe { store.GetValue(key) }.ok()?;
    // SAFETY: the tag decides which union arm may be read.
    let number = unsafe {
        let inner = &value.Anonymous.Anonymous;
        (inner.vt == VT_UI4).then(|| inner.Anonymous.ulVal)
    };
    // SAFETY: `value` came from `GetValue` and is cleared exactly once.
    unsafe { let _cleared = PropVariantClear(&raw mut value); }
    number
}

/// Balances a successful `CoInitializeEx`.
fn uninitialize(apartment: windows::core::HRESULT) {
    // SAFETY: `CoInitializeEx` succeeded or returned a changed-mode that still
    // leaves this thread in an apartment. Uninitialize balances a successful
    // init. A failed init returns `RPC_E_CHANGED_MODE` only when COM is already
    // up, in which case uninitialize would unbalance the outer owner, so skip it.
    if apartment.is_ok() {
        unsafe { CoUninitialize() };
    }
}

fn apply(volume: &IAudioEndpointVolume, command: VolumeCommand) {
    match command {
        VolumeCommand::SetLevel(level) => {
            let level = level.clamp(0.0, 1.0);
            // SAFETY: a null event context is the documented "no context" value.
            if unsafe { volume.GetMute() }.is_ok_and(BOOL::as_bool) && level > 0.0 {
                let _unmuted = unsafe { volume.SetMute(false, std::ptr::null()) };
            }
            let _set = unsafe { volume.SetMasterVolumeLevelScalar(level, std::ptr::null()) };
        }
        VolumeCommand::ToggleMute => {
            let Ok(muted) = (unsafe { volume.GetMute() }) else {
                return;
            };
            let _set = unsafe { volume.SetMute(!muted.as_bool(), std::ptr::null()) };
        }
    }
}

fn publish(endpoint: &BoundEndpoint, readings: &Sender<Reading>) {
    let Ok(level) = (unsafe { endpoint.volume.GetMasterVolumeLevelScalar() }) else {
        return;
    };
    let Ok(muted) = (unsafe { endpoint.volume.GetMute() }) else {
        return;
    };
    let _sent = readings.send(Reading {
        level: level.clamp(0.0, 1.0),
        muted: muted.as_bool(),
        available: true,
        device_epoch: endpoint.device_epoch,
        bluetooth_headset: endpoint.bluetooth_headset,
    });
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCallback {
    readings: Sender<Reading>,
    device_epoch: u64,
    bluetooth_headset: bool,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCallback_Impl {
    fn OnNotify(&self, notify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows::core::Result<()> {
        if notify.is_null() {
            return Ok(());
        }
        // SAFETY: WASAPI passes a live `AUDIO_VOLUME_NOTIFICATION_DATA` for this
        // call. Only the master scalar and mute flag are read; the flexible
        // channel array is not touched.
        let data = unsafe { &*notify };
        let _sent = self.readings.send(Reading {
            level: data.fMasterVolume.clamp(0.0, 1.0),
            muted: data.bMuted.as_bool(),
            available: true,
            device_epoch: self.device_epoch,
            bluetooth_headset: self.bluetooth_headset,
        });
        Ok(())
    }
}
