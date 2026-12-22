//! A whole client session against a scripted brain in memory, with the fake
//! OS backends. Nothing on this machine is captured or touched.

use std::time::{Duration, Instant};

use freefall_client_core::backend::{AxAction, FocusRead, FrontWindow, Input};
use freefall_client_core::fakes::{self, FakeHandles};
use freefall_client_core::media;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{AxNode, CaptureScope, TargetBinding};
use freefall_client_core::protocol::*;
use freefall_client_core::safety::{ConfirmPolicy, Decision, UserEvent, UserEventKind};
use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
use freefall_client_core::{Client, ClientConfig};
use serde_json::{Value, json};

const APP: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const T: Duration = Duration::from_millis(200);

struct Brain(MemTransport);

impl Brain {
    fn say(&mut self, kind: &str, data: Value) {
        let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
        self.0.send_text(env.to_string()).unwrap();
    }
    /// The next text event from the client (binary frames are returned as `media`).
    fn next(&mut self) -> (String, Value) {
        match self.0.recv(T).unwrap().expect("client sent nothing") {
            Incoming::Text(t) => {
                let v: Value = serde_json::from_str(&t).unwrap();
                (v["type"].as_str().unwrap().to_string(), v["data"].clone())
            }
            Incoming::Binary(b) => {
                let (kind, ts, seq, _) = media::decode(&b).unwrap();
                ("media".into(), json!({"kind": kind as u8, "ts": ts, "seq": seq}))
            }
            Incoming::Closed => panic!("closed"),
        }
    }
    fn expect(&mut self, kind: &str) -> Value {
        let (k, d) = self.next();
        assert_eq!(k, kind, "{d}");
        d
    }
    fn idle(&mut self) -> bool {
        self.0.recv(Duration::from_millis(20)).unwrap().is_none()
    }
    /// The next `kind` event if one has arrived; other events are skipped.
    fn try_expect(&mut self, kind: &str) -> Option<Value> {
        while let Some(Incoming::Text(t)) = self.0.recv(Duration::from_millis(5)).unwrap() {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["type"] == json!(kind) {
                return Some(v["data"].clone());
            }
        }
        None
    }
}

fn session(mode: Mode, private: bool) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(private.then_some(APP));
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = mode;
    if private {
        cfg.scope = CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "FixtureApp".into(),
        };
    }
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert_eq!(create["mode"], json!(mode.as_str()));
    (c, brain, handles)
}

fn command(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    c.pump(T).unwrap();
    brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone()
}

fn button(title: &str, rect: [i64; 4], enabled: bool) -> AxNode {
    AxNode {
        role: "button".into(),
        title: Some(title.into()),
        enabled,
        owner: Some(APP),
        rect,
        ..Default::default()
    }
}

#[test]
fn frames_say_they_were_captured_after_the_inputs_before_them() {
    // The brain's settle counts a frame captured after a command's `at` as
    // showing that command, even when the frame beats the acknowledgement.
    let (mut c, mut brain, _h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let first = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"}]),
    );
    let at = r[0]["at"].as_f64().unwrap();
    assert!(first <= at);
    std::thread::sleep(Duration::from_millis(2));
    assert!(c.capture_once().unwrap());
    let ts = brain.expect("media")["ts"].as_f64().unwrap();
    let captured = brain.expect("media.frame.meta")["captured"].as_f64().unwrap();
    assert!(at < captured && captured <= ts, "{at} < {captured} <= {ts}");
}

#[test]
fn commands_inherit_the_batch_frame_unless_they_name_their_own() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], 1);
    brain.expect(ev::FRAME_META);
    let mut send = |batch| {
        brain.say(ev::COMMANDS, batch);
        c.pump(T).unwrap();
        brain.expect(ev::COMMAND_RESULTS)["results"].take()
    };

    let results = send(json!({"frame_seq": 1, "cmds": [
        {"cmd_id": "batch", "line": "click 10 20"},
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 99},
        {"cmd_id": "own", "line": "click 10 20", "frame_seq": 0, "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true, "{results}");
    assert_eq!(results[0]["observed"]["planned"][0], "mouse_move 10.5 20.5");
    assert_eq!(results[1]["ok"], true);
    assert_eq!(results[2]["error"], "no_frame_mapping");

    let results = send(json!({"frame_seq": 99, "cmds": [
        {"cmd_id": "override", "line": "click 10 20", "frame_seq": 1},
        {"cmd_id": "unavailable", "line": "click 10 20", "seq": 1}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");

    let results = send(json!({"cmds": [
        {"cmd_id": "legacy", "line": "click 10 20", "seq": 1},
        {"cmd_id": "missing", "line": "click 10 20"}
    ]}));
    assert_eq!(results[0]["ok"], true);
    assert_eq!(results[1]["error"], "no_frame_mapping");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn full_screen_dry_run_plans_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert!(c.capture_once().unwrap());
    assert_eq!(brain.expect("media")["seq"], json!(1));
    let meta = brain.expect("media.frame.meta");
    assert_eq!((meta["width"].clone(), meta.get("region")), (json!(1280), None));
    assert!(brain.idle(), "no element table without a bound target");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 640 360", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c2", "line": "type \"hello\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c3", "line": "say \"hi\"", "frame_seq": 1, "mode": "dry-run"},
            {"cmd_id": "c4", "line": "click 640 360", "frame_seq": 99, "mode": "dry-run"},
            {"cmd_id": "c5", "line": "click 640 360", "frame_seq": 1, "mode": "drive"},
            {"cmd_id": "c6", "line": "press #1", "frame_seq": 1, "mode": "dry-run", "element": {"table": "t1", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("dry-run"));
    assert_eq!(
        r[0]["observed"]["planned"],
        json!(["mouse_move 640.5 360.5", "mouse_down left", "mouse_up left"])
    );
    assert_eq!(r[1]["observed"]["planned"], json!(["unicode 5 chars"]));
    assert_eq!(r[2]["observed"]["via"], json!("noop"));
    assert_eq!(r[3]["error"], json!("no_frame_mapping"));
    assert!(r[4]["error"].as_str().unwrap().starts_with("bad_command: mode drive"));
    assert_eq!(r[5]["error"], json!("no_target_app"));
    assert!(h.posted.borrow().is_empty(), "dry-run never posts");
    assert!(h.ax_reads.borrow().is_empty(), "no app is read without a target");
}

#[test]
fn confirmations_are_denied_and_queries_never_read_other_apps() {
    let (mut c, mut brain, h) = session(Mode::DryRun, false);
    assert_eq!(c.cfg.confirm, ConfirmPolicy::Deny);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("confirm.reply"),
        json!({"confirm_id": "k1", "approved": false})
    );
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("ax.result"),
        json!({"query_id": "q1", "app": null, "elements": []})
    );
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn private_background_session_acts_on_the_target_without_the_pointer() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([
        button("Search", [600, 300, 80, 30], true),
        button("Later", [100, 100, 80, 30], false),
    ]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["region"], json!([92.0, 92.0, 816.0, 516.0]));
    assert_eq!(meta["windows"], json!(1));
    let table = brain.expect("ax.elements");
    assert_eq!(table["table"], json!("t1"));
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["enabled"], json!(false));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert_eq!(brain.expect("ax.elements")["unchanged"], json!(true));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "type #1 \"Jev\"", "frame_seq": 2, "mode": "background", "element": el(1)},
            {"cmd_id": "c3", "line": "press #2", "frame_seq": 2, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 2, "mode": "background", "element": {"table": "t9", "n": 1}},
            {"cmd_id": "c5", "line": "click 10 10", "frame_seq": 2, "mode": "background"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[1]["observed"]["via"], json!("ax-insert"));
    assert_eq!(r[2]["error"], json!("element_disabled"));
    assert_eq!(r[3]["error"], json!("stale_target"));
    assert_eq!(r[4]["observed"]["via"], json!("pid-events"));
    assert_eq!(h.acted.borrow().len(), 2);
    assert!(h.posted.borrow().iter().all(|(m, _)| *m == Mode::Background));

    // The element moved: the old table no longer holds.
    h.tree.borrow_mut()[0].rect = [10, 10, 80, 30];
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c6", "line": "press #1", "frame_seq": 2, "mode": "background", "element": el(1)}]),
    );
    assert_eq!(r[0]["error"], json!("stale_target"));
    // Queries answer with the target's elements only.
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    let res = brain.expect("ax.result");
    assert_eq!(res["app"], json!("FixtureApp"));
    assert_eq!(res["elements"].as_array().unwrap().len(), 2);
    assert!(h.ax_reads.borrow().iter().all(|b| *b == APP));
}

#[test]
fn background_refuses_focus_stealing_element_lines_and_says_why() {
    // #747: in Background mode a focus line, or a press on a text field (which
    // focuses it), would pull the target to the front. The client refuses it
    // before the backend is called, and the refusal goes back to the brain as
    // a failed result with a reason, never dropped.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let field = AxNode {
        role: "field".into(),
        title: Some("Name".into()),
        enabled: true,
        owner: Some(APP),
        rect: [300, 400, 200, 30],
        ..Default::default()
    };
    h.tree
        .borrow_mut()
        .extend([button("Search", [600, 300, 80, 30], true), field]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let table = brain.expect("ax.elements");
    assert_eq!(table["elements"][0]["title"], json!("Search"));
    assert_eq!(table["elements"][1]["role"], json!("field"));

    let el = |n| json!({"table": "t1", "n": n});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "focus #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c2", "line": "press #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c3", "line": "focus #2", "frame_seq": 1, "mode": "background", "element": el(2)},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "background", "element": el(1)},
            {"cmd_id": "c5", "line": "type #2 \"Ada\"", "frame_seq": 1, "mode": "background", "element": el(2)},
        ]),
    );
    assert_eq!(r.len(), 5, "every line gets a result: {r:?}");
    for (i, id) in ["c1", "c2", "c3"].iter().enumerate() {
        assert_eq!(r[i]["cmd_id"], json!(id));
        assert_eq!(r[i]["ok"], json!(false), "{id} is refused: {}", r[i]);
        let why = r[i]["error"].as_str().expect("a refusal carries its reason");
        assert!(why.starts_with("background_focus: "), "{why}");
        assert!(why.contains("Drive mode"), "the reason says what to do instead: {why}");
    }
    // Pressing a button and typing into a field still run in Background.
    assert_eq!(r[3]["observed"]["via"], json!("ax-press"));
    assert_eq!(r[4]["observed"]["via"], json!("ax-insert"));
    let acted = h.acted.borrow();
    assert_eq!(acted.len(), 2, "the refused lines never reached the backend: {acted:?}");
    assert!(acted.iter().all(|(_, a)| *a != AxAction::Focus));
}

