//! Development only, never shipped: run one Drive task exactly as the app
//! does (its settings, trust level, stored keys and engine) and print what the user
//! would have been told as one line of JSON. Whatever
//! would ask the user is refused.
//!
//! `cargo run --release --example eval -- <port> <seconds> <task>`
//! `scripts/eval/run.py` runs a set of tasks and checks each on its own.

#[cfg(windows)]
fn main() {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Instant;

    use freefall_client_core::activity::Activity;
    use freefall_client_core::consent::Gate;
    use freefall_gui::settings::{self, KeyStore as _};
    use freefall_gui::{keys::CredKeys, task};

    let mut argv = std::env::args().skip(1);
    let port: u16 = argv.next().and_then(|v| v.parse().ok()).expect("port");
    let seconds: u64 = argv.next().and_then(|v| v.parse().ok()).expect("seconds");
    let text = argv.collect::<Vec<_>>().join(" ");

    let path = settings::default_path();
    let mut s = settings::load(path.as_deref());
    s.debug_frames = true; // the frames explain each failure
    assert!(
        CredKeys.get(s.provider().key_env).is_some() || s.provider().key_env.is_empty(),
        "no key stored"
    );
    freefall_windows::brain::set_extra_env(s.brain_env(&CredKeys));

    let mut a = task::args(&text, "drive", "", s.max_turns).expect("task");
    a.brain = format!("ws://127.0.0.1:{port}/v1/session");
    a.seconds = seconds;
    a.vision_read = true;

    #[derive(Default)]
    struct Seen {
        turns: u32,
        steps: Vec<String>,
        failed: Vec<String>,
        said: Vec<String>,
        verdict: Option<(String, Option<String>)>,
        standby: Vec<(f64, Option<String>)>,
        refused: Vec<String>,
        errors: Vec<String>,
        result: Option<String>,
        models: Vec<String>,
    }
    let seen = Rc::new(RefCell::new(Seen::default()));
    let trust = freefall_gui::trust::Trust {
        drive: true,
        ..s.trust()
    };
    let (sink, asked) = (seen.clone(), seen.clone());
    let stop = freefall_client_core::activity::StopHandle::new();
    let stopper = stop.clone();
    let mut more = std::env::var("EVAL_STEER").ok().filter(|t| !t.is_empty());
    let started = Instant::now();
    let ui = freefall_windows::Ui {
        consent: Gate::new(None, true, Box::new(|_| None)),
        confirmer: Some(Box::new(move |q| {
            // The app's own trust rules first (as in the app, for this level);
            // what they would ask the user is refused.
            let here = freefall_gui::trust::Where::default();
            let yes = freefall_gui::trust::decide(&trust, &Default::default(), q.category.as_deref(), &here).is_some();
            if !yes {
                asked.borrow_mut().refused.push(q.summary.clone());
            }
            yes
        })),
        drive_consent: true,
        activity: Some(Box::new(move |act| {
            let mut s = sink.borrow_mut();
            match act {
                Activity::Turn { turn, .. } => s.turns = *turn,
                Activity::Batch { steps } => s.steps.extend(steps.iter().map(|st| st.line.clone())),
                Activity::Result { ok: false, error, .. } => s.failed.push(error.clone().unwrap_or_default()),
                Activity::Workbench {
                    verb,
                    target,
                    ok,
                    summary,
                } => s
                    .steps
                    .push(format!("{verb} {} -> {ok} {summary}", target.as_deref().unwrap_or(""))),
                Activity::Say { text } => s.said.push(text.clone()),
                Activity::Verified {
                    status,
                    summary,
                    evidence,
                } => {
                    s.verdict = Some((status.clone(), summary.clone()));
                    if let Some(e) = evidence {
                        s.steps.push(format!("check {}: {:?} {:?}", e.code, e.name, e.value));
                    }
                }
                Activity::Checked { ok, evidence: e, .. } => {
                    s.steps
                        .push(format!("step check {ok} {}: {:?} {:?}", e.code, e.name, e.value));
                }
                Activity::Takeover { by } => s.steps.push(format!("interrupted by: {by}")),
                Activity::BrainError { code, message } => s.errors.push(format!("{code}: {message}")),
                Activity::Outcome { result } => s.result = Some(result.clone()),
                Activity::Model { role, model } => s.models.push(format!("{role}={model}")),
                Activity::Standby {
                    active: true,
                    result,
                    summary,
                } => {
                    // The user would now speak (EVAL_STEER, once) or stop.
                    s.standby.push((started.elapsed().as_secs_f64(), result.clone()));
                    s.verdict = Some((result.clone().unwrap_or_default(), summary.clone()));
                    match more.take() {
                        Some(text) => stopper.request_steer(&text),
                        None => stopper.request_stop(),
                    }
                }
                _ => {}
            }
        })),
        stop: Some(stop),
        before_input: None,
        aim: None,
        draw: None,
        glide_ms: s.glide_ms(),
        speech: None,
        expect_engine: None,
    };
    let mut log = Vec::new();
    let run = freefall_windows::run_real(&a, ui, |l| log.push(l));
    let s = seen.borrow();
    let out = serde_json::json!({
        "seconds": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        "ended": run.as_ref().err().map(|e| e.lines().next().unwrap_or("").to_string()),
        "result": s.result, "turns": s.turns, "steps": s.steps, "failed_steps": s.failed, "said": s.said,
        "verdict": s.verdict, "standby": s.standby, "refused": s.refused, "errors": s.errors, "models": s.models,
        "log": log.iter().filter(|l| l.contains("window in front")).collect::<Vec<_>>(),
    });
    println!("{out}");
}

#[cfg(not(windows))]
fn main() {}
