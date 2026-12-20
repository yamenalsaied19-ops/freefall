//! Live audio (Phase 4): the microphone up and the agent's voice down, for
//! as long as Live is on and not a moment longer.
//!
//! - Capture: the Communications recording device, with the stream marked
//!   AudioCategory_Communications so Windows runs its echo cancellation
//!   (AEC) and the agent does not hear itself through the speakers. On
//!   Windows 11 22H2 and later, AEC is also pointed at the render endpoint
//!   Live plays on. Push to talk keeps its own console stream (mic.rs), which
//!   never ducks other apps.
//! - Playback: the Communications render device, from a queue that a
//!   barge-in empties at once (Voice::Cancel).
//! - Problems in plain words: the microphone blocked in Privacy settings, no
//!   microphone, or a device switch (a Bluetooth headset connecting), after
//!   which capture reopens on the new default device.
//! - The cap notice is spoken by Windows' own offline voice (no model, no cost).

use std::collections::VecDeque;

/// The brain's rate for both directions.
pub const RATE: u32 = 24_000;
/// Microphone kept while nothing drains it (the Live loop drains every 20 ms).
pub const MIC_BACKLOG: usize = RATE as usize * 2;
/// Agent voice queued at most: a minute (a long answer arrives faster than real time).
pub const VOICE_BACKLOG: usize = RATE as usize * 60;

/// The agent's voice waiting to play. Cancel drops everything queued.
#[derive(Debug, Default)]
pub struct VoiceQueue {
    q: VecDeque<i16>,
}

impl VoiceQueue {
    pub fn push(&mut self, samples: &[i16]) {
        let room = VOICE_BACKLOG.saturating_sub(self.q.len());
        self.q.extend(samples.iter().take(room));
    }
    pub fn cancel(&mut self) {
        self.q.clear();
    }
    pub fn len(&self) -> usize {
        self.q.len()
    }
    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }
    /// `n` samples to play: queued voice first, then silence.
    pub fn take(&mut self, n: usize) -> Vec<i16> {
        let k = n.min(self.q.len());
        let mut out: Vec<i16> = self.q.drain(..k).collect();
        out.resize(n, 0);
        out
    }
}

/// A microphone problem, from a WASAPI HRESULT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicProblem {
    /// Settings › Privacy & security › Microphone is off for desktop apps.
    Blocked,
    /// No recording device.
    Missing,
    /// The device went away (a headset connected or disconnected): reopen.
    Switched,
    /// Another app holds the device exclusively.
    Busy,
}

pub fn mic_problem(hresult: u32) -> Option<MicProblem> {
    match hresult {
        0x8007_0005 => Some(MicProblem::Blocked),               // E_ACCESSDENIED
        0x8007_0490 | 0x8889_0006 => Some(MicProblem::Missing), // E_NOTFOUND, AUDCLNT_E_ENDPOINT_CREATE_FAILED
        0x8889_0004 => Some(MicProblem::Switched),              // AUDCLNT_E_DEVICE_INVALIDATED
        0x8889_000A => Some(MicProblem::Busy),                  // AUDCLNT_E_DEVICE_IN_USE
        _ => None,
    }
}

/// The plain sentence for a problem, in the app's language.
pub fn mic_text(p: MicProblem, arabic: bool) -> &'static str {
    match (p, arabic) {
        (MicProblem::Blocked, false) => {
            "Windows blocked the microphone. Turn on Settings › Privacy & security › Microphone › Let desktop apps access your microphone, then start Live again."
        }
        (MicProblem::Blocked, true) => {
            "منع Windows الميكروفون. فعّل الإعدادات › الخصوصية والأمان › الميكروفون › السماح لتطبيقات سطح المكتب بالوصول إلى الميكروفون، ثم شغّل الوضع المباشر مجدداً."
        }
        (MicProblem::Missing, false) => "No microphone found. Plug one in or connect a headset, then start Live again.",
        (MicProblem::Missing, true) => "لم يُعثر على ميكروفون. وصّل ميكروفوناً أو سماعة، ثم شغّل الوضع المباشر مجدداً.",
        (MicProblem::Switched, false) => "Microphone changed; Live keeps listening on the new one.",
        (MicProblem::Switched, true) => "تغيّر الميكروفون؛ يواصل الوضع المباشر الاستماع عبر الجديد.",
        (MicProblem::Busy, false) => {
            "Another app is using the microphone exclusively. Close it, then start Live again."
        }
        (MicProblem::Busy, true) => "تطبيق آخر يستخدم الميكروفون حصرياً. أغلقه ثم شغّل الوضع المباشر مجدداً.",
    }
}