#[test]
fn private_capture_stops_for_good_when_the_pid_is_reused() {
    let (mut c, mut brain, h) = session(Mode::DryRun, true);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    h.alive.borrow_mut().insert(APP.pid, 999); // same pid, another process
    assert!(!c.capture_once().unwrap());
    h.alive.borrow_mut().insert(APP.pid, APP.start_time);
    assert!(!c.capture_once().unwrap(), "latched");
    assert!(brain.idle(), "nothing sent after the guard tripped");
    assert_eq!(*h.grabs.borrow(), 2);
    assert!(c.log.iter().any(|l| l.contains("pid was reused")));
}

#[test]
fn escape_twice_nacks_and_stops_every_later_command() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    assert_eq!(c.on_user_event(esc(1.0)).unwrap(), Decision::Ignore);
    assert_eq!(c.on_user_event(esc(1.4)).unwrap(), Decision::KillAll);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": [], "released": []})
    );
    assert!(c.stopped());
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.posted.borrow().is_empty());
    assert!(!c.capture_once().unwrap());
}

#[test]
fn guide_mode_refuses_every_acting_command_and_posts_nothing() {
    let (mut c, mut brain, h) = session(Mode::Guide, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let el = json!({"table": "t1", "n": 1});
    // A brain (buggy or compromised) sending acting lines in guide: every one refused here.
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "press return", "frame_seq": 1},
            {"cmd_id": "c3", "line": "type \"hi\"", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c4", "line": "press #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c5", "line": "focus #1", "frame_seq": 1, "mode": "guide", "element": el},
            {"cmd_id": "c6", "line": "scroll 10 10 0 3", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c7", "line": "say \"It is the blue button\"", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    for res in &r[..6] {
        assert_eq!(res["ok"], json!(false), "{res}");
        assert_eq!(res["error"], json!("bad_command: guide mode never acts"), "{res}");
    }
    assert_eq!(r[6]["observed"]["via"], json!("noop"), "say is not input");
    assert!(h.posted.borrow().is_empty(), "nothing posted in guide");
    assert!(h.acted.borrow().is_empty(), "no accessibility action in guide");
}

#[test]
fn windows_private_session_announces_the_selected_display_before_the_first_frame() {
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};

    struct Screens(fakes::FakeCapture);

    impl Capture for Screens {
        fn displays(&self) -> Vec<DisplayInfo> {
            let screen = |id, origin| DisplayInfo {
                id,
                origin,
                ..self.0.display.clone()
            };
            vec![
                screen(1, [0.0, 0.0]),
                screen(3, [1280.0, 0.0]),
                screen(7, [-1280.0, -200.0]),
            ]
        }
        fn display_bounds(&self, display: u32) -> Option<[f64; 4]> {
            let d = self.displays().into_iter().find(|d| d.id == display)?;
            Some([d.origin[0], d.origin[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            vec![WindowInfo {
                owner: APP,
                rect: [-1280.0, -200.0, 1280.0, 800.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.0.grab(display, plan)
        }
    }

    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Screens(fakes::FakeCapture {
        owner: Some(APP),
        ..Default::default()
    }));
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 7,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    let create: SessionCreate = serde_json::from_value(brain.expect("session.create")).unwrap();
    assert_eq!(create.displays.iter().map(|d| d.id).collect::<Vec<_>>(), [7, 1, 3]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    let meta = brain.expect("media.frame.meta");
    assert_eq!(meta["display"], 7);
    assert_eq!(meta["region"], json!([-1280.0, -200.0, 1280.0, 800.0]));
    brain.expect("ax.elements");
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "p", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert_eq!(r[0]["observed"]["planned"][0], "mouse_move -1269.5 -189.5");
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn each_capture_cycle_reads_the_live_display_layout() {
    // Public #748: a monitor moved after startup. The session refreshes the
    // layout before it reads bounds, so the frame's region follows the
    // monitor instead of the startup coordinates (Private mode found no
    // target window there before).
    use freefall_client_core::backend::{Capture, Frame};
    use freefall_client_core::privacy::{CapturePlan, WindowInfo};
    use std::cell::Cell;
    use std::rc::Rc;

    struct Moving {
        inner: fakes::FakeCapture,
        /// Where the OS has the monitor now; `live` catches up on refresh.
        os: Rc<Cell<[f64; 2]>>,
        live: [f64; 2],
    }

    impl Capture for Moving {
        fn refresh(&mut self) {
            self.live = self.os.get();
        }
        fn displays(&self) -> Vec<DisplayInfo> {
            vec![DisplayInfo {
                origin: self.live,
                ..self.inner.display.clone()
            }]
        }
        fn display_bounds(&self, _display: u32) -> Option<[f64; 4]> {
            let d = &self.inner.display;
            Some([self.live[0], self.live[1], d.width_pt, d.height_pt])
        }
        fn windows(&self) -> Vec<WindowInfo> {
            // Windows are always read live, as on Windows.
            let o = self.os.get();
            vec![WindowInfo {
                owner: APP,
                rect: [o[0] + 10.0, o[1] + 10.0, 400.0, 300.0],
                on_screen: true,
            }]
        }
        fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String> {
            self.inner.grab(display, plan)
        }
    }

    let os = Rc::new(Cell::new([0.0, 0.0]));
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "test"}));
    let (mut backends, _h) = fakes::backends(Some(APP));
    backends.capture = Box::new(Moving {
        inner: fakes::FakeCapture {
            owner: Some(APP),
            ..Default::default()
        },
        os: os.clone(),
        live: [0.0, 0.0],
    });
    let mut cfg = ClientConfig::new("freefall-windows/0.1");
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([2.0, 2.0, 416.0, 316.0])
    );
    brain.expect("ax.elements");

    // The user moves the monitor 1280 points right and 200 down. The
    // window keeps its place on it; the region (8 points of padding)
    // follows.
    os.set([1280.0, 200.0]);
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    assert_eq!(
        brain.expect("media.frame.meta")["region"],
        json!([1282.0, 202.0, 416.0, 316.0])
    );
}

#[test]
fn session_create_carries_the_platform() {
    let (client_end, brain_end) = mem_pair();
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(
        ClientConfig::new("freefall-windows/0.1"),
        client_end,
        fakes::backends(None).0,
    );
    c.start(Duration::from_secs(1)).unwrap();
    assert_eq!(brain.expect("session.create")["platform"], json!("windows"));
    let (_, mut brain2) = {
        let (client_end, brain_end) = mem_pair();
        let mut b = Brain(brain_end);
        b.say("session.created", json!({"session": "s_2", "brain": "freefall/0.2"}));
        let mut c = Client::new(
            ClientConfig::new("freefall-test/0.1"),
            client_end,
            fakes::backends(None).0,
        );
        c.start(Duration::from_secs(1)).unwrap();
        (c, b)
    };
    assert_eq!(
        brain2.expect("session.create").get("platform"),
        None,
        "absent means macos"
    );
}

fn drive_session() -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (backends, handles) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = true;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, handles)
}

fn cmd(id: &str, line: &str) -> Value {
    json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive"})
}

/// A monitor that hands out one batch of user events per poll, in order.
fn monitor(polls: Vec<Vec<UserEvent>>) -> Box<dyn FnMut() -> Vec<UserEvent>> {
    let mut polls = polls.into_iter();
    Box::new(move || polls.next().unwrap_or_default())
}

const CLICK: UserEvent = UserEvent {
    kind: UserEventKind::MouseDown,
    tag: 0,
    t: 1.0,
};

fn esc(t: f64) -> UserEvent {
    UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    }
}

#[test]
fn escape_twice_releases_what_the_agent_holds() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    assert_eq!(h.held.borrow().names(), ["control", "mouse_left"]);
    c.on_user_event(esc(1.0)).unwrap();
    // The first Esc while the agent holds keys is already a takeover: it lets go.
    let first = brain.expect("computer.input.nack");
    assert_eq!(first["scope"], json!("user-input"));
    assert_eq!(first["released"], json!(["control", "mouse_left"]));
    assert_eq!(c.on_user_event(esc(1.3)).unwrap(), Decision::KillAll);
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert!(h.held.borrow().is_empty());
    let posted = h.posted.borrow();
    let tail: Vec<String> = posted.iter().rev().take(2).map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        tail,
        ["key_up control", "mouse_up left"],
        "button up, then the key, actually posted"
    );
}

