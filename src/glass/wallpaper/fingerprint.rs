use std::time::UNIX_EPOCH;

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SystemParametersInfoW};

use super::WallpaperPosition;

/// What makes the crop stale: the wallpaper file AND the stage rect.
///
/// The rect is the overlay window's physical rect — origin, width, height —
/// in the resolution [`fingerprint_now`] was called with.
#[derive(Clone, Debug, PartialEq)]
pub struct Fingerprint {
    /// Wallpaper file path, empty for a solid-color desktop.
    pub(super) path: String,
    /// File length, bytes.
    len: u64,
    /// Modification time, seconds since the Unix epoch.
    mtime: u64,
    /// The stage rect the crop was taken for.
    rect: (i32, i32, u32, u32),
    /// The Windows placement the crop was drawn with.
    pub(super) position: WallpaperPosition,
}

/// Snapshots one fingerprint: wallpaper path + stats for the given stage rect.
///
/// `None` when the desktop is a solid color (empty path from SPI) or the file
/// vanished between the path call and the stat.
#[must_use]
pub fn fingerprint_now(rect: (i32, i32, u32, u32)) -> Option<Fingerprint> {
    let path = wallpaper_path()?;
    fingerprint_file(&path, rect, desktop_position())
}

/// Stats a specific path. Split from [`fingerprint_now`] so tests can pin a
/// temp file instead of whatever wallpaper the desktop currently shows.
pub(super) fn fingerprint_file(
    path: &str,
    rect: (i32, i32, u32, u32),
    position: WallpaperPosition,
) -> Option<Fingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_secs());
    Some(Fingerprint {
        path: path.to_owned(),
        len: meta.len(),
        mtime,
        rect,
        position,
    })
}

/// Queries the wallpaper path. An empty answer is a solid-color desktop.
fn wallpaper_path() -> Option<String> {
    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer lives for the call and the action only writes to it.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "1024 is far below u32::MAX"
    )]
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buffer.len() as u32,
            buffer.as_mut_ptr().cast(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = buffer.iter().position(|&u| u == 0).unwrap_or(buffer.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(buffer.get(..end)?))
}

/// Reads the active wallpaper placement from the desktop registry.
fn desktop_position() -> WallpaperPosition {
    let style = desktop_value("WallpaperStyle").unwrap_or_default();
    let tile = desktop_value("TileWallpaper").unwrap_or_default();
    WallpaperPosition::from_registry(&style, &tile)
}

/// Reads one string value under `HKCU\Control Panel\Desktop`.
fn desktop_value(name: &str) -> Option<String> {
    let subkey = wide("Control Panel\\Desktop");
    let value = wide(name);
    let mut buffer = [0u16; 64];
    let mut bytes = u32::try_from(buffer.len().checked_mul(2)?).ok()?;
    // SAFETY: both names are null-terminated, `buffer` lives for the call,
    // and `bytes` describes its byte capacity.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = usize::try_from(bytes)
        .ok()?
        .checked_div(2)?
        .min(buffer.len());
    let end = buffer
        .iter()
        .take(len)
        .position(|&unit| unit == 0)
        .unwrap_or(len);
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(buffer.get(..end)?))
}

/// Null-terminates a string for the wide Win32 APIs.
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