/// The notice when Live stops at the daily cap (spoken and shown).
pub fn cap_notice(arabic: bool) -> &'static str {
    if arabic {
        "انتهت ميزانية اليوم، لذلك توقف الوضع المباشر."
    } else {
        "Today's budget is used up, so Live has stopped."
    }
}

/// PCM16 samples of a WAV file: (rate, channels, interleaved samples).
pub fn wav_pcm16(bytes: &[u8]) -> Option<(u32, u16, Vec<i16>)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let (mut i, mut fmt) = (12usize, None);
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let size = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        let body = bytes.get(i + 8..(i + 8 + size).min(bytes.len()))?;
        if id == b"fmt " && body.len() >= 16 {
            let tag = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let rate = u32::from_le_bytes(body[4..8].try_into().ok()?);
            let bits = u16::from_le_bytes([body[14], body[15]]);
            if (tag != 1 && tag != 0xFFFE) || bits != 16 || channels == 0 {
                return None;
            }
            fmt = Some((rate, channels));
        } else if id == b"data" {
            let (rate, channels) = fmt?;
            let samples = body.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])).collect();
            return Some((rate, channels, samples));
        }
        i += 8 + size + (size & 1);
    }
    None
}

/// Interleaved samples to mono at `to` Hz (channel average, linear resampling).
pub fn to_mono(samples: &[i16], channels: u16, from: u32, to: u32) -> Vec<i16> {
    let ch = channels.max(1) as usize;
    let mono: Vec<f32> = samples
        .chunks(ch)
        .map(|f| f.iter().map(|&s| s as f32).sum::<f32>() / f.len() as f32)
        .collect();
    if from == to || mono.is_empty() || from == 0 {
        return mono.into_iter().map(|s| s as i16).collect();
    }
    let n = (mono.len() as u64 * to as u64 / from as u64) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 * from as f64 / to as f64;
            let j = x.floor() as usize;
            let t = (x - j as f64) as f32;
            let a = mono[j.min(mono.len() - 1)];
            let b = mono[(j + 1).min(mono.len() - 1)];
            (a + (b - a) * t).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16
        })
        .collect()
}

#[cfg(windows)]
pub use win::{LiveAudio, speak_offline};

#[cfg(windows)]
mod win {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use windows::Media::SpeechSynthesis::SpeechSynthesizer;
    use windows::Storage::Streams::DataReader;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
        AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDCLNT_STREAMOPTIONS_NONE, AudioCategory_Communications,
        AudioClientProperties, IAcousticEchoCancellationControl, IAudioCaptureClient, IAudioClient, IAudioClient2,
        IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVEFORMATEX, eCapture,
        eCommunications, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::core::{HSTRING, Interface, PCWSTR};

    use super::{MIC_BACKLOG, MicProblem, RATE, VoiceQueue, mic_problem, mic_text, to_mono, wav_pcm16};
    use freefall_client_core::live::{MicSource, Voice, VoiceSink};

    const FORMAT: WAVEFORMATEX = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 1,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 2,
        nBlockAlign: 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    /// Reopen on a device switch at most this often in a row.
    const REOPENS: u32 = 5;

    /// Microphone and speaker threads for one Live session.
    pub struct LiveAudio {
        stop: Arc<AtomicBool>,
        mic: Arc<Mutex<Vec<i16>>>,
        fatal: Arc<Mutex<Option<String>>>,
        queue: Arc<Mutex<VoiceQueue>>,
        threads: Vec<std::thread::JoinHandle<()>>,
    }