#[test]
fn a_stop_mid_drag_lets_go_where_the_button_went_down() {
    // Esc twice, a takeover or exit while the agent drags: letting go over
    // whatever the pointer was dragged onto would fire it.
    let lines = ["move 10 72", "hold mouse", "move 640 360"];
    for stop in ["esc", "exit"] {
        let (mut c, mut brain, h) = drive_session();
        let batch: Vec<Value> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| cmd(&format!("c{i}"), l))
            .collect();
        let r = command(&mut brain, &mut c, json!(batch));
        assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
        let down = h.posted.borrow()[0].1.to_string(); // the move before the button went down
        if stop == "esc" {
            c.on_user_event(esc(1.0)).unwrap();
        } else {
            drop(c);
        }
        let posted = h.posted.borrow();
        let tail: Vec<String> = posted.iter().rev().take(2).rev().map(|(_, e)| e.to_string()).collect();
        assert_eq!(tail, [down.as_str(), "mouse_up left"], "{stop}");
        assert!(h.held.borrow().is_empty());
    }
    // The brain's own `release all` ends the drag where the pointer is.
    let (mut c, mut brain, h) = drive_session();
    let mut batch: Vec<Value> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| cmd(&format!("c{i}"), l))
        .collect();
    batch.push(cmd("c9", "release all"));
    command(&mut brain, &mut c, json!(batch));
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(posted.len(), 4, "{posted:?}"); // no move back
    assert_eq!(posted[3], "mouse_up left");
}

#[test]
fn takeover_fires_while_a_batch_runs_and_the_rest_never_runs() {
    let (mut c, mut brain, h) = drive_session();
    // Nothing before c1; the user clicks before c2.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "press a"), cmd("c3", "press b")]}),
    );
    c.pump(T).unwrap();
    let nack = brain.expect("computer.input.nack");
    assert_eq!(
        nack,
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(results[0]["ok"], json!(true));
    for r in &results[1..] {
        assert_eq!(r["error"], json!("bad_command: interrupted by the user"));
    }
    let keys: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    assert_eq!(
        keys,
        ["key_down shift", "key_up shift"],
        "c2 and c3 never posted, shift let go"
    );
}

#[test]
fn escape_twice_mid_batch_stops_before_the_next_command_in_any_mode() {
    // Background: takeover is off, Esc twice still stops the batch at once.
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![esc(1.0), esc(1.2)]]));
    let bg = |id: &str, n: u32| json!({"cmd_id": id, "line": format!("click {n} {n}"), "frame_seq": 1, "mode": "background"});
    brain.say(
        "computer.commands",
        json!({"cmds": [bg("c1", 10), bg("c2", 20), bg("c3", 30)]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(c.stopped());
    assert_eq!(h.posted.borrow().len(), 3, "only c1's move, down and up");
    // Every later batch is refused.
    let r = command(&mut brain, &mut c, json!([bg("c4", 40)]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
    assert_eq!(h.posted.borrow().len(), 3);
}

#[test]
fn the_runner_loop_sees_takeover_while_the_agent_holds_a_key() {
    // Between brain messages nothing is in flight; a held key still makes the agent busy.
    let (mut c, mut brain, h) = drive_session();
    command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Interrupt);
    assert_eq!(brain.expect("computer.input.nack")["released"], json!(["control"]));
    assert!(h.held.borrow().is_empty());
    // Nothing held, nothing in flight: a click is the user's own business.
    c.set_user_monitor(monitor(vec![vec![CLICK]]));
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
}

#[test]
fn background_mode_never_takes_over_but_esc_twice_still_stops() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK], vec![CLICK]]));
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([bg("c1", "click 10 10"), bg("c2", "click 20 20")]),
    );
    assert!(
        r.iter().all(|r| r["ok"] == json!(true)),
        "the user keeps working elsewhere: {r:?}"
    );
    assert_eq!(h.posted.borrow().len(), 6);
    c.set_user_monitor(monitor(vec![vec![esc(2.0), esc(2.2)]]));
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    assert!(c.stopped());
}

