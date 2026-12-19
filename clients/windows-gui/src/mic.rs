//! The microphone for hold-to-talk (Windows only): WASAPI in shared mode on
//! the default recording device, with Windows converting whatever the
//! device delivers to 24 kHz mono 16-bit PCM (AUTOCONVERTPCM), the format
//! the brain transcribes. Nothing is recorded outside a hold: the device is
//! opened when the talk key goes down and closed when it comes up.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};

/// The brain's rate.
pub const RATE: u32 = 24_000;
/// The most kept: the brain refuses longer anyway (ptt::MAX_HOLD_MS ends it first).
const MAX_SAMPLES: usize = RATE as usize * 65;

/// A recording in progress.
pub struct Recording {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Result<Vec<i16>, String>>,
}

/// Start recording from the default microphone.
pub fn start() -> Recording {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("freefall-mic".into())
        .spawn(move || record(&flag))
        .unwrap_or_else(|e| {
            let why = e.to_string();
            std::thread::spawn(move || Err(why))
        });
    Recording { stop, thread }
}

impl Recording {
    /// Stop and return what was recorded.
    pub fn finish(self) -> Result<Vec<i16>, String> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread
            .join()
            .map_err(|_| "the microphone thread failed".to_string())?
    }

    /// Stop and throw the recording away.
    pub fn cancel(self) {
        let _ = self.finish();
    }
}

fn record(stop: &AtomicBool) -> Result<Vec<i16>, String> {
    // SAFETY: COM on this thread only, released at the end; every pointer
    // handed to WASAPI is a local that outlives the call, and each buffer
    // GetBuffer gives is read for exactly `frames` 16-bit samples (the
    // format asked for) and released before the next.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("microphone: {}", e.message()))?;
        let result = (|| -> windows::core::Result<Vec<i16>> {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eCapture, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 2,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            // 200 ms of buffer, in 100 ns units.
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                2_000_000,
                0,
                &format,
                None,
            )?;
            let capture: IAudioCaptureClient = client.GetService()?;
            client.Start()?;
            let mut out: Vec<i16> = Vec::with_capacity(RATE as usize * 8);
            let drain = |out: &mut Vec<i16>| -> windows::core::Result<()> {
                while capture.GetNextPacketSize()? > 0 {
                    let mut data: *mut u8 = std::ptr::null_mut();
                    let mut frames = 0u32;
                    let mut flags = 0u32;
                    capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    let n = frames as usize;
                    if out.len() + n <= MAX_SAMPLES {
                        if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                            out.resize(out.len() + n, 0);
                        } else {
                            let samples = std::slice::from_raw_parts(data.cast::<i16>(), n);
                            out.extend_from_slice(samples);
                        }
                    }
                    capture.ReleaseBuffer(frames)?;
                }
                Ok(())
            };
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
                drain(&mut out)?;
            }
            // What arrived between the last read and the release.
            drain(&mut out)?;
            let _ = client.Stop();
            Ok(out)
        })();
        CoUninitialize();
        result.map_err(|e| {
            if e.code().0 as u32 == 0x8889_0004 {
                // AUDCLNT_E_DEVICE_INVALIDATED / no device
                "No microphone found. Plug one in or pick one in Windows sound settings.".to_string()
            } else if e.code().0 as u32 == 0x8007_0005 {
                "Windows blocked the microphone. Turn on Settings > Privacy & security > Microphone > Let desktop apps access your microphone.".to_string()
            } else {
                format!("microphone: {}", e.message())
            }
        })
    }
}
