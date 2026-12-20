//! Live mode on the client (V3 spec › Phase 4): one long brain session that
//! hears the microphone, sees the screen at 1 frame a second while Live is
//! on, and plays the agent's voice.
//!
//! Everything Live does on screen arrives as ordinary `computer.commands`
//! from the brain's `live_act`, after the brain's safety gate, and runs
//! through the same client path as a task: the tagged input backend, Esc
//! twice, takeover detection, Deny by default on confirmations, capture
//! excluding Freefall's own windows. Nothing here posts input itself.
//!
//! Zero idle cost: there is no Live session, no frame and no audio until the
//! user turns Live on, and all of it ends when Live ends.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::protocol::brain::LiveStart;
use crate::protocol::ev;
use crate::session::Client;
use crate::transport::Transport;

/// One frame a second while Live is on (the brain may use fewer).
pub const LIVE_FRAME_EVERY: Duration = Duration::from_secs(1);
/// How long one loop pass waits for the brain: short, so the microphone
/// is sent with low delay.
pub const LIVE_POLL: Duration = Duration::from_millis(20);
/// After Stop: how long to wait for the brain's live.state off.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

/// The agent's voice: play these samples (PCM16, 24 kHz, mono), or drop
/// everything queued or playing (barge-in).
#[derive(Debug, Clone, PartialEq)]
pub enum Voice {
    Play(Vec<i16>),
    Cancel,
}

pub type VoiceSink = Box<dyn FnMut(Voice) + Send>;
/// Microphone samples captured since the last call (PCM16, 24 kHz, mono).
/// Err: the microphone is gone or blocked, in plain words.
pub type MicSource = Box<dyn FnMut() -> Result<Vec<i16>, String> + Send>;

/// Why Live ended, from the brain's live.state off.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LiveEnd {
    /// "daily_cap": today's budget is spent.
    pub reason: Option<String>,
    pub error: Option<String>,
}

/// The app's side of Live: microphone, speaker, mute, and what Live may spend.
pub struct LiveIo {
    pub mic: MicSource,
    pub voice: VoiceSink,
    /// Muted: microphone samples are read and dropped, never sent.
    pub muted: Arc<AtomicBool>,
    /// "gemini-live:gemini-live-1"; None: the brain's default.
    pub provider: Option<String>,
    /// Play the agent's voice.
    pub speak: bool,
    /// What Live may spend today; None: no cap.
    pub budget_usd: Option<f64>,
}

/// Run Live on a started session until the brain ends it (live.state off),
/// the app stops it (Stop, Esc twice), or the connection closes.
pub fn live_loop<T: Transport>(c: &mut Client<T>, mut io: LiveIo) -> Result<LiveEnd, String> {
    c.set_voice(std::mem::replace(&mut io.voice, Box::new(|_| {})));
    c.send_event(
        ev::LIVE_START,
        &LiveStart {
            provider: io.provider.clone(),
            speak: Some(io.speak),
            budget_usd: io.budget_usd.map(|b| b.max(0.0)),
        },
    )?;
    let mut next_frame = Instant::now();
    let mut stop_sent: Option<Instant> = None;
    loop {
        if let Some(end) = c.live_end.take() {
            return Ok(end);
        }
        // Stop pressed (or Esc twice): ask the brain to end Live, once.
        if c.stopped() && stop_sent.is_none() {
            let _ = c.send_event(ev::LIVE_STOP, &json!({}));
            stop_sent = Some(Instant::now());
        }
        if let Some(t) = stop_sent {
            if t.elapsed() > STOP_GRACE {
                return Ok(LiveEnd::default());
            }
        } else {
            c.poll_user()?;
            if Instant::now() >= next_frame {
                c.capture_once()?;
                next_frame += LIVE_FRAME_EVERY;
                if next_frame < Instant::now() {
                    next_frame = Instant::now() + LIVE_FRAME_EVERY; // never a burst after a stall
                }
            }
            let pcm = (io.mic)()?;
            if !pcm.is_empty() && !io.muted.load(Ordering::SeqCst) {
                c.send_audio(&pcm)?;
            }
        }
        c.pump(LIVE_POLL)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_is_play_or_cancel() {
        assert_ne!(Voice::Play(vec![1]), Voice::Cancel);
    }
}