#[test]
fn a_failed_post_releases_and_so_do_release_all_and_exit() {
    let (mut c, mut brain, h) = drive_session();
    // Windows cuts the post short after the first event of `press control+c`.
    *h.fail_after.borrow_mut() = Some(1);
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press control+c")]));
    assert_eq!(r[0]["ok"], json!(false));
    assert!(h.held.borrow().is_empty(), "control was let go");
    assert!(
        h.released.borrow().contains(&vec!["control".to_string()]),
        "{:?}",
        h.released.borrow()
    );
    assert_eq!(h.posted.borrow().last().unwrap().1.to_string(), "key_up control");
    // `release all` lets go of everything.
    command(&mut brain, &mut c, json!([cmd("c2", "hold shift")]));
    let r = command(&mut brain, &mut c, json!([cmd("c3", "release all")]));
    assert_eq!(r[0]["observed"]["released"], json!(["shift"]));
    // Exit (or an error unwinding the client) lets go too.
    command(&mut brain, &mut c, json!([cmd("c4", "hold option")]));
    drop(c);
    assert_eq!(h.released.borrow().last().unwrap(), &vec!["option".to_string()]);
    assert!(h.held.borrow().is_empty());
}

#[test]
fn open_is_planned_in_dry_run_and_never_leaves_the_target() {
    let open = |name: &str, mode: &str| json!([{"cmd_id": "c1", "line": format!("open \"{name}\""), "frame_seq": 1, "mode": mode}]);
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let r = command(&mut brain, &mut c, open("Notepad", "dry-run"));
    assert_eq!(r[0]["observed"], json!({"via": "dry-run", "planned": ["open"]}));
    let (mut c, mut brain, h) = session(Mode::Background, true);
    let r = command(&mut brain, &mut c, open("Notepad", "background"));
    assert_eq!(r[0]["error"], json!("off_target_app"));
    let r = command(&mut brain, &mut c, open("fixtureapp.exe", "background"));
    assert_eq!(
        r[0]["error"],
        json!("bad_command: this client cannot open apps or folders yet")
    );
    assert!(h.posted.borrow().is_empty());
}

#[test]
fn client_state_never_names_another_app() {
    let (mut c, mut brain, _) = session(Mode::DryRun, true);
    let other = TargetBinding { pid: 7, start_time: 7 };
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(other)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], Value::Null);
    c.send_state(vec![], Point { x: 1.0, y: 2.0 }, Some(APP)).unwrap();
    assert_eq!(brain.expect("client.state")["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_wait_holds_back_later_commands_and_the_session_stays_responsive() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    let ids = |v: Value| -> Vec<Value> {
        let results = v["results"].as_array().unwrap();
        results.iter().map(|r| r["cmd_id"].clone()).collect()
    };
    let start = Instant::now();
    let line = |id: &str, line: &str| json!({"cmd_id": id, "line": line});
    brain.say(
        "computer.commands",
        json!({"cmds": [line("c1", "say \"a\""), line("c2", "wait 150"), line("c3", "say \"b\"")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(ids(brain.expect("computer.command.results")), ["c1"]);
    // Frames, queries and more commands are handled while it waits.
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.say("ax.query", json!({"query_id": "q1"}));
    c.pump(T).unwrap();
    brain.expect("ax.result");
    brain.say("computer.commands", json!({"cmds": [line("c4", "say \"c\"")]}));
    c.pump(T).unwrap();
    assert!(brain.idle(), "c4 keeps its place in the queue");
    while c.results.len() < 4 {
        c.pump(Duration::from_secs(5)).unwrap(); // returns when the wait is over, not after 5 s
    }
    let took = start.elapsed();
    assert!(
        took >= Duration::from_millis(150) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!(ids(brain.expect("computer.command.results")), ["c2", "c3", "c4"]);
}

#[test]
fn stop_cuts_a_wait_short_and_drops_what_follows() {
    let batch = json!({"cmds": [cmd("c1", "hold shift"), cmd("c2", "wait 60"), cmd("c3", "press a")]});
    let (mut c, mut brain, h) = drive_session();
    brain.say("computer.commands", batch.clone());
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    assert_eq!(c.on_user_event(CLICK).unwrap(), Decision::Interrupt);
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "user-input", "cmd_ids": ["c2", "c3"], "released": ["shift"]})
    );
    let refused = brain.expect("computer.command.results")["results"].clone();
    assert_eq!(refused[1]["error"], json!("bad_command: interrupted by the user"));

    // The brain ends the task: nothing is sent back, and Shift comes up.
    brain.say("computer.commands", batch);
    c.pump(T).unwrap();
    brain.expect("computer.command.results");
    brain.say("computer.label.updated", json!({"label": "Paused"}));
    std::thread::sleep(Duration::from_millis(80)); // the wait is over too, but the task ended first
    c.pump(T).unwrap();
    c.pump(Duration::ZERO).unwrap();
    assert!(brain.idle());
    let posted: Vec<String> = h.posted.borrow().iter().map(|(_, e)| e.to_string()).collect();
    let once = ["key_down shift", "key_up shift"];
    assert_eq!(posted, [once, once].concat(), "never `press a`");
}

/// Accept a move between refusals. Leave input classification to the session.
struct OffTargetInput {
    inner: Box<dyn Input>,
    error: &'static str,
}

impl Input for OffTargetInput {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        if matches!(events, [PlannedEvent::MouseMove { .. }]) {
            self.inner.post(events, mode, target)
        } else {
            Err(self.error.into())
        }
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.inner.release_all()
    }
}

fn off_target_session(client: &str, mode: Mode, error: &'static str) -> (Client<MemTransport>, Brain, FakeHandles) {
    let (client_end, brain_end) = mem_pair();
    let (mut backends, h) = fakes::backends(Some(APP));
    backends.input = Box::new(OffTargetInput {
        inner: backends.input,
        error,
    });
    let mut cfg = ClientConfig::new(client);
    cfg.mode = mode;
    cfg.drive_consent = mode == Mode::Drive;
    cfg.scope = CaptureScope::Private {
        display: 1,
        binding: APP,
        name: "FixtureApp".into(),
    };
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(T).unwrap();
    brain.expect("session.create");
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    (c, brain, h)
}

#[test]
fn background_off_target_window_refusals_get_distinct_local_hints() {
    let (mut c, mut brain, h) = off_target_session("freefall-windows/0.1", Mode::Background, "off_target_window");
    let bg = |id: &str, line: &str| json!({"cmd_id": id, "line": line, "frame_seq": 1, "mode": "background"});
    let r = command(
        &mut brain,
        &mut c,
        json!([
            bg("p1", "click 10 20"),
            bg("ok", "move 30 40"),
            bg("k1", r#"type "search words""#),
            bg("k2", "press return"),
            bg("p2", "scroll 20 30 0 1"),
        ]),
    );
    assert_eq!(r.len(), 5);
    for (res, id) in r.iter().zip(["p1", "ok", "k1", "k2", "p2"]) {
        assert_eq!(res["cmd_id"], id);
        assert_eq!(res["ok"], id == "ok");
        if id == "ok" {
            assert_eq!(res["observed"]["via"], "pid-events");
        } else {
            assert_eq!(res["error"], "off_target_window");
            assert!(res.get("observed").is_none());
        }
    }
    let pointer = "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
    let keyboard = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";
    assert_eq!(
        c.refusal_hints().collect::<Vec<_>>(),
        [
            format!("p1: {pointer}"),
            format!("k1: {keyboard}"),
            format!("k2: {keyboard}"),
            format!("p2: {pointer}")
        ]
    );
    assert!(c.log.is_empty() && c.said.is_empty());
    assert_eq!(h.posted.borrow().len(), 1);
    assert_eq!(h.released.borrow().len(), 4);
}

#[test]
fn off_target_window_hints_stay_gated_to_exact_windows_background_post_failures() {
    let windows = "freefall-windows/0.1";
    for (client, mode, error) in [
        ("freefall-linux/0.1", Mode::Background, "off_target_window"),
        (windows, Mode::Drive, "off_target_window"),
        (
            windows,
            Mode::Background,
            "off_target_window: the target app is not in front",
        ),
        (windows, Mode::Background, "input: blocked part way (fake)"),
    ] {
        let (mut c, mut brain, _) = off_target_session(client, mode, error);
        let r = command(
            &mut brain,
            &mut c,
            json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1}]),
        );
        assert_eq!(r[0]["error"], error);
        assert!(c.refusal_hints().next().is_none());
    }

    let (mut c, mut brain, _) = off_target_session(windows, Mode::Background, "off_target_window");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "click 10 10", "frame_seq": 99},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "element": {"table": "t9", "n": 1}},
        ]),
    );
    assert_eq!(r[0]["error"], "no_frame_mapping");
    assert_eq!(r[1]["error"], "stale_target");
    assert!(c.refusal_hints().next().is_none());

    c.cfg.scope = CaptureScope::FullScreen { display: 1 };
    let r = command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c3", "line": "press return", "frame_seq": 1}]),
    );
    assert_eq!(r[0]["error"], "no_target_app");
    assert!(c.refusal_hints().next().is_none());
}

