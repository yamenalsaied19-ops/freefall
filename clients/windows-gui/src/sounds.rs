//! Four short, quiet sounds, made here rather than shipped as files:
//!
//! - `Listening`: hold-to-talk started (two soft rising notes).
//! - `Heard`: hold-to-talk ended and the words are on their way (falling).
//! - `NeedsYou`: Freefall is waiting for an Allow or Deny (a gentle bell, twice).
//! - `Done`: a task finished (a short rising chord).
//!
//! They only play when Windows says notifications are welcome: not during
//! Focus Assist (Do not disturb), a full-screen game or video, or a
//! presentation (SHQueryUserNotificationState). The synthesis and WAV
//! framing are OS-neutral and tested; playing is Windows only.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    Listening,
    Heard,
    NeedsYou,
    Done,
}

pub const RATE: u32 = 44_100;
/// Peak level, well under full scale: these sit under whatever is playing.
const LEVEL: f64 = 0.22;

/// One note: frequency (Hz), start and length (ms), relative level.
struct Note(f64, u32, u32, f64);

fn notes(s: Sound) -> &'static [Note] {
    match s {
        Sound::Listening => &[Note(660.0, 0, 70, 0.8), Note(880.0, 70, 110, 1.0)],
        Sound::Heard => &[Note(880.0, 0, 70, 0.8), Note(660.0, 70, 110, 0.9)],
        Sound::NeedsYou => &[
            Note(988.0, 0, 260, 0.9),
            Note(740.0, 0, 260, 0.45),
            Note(988.0, 300, 320, 0.8),
            Note(740.0, 300, 320, 0.4),
        ],
        Sound::Done => &[
            Note(1047.0, 0, 340, 0.7),
            Note(1319.0, 60, 300, 0.6),
            Note(1568.0, 120, 260, 0.6),
        ],
    }
}

/// The sound as 16-bit mono samples at RATE.
pub fn samples(s: Sound) -> Vec<i16> {
    let ns = notes(s);
    let end_ms = ns.iter().map(|n| n.1 + n.2).max().unwrap_or(0);
    let len = (RATE as u64 * u64::from(end_ms) / 1000) as usize;
    let mut out = vec![0f64; len];
    for Note(freq, start, ms, level) in ns {
        let from = (RATE as u64 * u64::from(*start) / 1000) as usize;
        let n = (RATE as u64 * u64::from(*ms) / 1000) as usize;
        let attack = (RATE as f64 * 0.006).max(1.0);
        for i in 0..n {
            let t = i as f64 / RATE as f64;
            let left = (n - i) as f64;
            // A quick fade in, a bell-like decay, and a short fade out so
            // nothing clicks at the end.
            let env = (i as f64 / attack).min(1.0) * (-t * 9.0).exp() * (left / attack).min(1.0);
            // A little second harmonic makes it rounder than a pure sine.
            let w = (std::f64::consts::TAU * freq * t).sin() + 0.18 * (std::f64::consts::TAU * 2.0 * freq * t).sin();
            if let Some(v) = out.get_mut(from + i) {
                *v += w * env * level;
            }
        }
    }
    let peak = out.iter().fold(0f64, |m, v| m.max(v.abs())).max(1e-9);
    let k = LEVEL / peak.max(1.0) * f64::from(i16::MAX);
    out.iter().map(|v| (v * k).round() as i16).collect()
}

/// A complete in-memory WAV file (RIFF, PCM, mono, 16-bit).
pub fn wav(s: Sound) -> Vec<u8> {
    let pcm = samples(s);
    let data = (pcm.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for v in pcm {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// Play `s` now, without waiting, unless Windows asks for quiet.
#[cfg(windows)]
pub fn play(s: Sound) {
    use std::sync::OnceLock;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    use windows::Win32::UI::Shell::{QUNS_ACCEPTS_NOTIFICATIONS, SHQueryUserNotificationState};
    use windows::core::PCWSTR;

    // SAFETY: a plain query.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(state) if state == QUNS_ACCEPTS_NOTIFICATIONS => {}
        _ => return,
    }
    // SND_ASYNC with SND_MEMORY reads the buffer while it plays, so each
    // sound lives for the whole run of the app.
    static BUFFERS: [OnceLock<Vec<u8>>; 4] = [OnceLock::new(), OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let i = match s {
        Sound::Listening => 0,
        Sound::Heard => 1,
        Sound::NeedsYou => 2,
        Sound::Done => 3,
    };
    let buf = BUFFERS[i].get_or_init(|| wav(s));
    // SAFETY: `buf` is a complete WAV image that is never freed or changed.
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(buf.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

#[cfg(not(windows))]
pub fn play(_s: Sound) {}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Sound; 4] = [Sound::Listening, Sound::Heard, Sound::NeedsYou, Sound::Done];

    #[test]
    fn each_sound_is_short_quiet_and_ends_in_silence() {
        for s in ALL {
            let p = samples(s);
            let ms = p.len() as u32 * 1000 / RATE;
            assert!((150..=700).contains(&ms), "{s:?} lasts {ms} ms");
            let peak = p.iter().map(|v| v.unsigned_abs()).max().unwrap();
            assert!(
                peak > 3000 && f64::from(peak) <= LEVEL * f64::from(i16::MAX) + 1.0,
                "{s:?} peak {peak}"
            );
            assert!(p.last().unwrap().unsigned_abs() < 200, "{s:?} clicks at the end");
            assert!(p.first().unwrap().unsigned_abs() < 200, "{s:?} clicks at the start");
        }
    }

    #[test]
    fn the_sounds_differ() {
        for (i, a) in ALL.iter().enumerate() {
            for b in &ALL[i + 1..] {
                assert_ne!(samples(*a), samples(*b));
            }
        }
    }

    #[test]
    fn the_wav_header_matches_the_data() {
        let w = wav(Sound::Done);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        let riff = u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize;
        let data = u32::from_le_bytes(w[40..44].try_into().unwrap()) as usize;
        assert_eq!(riff + 8, w.len());
        assert_eq!(data + 44, w.len());
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), RATE);
    }
}
