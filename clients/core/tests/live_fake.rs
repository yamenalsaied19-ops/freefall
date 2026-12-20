//! Live on the client against a scripted brain in memory (fake OS backends):
//! capabilities, live.start with the budget, 1 fps frames, microphone up,
//! agent voice down, barge-in, mute, Stop, and the end at the daily cap.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::live::{LiveEnd, LiveIo, Voice, live_loop};
use freefall_client_core::media::{self, MediaKind};
use freefall_client_core::protocol::*;
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// Text events and media kinds the client sent within `d`.
    fn drain(&mut self, d: Duration) -> (Vec<(String, Value)>, Vec<u8>) {
        let (mut text, mut media) = (vec![], vec![]);
        let end = Instant::now() + d;
        while Instant::now() < end {
            match self.0.recv(Duration::from_millis(10)).unwrap() {
                Some(Incoming::Text(t)) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    text.push((v["type"].as_str().unwrap().to_string(), v["data"].clone()));
                }
                Some(Incoming::Binary(b)) => media.push(media::decode(&b).unwrap().0 as u8),
                Some(Incoming::Closed) => break,
                None => {}
            }
        }
        (text, media)
    }
}

type Played = Arc<Mutex<Vec<Voice>>>;
type Running = std::thread::JoinHandle<(LiveEnd, Vec<String>)>;

/// (the client's Live loop, the brain's end, voice played, mute, Stop).
fn live(budget: Option<f64>) -> (Running, Brain, Played, Arc<AtomicBool>, Arc<AtomicBool>) {
    let (client_end, brain_end) = mem_pair();
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    cfg.live = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let played: Played = Arc::new(Mutex::new(vec![]));
    let muted = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let (p, m, st) = (played.clone(), muted.clone(), stop.clone());
    let handle = std::thread::spawn(move || {
        let (backends, _h) = fakes::backends(None);
        let mut c = Client::new(cfg, client_end, backends);
        let h = c.stop_handle();
        c.start(Duration::from_secs(1)).unwrap();
        let io = LiveIo {
            // 40 ms of a quiet tone each call.
            mic: Box::new(|| {
                std::thread::sleep(Duration::from_millis(5));
                Ok(vec![100i16; 960])
            }),
            voice: Box::new(move |v| p.lock().unwrap().push(v)),
            muted: m,
            provider: Some("gemini-live:gemini-live-1".into()),
            speak: true,
            budget_usd: budget,
        };
        // The app's Stop, from another thread.
        std::thread::spawn(move || {
            while !st.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            h.request_stop();
        });
        let end = live_loop(&mut c, io).unwrap();
        (end, c.log.clone())
    });
    (handle, brain, played, muted, stop)
}

#[test]
fn live_streams_mic_and_frames_plays_voice_and_ends_at_the_cap() {
    let (handle, mut brain, played, muted, _stop) = live(Some(1.25));
    let (text, _) = brain.drain(Duration::from_millis(200));
    let create = &text.iter().find(|(k, _)| k == "session.create").unwrap().1;
    let caps: Vec<&str> = create["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(caps.contains(&"live") && caps.contains(&"voice.out"), "{caps:?}");
    let start = &text.iter().find(|(k, _)| k == "live.start").unwrap().1;
    assert_eq!(
        start,
        &json!({"provider": "gemini-live:gemini-live-1", "speak": true, "budget_usd": 1.25})
    );
    brain.say(
        "live.state",
        json!({"on": true, "provider": "gemini-live:gemini-live-1", "fps": 1, "audio_rate": 24000}),
    );
    // About two seconds: microphone frames all along, a screen frame a second.
    let (_, media) = brain.drain(Duration::from_millis(2100));
    let frames = media.iter().filter(|k| **k == MediaKind::ScreenFrame as u8).count();
    let audio = media.iter().filter(|k| **k == MediaKind::AudioIn as u8).count();
    assert!((2..=3).contains(&frames), "1 fps: {frames} frames in 2.1 s");
    assert!(audio > 20, "the microphone streams: {audio}");
    // The agent's voice is played; the user talking over it drops it.
    let pcm: Vec<u8> = [7i16, -7].iter().flat_map(|s| s.to_le_bytes()).collect();
    brain
        .0
        .send_binary(media::encode(MediaKind::VoiceOut, 2.0, 1, &pcm))
        .unwrap();
    brain.say("live.activity", json!({"who": "user", "active": true}));
    brain.drain(Duration::from_millis(150));
    assert_eq!(*played.lock().unwrap(), vec![Voice::Play(vec![7, -7]), Voice::Cancel]);
    // Muted: no microphone audio at all.
    muted.store(true, Ordering::SeqCst);
    brain.drain(Duration::from_millis(100));
    let (_, media) = brain.drain(Duration::from_millis(400));
    assert!(!media.contains(&(MediaKind::AudioIn as u8)), "muted sends nothing");
    // The brain ends Live at the cap: the loop ends, with the reason.
    brain.say(
        "live.state",
        json!({"on": false, "provider": "gemini-live:gemini-live-1", "reason": "daily_cap", "error": "Today's budget is used up, so Live stopped."}),
    );
    let (end, _) = handle.join().unwrap();
    assert_eq!(end.reason.as_deref(), Some("daily_cap"));
    // Zero idle cost: nothing more is sent after Live ended.
    let (_, media) = brain.drain(Duration::from_millis(1200));
    assert!(media.is_empty());
}

#[test]
fn stop_asks_the_brain_to_end_live_then_ends() {
    let (handle, mut brain, _played, _muted, stop) = live(None);
    let (text, _) = brain.drain(Duration::from_millis(200));
    let start = &text.iter().find(|(k, _)| k == "live.start").unwrap().1;
    assert!(start.get("budget_usd").is_none(), "no cap: no budget");
    brain.say("live.state", json!({"on": true}));
    brain.drain(Duration::from_millis(100));
    stop.store(true, Ordering::SeqCst);
    let (text, _) = brain.drain(Duration::from_millis(300));
    assert!(text.iter().any(|(k, _)| k == "live.stop"), "{text:?}");
    brain.say("live.state", json!({"on": false}));
    let (end, _) = handle.join().unwrap();
    assert_eq!(end, LiveEnd::default());
}