fn confirm_request(brain: &mut Brain) {
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press ctrl+enter (button \"Send\")", "countdown_s": 60}),
    );
}

#[test]
fn ask_approves_only_what_the_user_said_yes_to() {
    for (answer, approved) in [(true, true), (false, false)] {
        let (mut c, mut brain, _) = drive_session();
        c.cfg.confirm = ConfirmPolicy::Ask;
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let s = seen.clone();
        c.set_confirmer(Box::new(move |r: &ConfirmRequest| {
            s.borrow_mut().push((r.summary.clone(), r.countdown_s));
            answer
        }));
        confirm_request(&mut brain);
        c.pump(T).unwrap();
        assert_eq!(
            brain.expect("confirm.reply"),
            json!({"confirm_id": "k1", "approved": approved})
        );
        assert_eq!(
            seen.borrow().as_slice(),
            [("press ctrl+enter (button \"Send\")".to_string(), 60.0)]
        );
    }
}

#[test]
fn ask_without_a_confirmer_denies() {
    let (mut c, mut brain, _) = drive_session();
    c.cfg.confirm = ConfirmPolicy::Ask;
    confirm_request(&mut brain);
    c.pump(T).unwrap();
    assert_eq!(brain.expect("confirm.reply")["approved"], json!(false));
}

#[test]
fn esc_twice_while_the_question_is_open_denies_and_stops() {
    let (mut c, mut brain, _) = drive_session();
    c.cfg.confirm = ConfirmPolicy::Ask;
    c.set_user_monitor(monitor(vec![vec![esc(1.0), esc(1.3)]]));
    // The user presses Esc twice instead of answering; even a yes after it is ignored.
    c.set_confirmer(Box::new(|_: &ConfirmRequest| true));
    confirm_request(&mut brain);
    c.pump(T).unwrap();
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert_eq!(brain.expect("confirm.reply")["approved"], json!(false));
    assert!(c.stopped());
}

#[test]
fn typing_the_answer_never_counts_as_a_takeover() {
    let (mut c, mut brain, h) = drive_session();
    let r = command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    c.cfg.confirm = ConfirmPolicy::Ask;
    let key = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: false },
        tag: 0,
        t,
    };
    // "y", Enter and a click on the dialog's Allow button.
    c.set_user_monitor(monitor(vec![vec![key(2.0), key(2.1), CLICK]]));
    c.set_confirmer(Box::new(|_: &ConfirmRequest| true));
    confirm_request(&mut brain);
    c.pump(T).unwrap();
    assert_eq!(brain.expect("confirm.reply")["approved"], json!(true));
    assert!(!c.stopped());
    assert_eq!(h.held.borrow().names(), ["control"], "nothing was let go: no takeover");
}

// ---- The app's Stop and live activity (Windows app timeline) ----

use freefall_client_core::activity::{Activity, Step, StepElement, StopHandle, StopSource};

fn record(c: &mut Client<MemTransport>) -> std::rc::Rc<std::cell::RefCell<Vec<Activity>>> {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let s = seen.clone();
    c.set_activity(Box::new(move |a: &Activity| s.borrow_mut().push(a.clone())));
    seen
}

#[test]
fn the_apps_stop_acts_exactly_as_escape_twice() {
    let (mut c, mut brain, h) = drive_session();
    let stop = StopHandle::new();
    c.set_stop_handle(stop.clone());
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "hold control"), cmd("c2", "hold mouse")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    // Pressed on the app's thread; seen at the session's next check.
    let other = stop.clone();
    std::thread::spawn(move || other.request_stop()).join().unwrap();
    assert_eq!(c.poll_user().unwrap(), Decision::KillAll);
    let nack = brain.expect("computer.input.nack");
    assert_eq!(nack["scope"], json!("escape"), "the brain hears Esc twice");
    assert_eq!(nack["released"], json!(["control", "mouse_left"]));
    assert!(h.held.borrow().is_empty(), "nothing stays held");
    assert!(c.stopped());
    assert_eq!(c.stopped_by(), Some(StopSource::App));
    // Every later batch is refused, and asking again changes nothing.
    stop.request_stop();
    assert_eq!(c.poll_user().unwrap(), Decision::Ignore);
    let r = command(&mut brain, &mut c, json!([cmd("c3", "press a")]));
    assert_eq!(r[0]["error"], json!("bad_command: stopped by the user"));
}

#[test]
fn the_apps_stop_mid_batch_cancels_the_rest_before_it_runs() {
    let (mut c, mut brain, h) = drive_session();
    let stop = StopHandle::new();
    c.set_stop_handle(stop.clone());
    // The user presses Stop while the first step runs.
    let mut polls = 0;
    c.set_user_monitor(Box::new(move || {
        polls += 1;
        if polls == 1 {
            stop.request_stop();
        }
        Vec::new()
    }));
    let posted_before = h.posted.borrow().len();
    brain.say(
        "computer.commands",
        json!({"cmds": [cmd("c1", "press a"), cmd("c2", "press b"), cmd("c3", "press c")]}),
    );
    c.pump(T).unwrap();
    assert_eq!(
        brain.expect("computer.input.nack"),
        json!({"scope": "escape", "cmd_ids": ["c2", "c3"], "released": []})
    );
    let results = brain.expect("computer.command.results")["results"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        results.iter().map(|r| r["ok"].as_bool().unwrap()).collect::<Vec<_>>(),
        [true, false, false]
    );
    let typed: Vec<String> = h.posted.borrow()[posted_before..]
        .iter()
        .map(|(_, e)| e.to_string())
        .collect();
    assert_eq!(typed, ["key_down a", "key_up a"], "only c1 was typed");
}

#[test]
fn the_apps_stop_while_a_question_is_open_denies_it() {
    let (mut c, mut brain, _) = drive_session();
    c.cfg.confirm = ConfirmPolicy::Ask;
    let stop = StopHandle::new();
    c.set_stop_handle(stop.clone());
    // The app denies its open question when Stop is pressed; even a yes
    // that raced it is not taken.
    c.set_confirmer(Box::new(move |_: &ConfirmRequest| {
        stop.request_stop();
        true
    }));
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "press return (send)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(brain.expect("computer.input.nack")["scope"], json!("escape"));
    assert_eq!(brain.expect("confirm.reply")["approved"], json!(false));
    assert_eq!(c.stopped_by(), Some(StopSource::App));
}

