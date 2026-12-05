//! mac: `VICTORY_MUTE=1` silences the title without changing what it does.
//!
//! Before the title starts, the default audio session of every output device
//! is muted. Wine's `mmdevapi` puts every stream opened without a session of
//! its own into its device's default session and scales it by that session's
//! mute (`client.c`, `set_volumes`), so the title still mixes and plays its
//! audio and only the samples reaching the device are zero. Its CPU load stays
//! the same, so muted runs compare with earlier ones. The Mac's own output is
//! not touched.

use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionManager, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};

/// Mutes every output device's default session if `VICTORY_MUTE=1`.
pub fn start() {
    if std::env::var("VICTORY_MUTE").as_deref() != Ok("1") {
        return;
    }
    // A thread of its own, so the title's threads keep their COM apartment.
    match std::thread::spawn(mute).join() {
        Ok(Ok(devices)) => tracing::info!("VICTORY_MUTE=1: muted {devices} output devices"),
        Ok(Err(e)) => tracing::warn!("VICTORY_MUTE=1: not muted: {e}"),
        Err(_) => tracing::warn!("VICTORY_MUTE=1: not muted"),
    }
}

fn mute() -> windows::core::Result<u32> {
    // SAFETY: COM calls with parameters built here.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let count = devices.GetCount()?;
        for i in 0..count {
            let sessions: IAudioSessionManager = devices.Item(i)?.Activate(CLSCTX_ALL, None)?;
            let volume = sessions.GetSimpleAudioVolume(None, 0)?;
            volume.SetMute(true, std::ptr::null())?;
            // Kept for the life of the process, so the muted session is never dropped.
            std::mem::forget(volume);
        }
        Ok(count)
    }
}