    impl LiveAudio {
        /// Open both; `notice` gets plain messages (a device switch).
        pub fn start(arabic: bool, notice: impl Fn(String) + Send + Sync + 'static) -> LiveAudio {
            let stop = Arc::new(AtomicBool::new(false));
            let mic = Arc::new(Mutex::new(Vec::new()));
            let fatal = Arc::new(Mutex::new(None));
            let queue = Arc::new(Mutex::new(VoiceQueue::default()));
            let notice = Arc::new(notice);
            let (s1, m1, f1, n1) = (stop.clone(), mic.clone(), fatal.clone(), notice.clone());
            let (s2, q2, n2) = (stop.clone(), queue.clone(), notice);
            let threads = vec![
                std::thread::Builder::new()
                    .name("freefall-live-mic".into())
                    .spawn(move || capture(&s1, &m1, &f1, arabic, &*n1))
                    .expect("mic thread"),
                std::thread::Builder::new()
                    .name("freefall-live-voice".into())
                    .spawn(move || render(&s2, &q2, &*n2))
                    .expect("voice thread"),
            ];
            LiveAudio {
                stop,
                mic,
                fatal,
                queue,
                threads,
            }
        }

        /// What the Live loop sends: samples since the last call, or the
        /// plain reason the microphone stopped for good.
        pub fn mic_source(&self) -> MicSource {
            let (mic, fatal) = (self.mic.clone(), self.fatal.clone());
            Box::new(move || {
                if let Some(why) = fatal.lock().map_err(|_| "microphone".to_string())?.clone() {
                    return Err(why);
                }
                Ok(std::mem::take(&mut *mic.lock().map_err(|_| "microphone".to_string())?))
            })
        }

        /// Where the Live loop puts the agent's voice (and barge-in).
        pub fn voice_sink(&self) -> VoiceSink {
            let q = self.queue.clone();
            Box::new(move |v| {
                if let Ok(mut q) = q.lock() {
                    match v {
                        Voice::Play(s) => q.push(&s),
                        Voice::Cancel => q.cancel(),
                    }
                }
            })
        }

        /// Say `text` with Windows' offline voice and wait until it played
        /// (at most 8 s). Nothing goes to any model.
        pub fn say(&self, text: &str, arabic: bool) {
            if let Some(pcm) = speak_offline(text, arabic) {
                if let Ok(mut q) = self.queue.lock() {
                    q.push(&pcm);
                }
                let until = Instant::now() + Duration::from_secs(8);
                while Instant::now() < until && self.queue.lock().is_ok_and(|q| !q.is_empty()) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                std::thread::sleep(Duration::from_millis(150)); // the device buffer
            }
        }

        /// Close both devices (Live ended).
        pub fn stop(mut self) {
            self.stop.store(true, Ordering::SeqCst);
            for t in self.threads.drain(..) {
                let _ = t.join();
            }
        }
    }

    impl Drop for LiveAudio {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    fn com<T>(f: impl FnOnce() -> T) -> T {
        // SAFETY: this thread's own COM init, paired below.
        let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let r = f();
        if init.is_ok() {
            // SAFETY: pairs the successful init.
            unsafe { CoUninitialize() };
        }
        r
    }

    /// A Communications stream on the default Communications device.
    unsafe fn open(
        devices: &IMMDeviceEnumerator,
        flow: windows::Win32::Media::Audio::EDataFlow,
        buffer_100ns: i64,
    ) -> windows::core::Result<IAudioClient> {
        unsafe {
            let device = devices.GetDefaultAudioEndpoint(flow, eCommunications)?;
            let client2: IAudioClient2 = device.Activate(CLSCTX_ALL, None)?;
            let props = AudioClientProperties {
                cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                bIsOffload: false.into(),
                eCategory: AudioCategory_Communications,
                Options: AUDCLNT_STREAMOPTIONS_NONE,
            };
            // Older drivers refuse the category; the stream still works.
            let _ = client2.SetClientProperties(&props);
            let client: IAudioClient = client2.cast()?;
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                buffer_100ns,
                0,
                &FORMAT,
                None,
            )?;
            Ok(client)
        }
    }