#[test]
fn activity_follows_the_task_as_it_happens() {
    let (mut c, mut brain, _) = drive_session();
    let seen = record(&mut c);
    brain.say("computer.label.updated", json!({"label": "Working"}));
    c.pump(T).unwrap();
    brain.say(
        "computer.safety.finished",
        json!({"cmd_id": "c1", "outcome": "allow", "risk": 0.02}),
    );
    c.pump(T).unwrap();
    command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "type \"hi\""), cmd("c2", "press nonsense+")]),
    );
    brain.say("say", json!({"text": "Done."}));
    c.pump(T).unwrap();
    brain.say("task.updated", json!({"task_id": 1, "state": "done", "title": "hi"}));
    c.pump(T).unwrap();
    let seen = seen.borrow();
    assert_eq!(
        seen[0],
        Activity::Label {
            label: "Working".into()
        }
    );
    assert!(matches!(&seen[1], Activity::Safety { cmd_id, reason: None, .. } if cmd_id == "c1"));
    assert_eq!(
        seen[2],
        Activity::Batch {
            steps: vec![
                Step {
                    cmd_id: "c1".into(),
                    line: "type \"hi\"".into(),
                    element: None,
                },
                Step {
                    cmd_id: "c2".into(),
                    line: "press nonsense+".into(),
                    element: None,
                },
            ]
        }
    );
    assert!(matches!(&seen[3], Activity::Result { cmd_id, ok: true, error: None } if cmd_id == "c1"));
    assert!(matches!(&seen[4], Activity::Result { cmd_id, ok: false, error: Some(_) } if cmd_id == "c2"));
    assert_eq!(seen[5], Activity::Say { text: "Done.".into() });
    assert_eq!(
        seen[6],
        Activity::Task {
            state: "done".into(),
            title: "hi".into()
        }
    );
}

#[test]
fn activity_reports_questions_takeovers_and_escape() {
    let (mut c, mut brain, _) = drive_session();
    let seen = record(&mut c);
    brain.say(
        "confirm.request",
        json!({"confirm_id": "k1", "summary": "press return (the focused element is unknown)", "countdown_s": 60}),
    );
    c.pump(T).unwrap();
    assert_eq!(brain.expect("confirm.reply")["approved"], json!(false));
    let r = command(&mut brain, &mut c, json!([cmd("c1", "hold control")]));
    assert!(r[0]["ok"] == json!(true));
    c.on_user_event(esc(1.0)).unwrap();
    c.on_user_event(esc(1.3)).unwrap();
    let seen = seen.borrow();
    let summary = "press return (the focused element is unknown)".to_string();
    assert_eq!(
        seen[0],
        Activity::Question {
            summary: summary.clone()
        }
    );
    assert_eq!(
        seen[1],
        Activity::Answered {
            summary,
            approved: false
        },
        "deny by default"
    );
    assert!(
        seen.iter()
            .any(|a| matches!(a, Activity::Takeover { by } if !by.is_empty())),
        "{seen:?}"
    );
    assert_eq!(seen.last(), Some(&Activity::Stopped { by: StopSource::Escape }));
}

#[test]
fn a_safety_verdict_it_cannot_read_is_ignored_not_fatal() {
    let (mut c, mut brain, _) = drive_session();
    let seen = record(&mut c);
    brain.say(
        "computer.safety.finished",
        json!({"cmd_id": "c1", "outcome": "allow", "new_field": 1}),
    );
    assert!(c.pump(T).is_ok());
    assert!(seen.borrow().is_empty());
}

#[test]
fn element_steps_name_the_element_from_the_clients_own_table() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().extend([button("Search", [600, 300, 80, 30], true)]);
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let seen = record(&mut c);
    command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "press #1", "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": 1}},
            {"cmd_id": "c2", "line": "press #1", "frame_seq": 1, "mode": "background", "element": {"table": "t9", "n": 1}},
        ]),
    );
    let Activity::Batch { steps } = &seen.borrow()[0] else {
        panic!("a batch first")
    };
    assert_eq!(
        steps[0].element,
        Some(StepElement {
            role: "button".into(),
            name: Some("Search".into())
        })
    );
    assert_eq!(steps[1].element, None, "a table it never sent names nothing");
}

#[test]
fn drive_tells_the_app_where_the_pointer_goes_before_it_moves() {
    let (mut c, mut brain, h) = drive_session();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (s, posted) = (seen.clone(), h.posted.clone());
    c.set_before_input(Box::new(move |points: &[(f64, f64)]| {
        // Called before anything of this step is posted.
        s.borrow_mut().push((points.to_vec(), posted.borrow().len()));
    }));
    let before = h.posted.borrow().len();
    let r = command(
        &mut brain,
        &mut c,
        json!([cmd("c1", "click 10 20"), cmd("c2", "press a")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1, "keys move no pointer: only the click asks");
    assert!(!seen[0].0.is_empty());
    assert_eq!(seen[0].1, before, "the app hears of it before the click is posted");
}

#[test]
fn background_never_calls_the_pointer_hook() {
    let (mut c, mut brain, _) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let called = std::rc::Rc::new(std::cell::Cell::new(false));
    let k = called.clone();
    c.set_before_input(Box::new(move |_: &[(f64, f64)]| k.set(true)));
    command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "background"}]),
    );
    assert!(!called.get());
}

/// Pump until the brain gets this batch's results (the aim lead holds a
/// step back, as a wait does).
fn command_until_done(brain: &mut Brain, c: &mut Client<MemTransport>, cmds: Value) -> Vec<Value> {
    brain.say("computer.commands", json!({ "cmds": cmds }));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        c.pump(Duration::from_millis(20)).unwrap();
        if let Some(r) = brain.try_expect("computer.command.results") {
            return r["results"].as_array().unwrap().clone();
        }
        assert!(std::time::Instant::now() < deadline, "no results");
    }
}

#[test]
fn drive_shows_the_aim_and_acts_only_after_the_lead() {
    use freefall_client_core::activity::{AIM_LEAD, Aim};
    let (mut c, mut brain, h) = drive_session();
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (s, posted) = (seen.clone(), h.posted.clone());
    c.set_aim(Box::new(move |a: &freefall_client_core::activity::Aiming| {
        s.borrow_mut()
            .push((a.at, posted.borrow().len(), std::time::Instant::now()));
    }));
    let before = h.posted.borrow().len();
    let r = command_until_done(
        &mut brain,
        &mut c,
        json!([cmd("c1", "click 10 20"), cmd("c2", "press a")]),
    );
    assert!(r.iter().all(|r| r["ok"] == json!(true)), "{r:?}");
    let seen = seen.borrow();
    assert_eq!(seen.len(), 1, "keys have no aim and never wait");
    assert!(matches!(seen[0].0, Aim::Point { .. }), "{:?}", seen[0].0);
    assert_eq!(seen[0].1, before, "shown before anything is posted");
    assert!(seen[0].2.elapsed() >= AIM_LEAD, "the click waited out the lead");
}

#[test]
fn a_takeover_during_the_aim_lead_cancels_the_step_before_it_posts() {
    let (mut c, mut brain, h) = drive_session();
    c.set_aim(Box::new(|_: &freefall_client_core::activity::Aiming| {}));
    // Nothing on the first poll; the user clicks on the next one, inside the lead.
    c.set_user_monitor(monitor(vec![vec![], vec![CLICK]]));
    let before = h.posted.borrow().len();
    brain.say("computer.commands", json!({"cmds": [cmd("c1", "click 10 20")]}));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let nack = loop {
        c.pump(Duration::from_millis(20)).unwrap();
        if let Some(n) = brain.try_expect("computer.input.nack") {
            break n;
        }
        assert!(std::time::Instant::now() < deadline, "no nack");
    };
    assert_eq!(nack["cmd_ids"], json!(["c1"]));
    assert_eq!(h.posted.borrow().len(), before, "the click never went out");
}

#[test]
fn an_element_step_aims_at_the_elements_frame_on_screen() {
    use freefall_client_core::activity::Aim;
    let (mut c, mut brain, h) = session(Mode::Background, true);
    h.tree.borrow_mut().push(button("Search", [600, 300, 80, 30], true));
    assert!(c.capture_once().unwrap());
    while !brain.idle() {}
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let s = seen.clone();
    c.set_aim(Box::new(move |a: &freefall_client_core::activity::Aiming| {
        s.borrow_mut().push(a.clone())
    }));
    let r = command_until_done(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "press #1", "frame_seq": 1, "mode": "background", "element": {"table": "t1", "n": 1}}]),
    );
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let seen = seen.borrow();
    assert_eq!(
        (seen[0].verb, seen[0].name.as_deref()),
        ("click", Some("Search")),
        "the label's words"
    );
    let Aim::Rect { x, y, w, h } = seen[0].at else {
        panic!("{:?}", seen[0])
    };
    // The button's frame-pixel rectangle (1280x800 frame) on the screen
    // region the frame shows ([92, 92, 816, 516]).
    let (sx, sy) = (816.0 / 1280.0, 516.0 / 800.0);
    let near = |a: f64, b: f64| (a - b).abs() < 0.01;
    assert!(near(x, 92.0 + 600.0 * sx) && near(y, 92.0 + 300.0 * sy), "{x} {y}");
    assert!(near(w, 80.0 * sx) && near(h, 30.0 * sy), "{w} {h}");
}

#[test]
fn dry_run_never_aims() {
    let (mut c, mut brain, _) = session(Mode::DryRun, false);
    c.capture_once().unwrap();
    while !brain.idle() {}
    let called = std::rc::Rc::new(std::cell::Cell::new(false));
    let k = called.clone();
    c.set_aim(Box::new(move |_: &freefall_client_core::activity::Aiming| k.set(true)));
    command(
        &mut brain,
        &mut c,
        json!([{"cmd_id": "c1", "line": "click 10 10", "frame_seq": 1, "mode": "dry-run"}]),
    );
    assert!(!called.get());
}

fn focus_read(owner: TargetBinding, role: &str, title: &str) -> freefall_client_core::backend::FocusRead {
    freefall_client_core::backend::FocusRead {
        role: role.into(),
        title: title.into(),
        owner,
    }
}

#[test]
fn the_focused_element_reaches_the_brain_with_the_last_command_that_ran() {
    let (mut c, mut brain, h) = drive_session();
    *h.pointer.borrow_mut() = Some((640.4, 360.6));
    let other = TargetBinding { pid: 77, start_time: 7 };
    *h.focus.borrow_mut() = Some(focus_read(other, "field", "Address and search bar\n"));
    c.publish_state().unwrap();
    let s = brain.expect("client.state");
    assert_eq!(
        s["ax_focus"],
        json!({"role": "field", "title": "Address and search bar"}),
        "no command has run yet: no after_cmd"
    );
    assert_eq!(s["pointer"], json!({"x": 640.0, "y": 361.0}));
    assert_eq!(s["frontmost_app"], json!(null), "full screen never names an app");
    let r = command(&mut brain, &mut c, json!([cmd("c1", "press a")]));
    assert_eq!(r[0]["ok"], json!(true));
    std::thread::sleep(Duration::from_millis(520));
    c.publish_state().unwrap();
    assert_eq!(brain.expect("client.state")["ax_focus"]["after_cmd"], json!("c1"));
}

#[test]
fn with_a_target_only_the_targets_focus_is_ever_reported() {
    let (mut c, mut brain, h) = session(Mode::Background, true);
    c.capture_once().unwrap();
    while !brain.idle() {}
    *h.pointer.borrow_mut() = Some((1.0, 1.0));
    *h.focus.borrow_mut() = Some(focus_read(TargetBinding { pid: 77, start_time: 7 }, "field", "Message"));
    c.publish_state().unwrap();
    let s = brain.expect("client.state");
    assert!(
        s.get("ax_focus").is_none(),
        "another app's focus is never read out: {s}"
    );
    assert_eq!(s["frontmost_app"], json!(null));
    *h.focus.borrow_mut() = Some(focus_read(APP, "button", "Save"));
    std::thread::sleep(Duration::from_millis(520));
    c.publish_state().unwrap();
    let s = brain.expect("client.state");
    assert_eq!(s["ax_focus"], json!({"role": "button", "title": "Save"}));
    assert_eq!(s["frontmost_app"], json!("FixtureApp"));
}

#[test]
fn a_backend_that_cannot_tell_the_pointer_sends_no_state() {
    let (mut c, mut brain, h) = drive_session();
    *h.focus.borrow_mut() = Some(focus_read(APP, "button", "Save"));
    c.publish_state().unwrap();
    assert!(brain.idle(), "no pointer, no client.state (as before)");
}

#[test]
fn state_is_throttled_and_resent_only_on_change_or_heartbeat() {
    let (mut c, mut brain, h) = drive_session();
    *h.pointer.borrow_mut() = Some((1.0, 1.0));
    c.publish_state().unwrap();
    brain.expect("client.state");
    c.publish_state().unwrap();
    assert!(brain.idle(), "read at most every 500 ms");
    std::thread::sleep(Duration::from_millis(520));
    c.publish_state().unwrap();
    assert!(brain.idle(), "unchanged and under the heartbeat");
    *h.pointer.borrow_mut() = Some((50.0, 1.0));
    std::thread::sleep(Duration::from_millis(520));
    c.publish_state().unwrap();
    assert_eq!(brain.expect("client.state")["pointer"], json!({"x": 50.0, "y": 1.0}));
}

#[test]
fn drive_glides_the_pointer_to_its_target_when_asked() {
    let (mut c, mut brain, h) = drive_session();
    *h.pointer.borrow_mut() = Some((5.0, 5.0));
    c.set_glide_ms(120);
    let before = h.posted.borrow().len();
    let r = command(&mut brain, &mut c, json!([cmd("c1", "click 600 400")]));
    assert_eq!(r[0]["ok"], json!(true), "{r:?}");
    let moves = h.posted.borrow()[before..]
        .iter()
        .filter(|(_, e)| matches!(e, freefall_client_core::plan::PlannedEvent::MouseMove { .. }))
        .count();
    assert!(moves >= 5, "a path of moves, not one jump: {moves}");
}

#[test]
fn open_runs_only_plain_names_folders_settings_pages_and_https_addresses() {
    use freefall_client_core::session::open_target_ok;
    for ok in [
        "chrome",
        "notepad",
        "Microsoft Edge",
        "Notepad++",
        "AT&T (Store)",
        "https://gemini.google.com/app",
        "ms-settings:display",
        "ms-settings:",
        "C:\\Users\\me\\Reports 2026",
        "d:/العمل",
        "C:\\",
    ] {
        assert!(open_target_ok(ok), "{ok}");
    }
    for bad in [
        "C:\\Windows\\System32\\cmd.exe",
        "cmd /c del",
        "..\\x",
        ".hidden",
        "file:///C:/x",
        "http://example.com",
        "ms-settings:windowsupdate-action",
        "ms-settings:display?x=1",
        "ms-settings-connectabledevices:x",
        "\\\\server\\share",
        "C:\\\\server\\share",
        "C:\\a\\..\\Windows",
        "C:\\a.{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
        "C:\\a\" /select",
        "C:\\a:stream",
        "C:a",
        "%TEMP%",
        "shell:startup",
        "",
    ] {
        assert!(!open_target_ok(bad), "{bad}");
    }
}