    fn capture(
        stop: &AtomicBool,
        out: &Mutex<Vec<i16>>,
        fatal: &Mutex<Option<String>>,
        arabic: bool,
        notice: &(dyn Fn(String) + Send + Sync),
    ) {
        com(|| {
            let mut reopens = 0;
            while !stop.load(Ordering::SeqCst) {
                // SAFETY: COM objects on this thread; each GetBuffer is read
                // for exactly `frames` 16-bit mono samples and released.
                let r = unsafe {
                    (|| -> windows::core::Result<()> {
                        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                        let client = open(&devices, eCapture, 2_000_000)?;
                        // Windows 11 22H2+: cancel the echo of what Live plays.
                        if let Ok(aec) = client.GetService::<IAcousticEchoCancellationControl>()
                            && let Ok(render) = devices.GetDefaultAudioEndpoint(eRender, eCommunications)
                            && let Ok(id) = render.GetId()
                        {
                            let _ = aec.SetEchoCancellationRenderEndpoint(PCWSTR(id.0));
                            CoTaskMemFree(Some(id.0 as *const _));
                        }
                        let cap: IAudioCaptureClient = client.GetService()?;
                        client.Start()?;
                        freefall_windows::diag::line("live", "microphone open (communications, echo cancellation)");
                        while !stop.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            while cap.GetNextPacketSize()? > 0 {
                                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
                                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                                let n = frames as usize;
                                if let Ok(mut o) = out.lock() {
                                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                                        let len = o.len();
                                        o.resize(len + n, 0);
                                    } else {
                                        o.extend_from_slice(std::slice::from_raw_parts(data.cast::<i16>(), n));
                                    }
                                    if o.len() > MIC_BACKLOG {
                                        let drop = o.len() - MIC_BACKLOG;
                                        o.drain(..drop);
                                    }
                                }
                                cap.ReleaseBuffer(frames)?;
                            }
                        }
                        let _ = client.Stop();
                        Ok(())
                    })()
                };
                let Err(e) = r else { return };
                let code = e.code().0 as u32;
                freefall_windows::diag::line("live", &format!("microphone error 0x{code:08X}: {}", e.message()));
                match mic_problem(code) {
                    Some(MicProblem::Switched) if reopens < REOPENS => {
                        reopens += 1;
                        notice(mic_text(MicProblem::Switched, arabic).to_string());
                        std::thread::sleep(std::time::Duration::from_millis(400));
                    }
                    Some(p) => {
                        *fatal.lock().unwrap_or_else(|p| p.into_inner()) = Some(mic_text(p, arabic).to_string());
                        return;
                    }
                    None => {
                        *fatal.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!("microphone: {}", e.message()));
                        return;
                    }
                }
            }
        })
    }

    fn render(stop: &AtomicBool, queue: &Mutex<VoiceQueue>, notice: &(dyn Fn(String) + Send + Sync)) {
        com(|| {
            let mut reopens = 0;
            while !stop.load(Ordering::SeqCst) {
                // SAFETY: COM objects on this thread; each GetBuffer is
                // written for exactly the frames asked for and released.
                let r = unsafe {
                    (|| -> windows::core::Result<()> {
                        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                        // 60 ms: a barge-in silences the voice within that.
                        let client = open(&devices, eRender, 600_000)?;
                        let size = client.GetBufferSize()?;
                        let out: IAudioRenderClient = client.GetService()?;
                        client.Start()?;
                        while !stop.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            let free = size.saturating_sub(client.GetCurrentPadding()?);
                            if free == 0 {
                                continue;
                            }
                            let pcm = queue
                                .lock()
                                .map(|mut q| q.take(free as usize))
                                .unwrap_or_else(|_| vec![0; free as usize]);
                            let buf = out.GetBuffer(free)?;
                            std::ptr::copy_nonoverlapping(pcm.as_ptr(), buf.cast::<i16>(), free as usize);
                            out.ReleaseBuffer(free, 0)?;
                        }
                        let _ = client.Stop();
                        Ok(())
                    })()
                };
                let Err(e) = r else { return };
                let code = e.code().0 as u32;
                freefall_windows::diag::line("live", &format!("speaker error 0x{code:08X}: {}", e.message()));
                if code == 0x8889_0004 && reopens < REOPENS {
                    reopens += 1; // the headset changed: play on the new default
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    continue;
                }
                notice("Freefall can't play Live's voice; its words still show on screen.".into());
                return;
            }
        })
    }

    /// `text` in Windows' own offline voice (an Arabic voice when one is
    /// installed and `arabic`), as 24 kHz mono PCM16. None when Windows has
    /// no voice; the notice is then shown only.
    pub fn speak_offline(text: &str, arabic: bool) -> Option<Vec<i16>> {
        let text = text.to_string();
        std::thread::spawn(move || {
            com(|| -> windows::core::Result<Vec<i16>> {
                let synth = SpeechSynthesizer::new()?;
                if arabic {
                    for v in SpeechSynthesizer::AllVoices()? {
                        if v.Language()?.to_string().to_ascii_lowercase().starts_with("ar") {
                            synth.SetVoice(&v)?;
                            break;
                        }
                    }
                }
                let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(&text))?.join()?;
                let size = stream.Size()? as u32;
                let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
                reader.LoadAsync(size)?.join()?;
                let mut wav = vec![0u8; size as usize];
                reader.ReadBytes(&mut wav)?;
                let (rate, ch, pcm) =
                    wav_pcm16(&wav).ok_or_else(|| windows::core::Error::from_hresult(windows::core::HRESULT(-1)))?;
                Ok(to_mono(&pcm, ch, rate, RATE))
            })
        })
        .join()
        .ok()?
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn barge_in_empties_the_queue_at_once() {
        let mut q = VoiceQueue::default();
        q.push(&[1, 2, 3, 4]);
        assert_eq!(q.take(2), vec![1, 2]);
        q.cancel();
        assert!(q.is_empty());
        assert_eq!(q.take(3), vec![0, 0, 0], "silence after a barge-in");
        q.push(&vec![5; VOICE_BACKLOG + 10]);
        assert_eq!(q.len(), VOICE_BACKLOG, "bounded");
    }

    #[test]
    fn microphone_problems_in_plain_words() {
        assert_eq!(mic_problem(0x8007_0005), Some(MicProblem::Blocked));
        assert_eq!(mic_problem(0x8007_0490), Some(MicProblem::Missing));
        assert_eq!(mic_problem(0x8889_0004), Some(MicProblem::Switched));
        assert_eq!(mic_problem(0x1234), None);
        assert!(mic_text(MicProblem::Blocked, false).contains("Privacy & security"));
        assert!(mic_text(MicProblem::Blocked, true).contains("الخصوصية"));
        assert!(cap_notice(true).contains("ميزانية") && cap_notice(false).contains("budget"));
    }

    #[test]
    fn wav_is_read_and_resampled_to_24k_mono() {
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&16_000u32.to_le_bytes());
        wav.extend_from_slice(&64_000u32.to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        let frames: Vec<i16> = (0..1600).flat_map(|i| [i as i16, i as i16 + 2]).collect();
        wav.extend_from_slice(&((frames.len() * 2) as u32).to_le_bytes());
        wav.extend(frames.iter().flat_map(|s| s.to_le_bytes()));
        let (rate, ch, pcm) = wav_pcm16(&wav).unwrap();
        assert_eq!((rate, ch, pcm.len()), (16_000, 2, 3200));
        let mono = to_mono(&pcm, ch, rate, RATE);
        assert_eq!(mono.len(), 2400, "0.1 s at 24 kHz");
        assert_eq!(mono[0], 1, "the channel average");
        assert!(wav_pcm16(b"not a wav").is_none());
    }
}