#[test]
fn show_me_draws_on_the_overlay_posts_nothing_and_reports_dismissals() {
    use freefall_client_core::draw::{DrawCmd, Shape};
    use std::sync::{Arc, Mutex};
    let (client_end, brain_end) = mem_pair();
    let (backends, h) = fakes::backends(None);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Guide;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    let drawn: Arc<Mutex<Vec<DrawCmd>>> = Arc::default();
    let sink = drawn.clone();
    c.set_draw(Box::new(move |d| sink.lock().unwrap().push(d)));
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    assert!(create["capabilities"].as_array().unwrap().contains(&json!("draw")));
    assert!(
        !create["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("draw.visible"))
    );
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    let r = command(
        &mut brain,
        &mut c,
        json!([
            {"cmd_id": "c1", "line": "circle 640 360 30 \"Export\" @exp", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c2", "line": "click 640 360", "frame_seq": 1, "mode": "guide"},
            {"cmd_id": "c3", "line": "clear", "frame_seq": 1, "mode": "guide"},
        ]),
    );
    assert_eq!(r[0]["observed"]["via"], json!("overlay"), "{}", r[0]);
    assert!(r[1]["error"].as_str().unwrap().contains("guide mode never acts"));
    assert_eq!(r[2]["ok"], json!(true));
    let d = drawn.lock().unwrap().clone();
    assert!(
        matches!(&d[0], DrawCmd::Show(m) if matches!(m.shape, Shape::Circle { .. }) && m.id.as_deref() == Some("exp"))
    );
    assert_eq!(d[1], DrawCmd::Clear);
    assert!(h.posted.borrow().is_empty(), "Show me never posts input");
    // The user dismissed it: the brain is told at the next check.
    c.stop_handle().request_draw_event(Some(vec!["exp".into()]));
    c.poll_user().unwrap();
    let ev = brain.try_expect("draw.event").expect("draw.event sent");
    assert_eq!(ev, json!({"kind": "dismissed", "ids": ["exp"], "by": "user"}));
}

/// Drive on the whole screen with `w` in front.
fn drive_front(w: FrontWindow, consent: bool) -> (Client<MemTransport>, Brain, FakeHandles, Value) {
    let (client_end, brain_end) = mem_pair();
    let (backends, h) = fakes::backends(None);
    *h.front.borrow_mut() = Some(w);
    let mut cfg = ClientConfig::new("freefall-test/0.1");
    cfg.mode = Mode::Drive;
    cfg.drive_consent = consent;
    let mut brain = Brain(brain_end);
    brain.say("session.created", json!({"session": "s_1", "brain": "freefall/0.2"}));
    let mut c = Client::new(cfg, client_end, backends);
    c.start(Duration::from_secs(1)).unwrap();
    let create = brain.expect("session.create");
    (c, brain, h, create)
}

fn window(id: i64, app: &str) -> FrontWindow {
    FrontWindow {
        id,
        owner: APP,
        app: app.into(),
        title: format!("{app} title"),
    }
}

fn table(c: &mut Client<MemTransport>, brain: &mut Brain) -> Value {
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    brain.expect("ax.elements")
}

#[test]
fn drive_sends_the_window_in_front_and_only_what_it_shows() {
    let (mut c, mut brain, h, create) = drive_front(window(1, "Chat"), true);
    let caps = create["capabilities"].as_array().unwrap();
    assert!(caps.contains(&json!("ax.front")) && caps.contains(&json!("ax.elements")));
    assert!(create.get("target_app").is_none_or(Value::is_null));
    let mut password = button("hunter2", [10, 10, 80, 30], true);
    password.role = "field".into();
    password.secure = true;
    password.children = vec![button("under the password", [10, 10, 20, 20], true)];
    let mut hidden = button("Scrolled away", [10, 60, 80, 30], true);
    hidden.offscreen = true;
    h.tree.borrow_mut().extend([
        button("Send", [600, 300, 80, 30], true),
        password,
        hidden,
        button("Outside the frame", [5000, 10, 80, 30], true),
    ]);
    *h.open.borrow_mut() = vec![OpenApp {
        app: "Chat".into(),
        front: true,
        minimized: false,
    }];
    let t = table(&mut c, &mut brain);
    let names: Vec<_> = t["elements"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["title"].clone())
        .collect();
    assert_eq!(names, [json!("Send")]);
    assert!(!t.to_string().contains("hunter2") && !t.to_string().contains("under the password"));
    assert_eq!(t["window"], json!({"app": "Chat", "title": "Chat title"}));
    assert_eq!(
        t["open_apps"],
        json!([{"app": "Chat", "front": true, "minimized": false}])
    );
    assert_eq!(table(&mut c, &mut brain)["unchanged"], json!(true));

    // Another window with nothing readable: an empty table, never the old one.
    *h.front.borrow_mut() = Some(window(2, "Other"));
    *h.front_error.borrow_mut() = Some("uia: timed out".into());
    let t = table(&mut c, &mut brain);
    assert_eq!(t["elements"], json!([]));
    assert_eq!(t["window"]["app"], json!("Other"));
    // A window that hangs is left alone after two tries.
    let reads = h.ax_reads.borrow().len();
    table(&mut c, &mut brain);
    table(&mut c, &mut brain);
    table(&mut c, &mut brain);
    assert_eq!(h.ax_reads.borrow().len(), reads + 1);
}

#[test]
fn no_table_without_the_drive_consent_or_outside_drive() {
    let (mut c, mut brain, h, create) = drive_front(window(1, "Chat"), false);
    assert!(!create["capabilities"].as_array().unwrap().contains(&json!("ax.front")));
    assert!(c.capture_once().unwrap());
    brain.expect("media");
    brain.expect("media.frame.meta");
    assert!(brain.idle());
    assert!(h.ax_reads.borrow().is_empty());
}

#[test]
fn element_lines_act_only_while_their_window_is_in_front() {
    let (mut c, mut brain, h, _) = drive_front(window(1, "Chat"), true);
    let mut field = button("Message", [300, 400, 200, 30], true);
    field.role = "field".into();
    h.tree
        .borrow_mut()
        .extend([button("New chat", [600, 300, 80, 30], true), field]);
    table(&mut c, &mut brain);
    let line = |id: &str, line: &str, n: u32| json!([{"cmd_id": id, "line": line, "frame_seq": 1, "mode": "drive", "element": {"table": "t1", "n": n}}]);
    let r = command(&mut brain, &mut c, line("c1", "press #1", 1));
    assert_eq!(r[0]["observed"]["via"], json!("ax-press"));
    // Text goes in with the keyboard, after the field took the focus.
    let r = command(&mut brain, &mut c, line("c2", "type #2 \"hi\"", 2));
    assert_eq!(r[0]["observed"]["via"], json!("ax-focus+keys"));
    assert_eq!(
        h.acted.borrow().last().unwrap(),
        &("Message".to_string(), AxAction::Focus)
    );
    assert_eq!(h.posted.borrow().len(), 1);
    // The focus went elsewhere: nothing is typed.
    *h.focus.borrow_mut() = Some(FocusRead {
        role: "button".into(),
        title: "Delete".into(),
        owner: APP,
    });
    let r = command(&mut brain, &mut c, line("c3", "type #2 \"hi\"", 2));
    assert!(r[0]["error"].as_str().unwrap().starts_with("focus_failed"));
    // Another window of the same app in front: the table no longer holds.
    *h.front.borrow_mut() = Some(window(2, "Chat"));
    let acted = h.acted.borrow().len();
    for (id, l, n) in [("c4", "press #1", 1), ("c5", "type #2 \"hi\"", 2)] {
        assert_eq!(
            command(&mut brain, &mut c, line(id, l, n))[0]["error"],
            json!("stale_target")
        );
    }
    assert_eq!((h.acted.borrow().len(), h.posted.borrow().len()), (acted, 1));
}
