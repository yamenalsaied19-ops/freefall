//! UI Automation on the bound target only: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{Accessibility, AxAction, FocusRead, FrontWindow};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::{AxElement, OpenApp};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Subtree,
    UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapsePatternId, UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId,
    UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId,
    UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
    UIA_ValuePatternId, UIA_WindowIsModalPropertyId,
};
use windows::core::{BSTR, Interface};

use super::probe;
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_IsOffscreenPropertyId.0 == property::IS_OFFSCREEN);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;
/// UI Automation waits up to 20 s for an app that hangs; one read or action
/// here gives up sooner, so the stop keys and the screen are never held up.
const CONNECT_MS: u32 = 1000;
const TRANSACTION_MS: u32 = 3000;
/// UIA_E_TIMEOUT: the app did not answer in time.
const UIA_TIMEOUT: windows::core::HRESULT = windows::core::HRESULT(0x8013_1505_u32 as i32);

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
    /// A second client for focus reads, with short timeouts (500 ms) so an
    /// app that hangs cannot stall the session; None on old systems.
    focus_uia: Option<IUIAutomation>,
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            if let Ok(u2) = uia.cast::<IUIAutomation2>() {
                let _ = u2.SetConnectionTimeout(CONNECT_MS);
                let _ = u2.SetTransactionTimeout(TRANSACTION_MS);
            }
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            let focus_uia = CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .ok()
                .filter(|u| {
                    u.cast::<IUIAutomation2>()
                        .is_ok_and(|u2| u2.SetConnectionTimeout(500).is_ok() && u2.SetTransactionTimeout(500).is_ok())
                });
            Ok(WinAx {
                background,
                uia,
                cache,
                store: Vec::new(),
                last: Vec::new(),
                focus_uia,
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(
        &mut self,
        e: &IUIAutomationElement,
        under_password: bool,
        depth: usize,
        front: bool,
    ) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                is_offscreen: front && cached_bool(e, property::IS_OFFSCREEN),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && !out.is_offscreen
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1, front)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

impl Accessibility for WinAx {
    fn has_ocr(&self) -> bool {
        super::ocr::available()
    }

    fn ocr(&mut self, jpeg: &[u8], lang: &str) -> Result<String, String> {
        let r = super::ocr::read(jpeg, lang);
        if let Err(e) = &r {
            crate::diag::line("ocr", e);
        }
        r
    }

    /// The keyboard focus: its role and name (never a value; a password
    /// field is a field like any other here, and its value is never read),
    /// and the app instance it belongs to. The session decides whether that
    /// app may be named at all.
    fn focus(&mut self) -> Option<FocusRead> {
        let uia = self.focus_uia.as_ref()?;
        // SAFETY: current-value reads on this thread's UIA client, each
        // bounded by the client's 500 ms timeouts.
        unsafe {
            let e = uia.GetFocusedElement().ok()?;
            let pid = e.CurrentProcessId().ok()? as u32;
            let owner = TargetBinding {
                pid,
                start_time: probe::start_time(pid)?,
            };
            let control_type = e.CurrentControlType().ok()?.0;
            let mut names = vec![(e.CurrentName().map(|s| s.to_string()).unwrap_or_default(), control_type)];
            if names[0].0.trim().is_empty()
                && let Ok(walker) = uia.ControlViewWalker()
            {
                let mut at = e.clone();
                for _ in 0..6 {
                    let Ok(p) = walker.GetParentElement(&at) else { break };
                    let ct = p.CurrentControlType().map(|c| c.0).unwrap_or(0);
                    names.push((p.CurrentName().map(|s| s.to_string()).unwrap_or_default(), ct));
                    if !names.last().is_some_and(|(n, _)| n.trim().is_empty()) {
                        break;
                    }
                    at = p;
                }
            }
            Some(FocusRead {
                role: if probe::image_path(pid).is_some_and(|p| {
                    uia::is_start_search(control_type, &p, &std::env::var("SystemRoot").unwrap_or_default())
                }) || uia::is_web_search(
                    control_type,
                    &e.CurrentAriaRole().map(|s| s.to_string()).unwrap_or_default(),
                ) {
                    uia::SEARCH_ROLE.to_string()
                } else {
                    uia::role(control_type).to_string()
                },
                title: uia::focus_title(names.iter().map(|(n, c)| (n.as_str(), *c))),
                owner,
            })
        }
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let windows = probe::windows();
        let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
            .into_iter()
            .rev()
            .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        for hwnd in winlist::ax_windows(&classes) {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0, false)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn reads_front(&self) -> bool {
        true
    }

    fn front_window(&mut self) -> Option<FrontWindow> {
        let (raw, pid) = probe::front_window()?;
        Some(FrontWindow {
            id: raw as i64,
            owner: TargetBinding {
                pid,
                start_time: probe::start_time(pid)?,
            },
            app: probe::app_name(pid).unwrap_or_default(),
            title: probe::title(raw).chars().take(200).collect(),
        })
    }

    fn front_tree(&mut self, w: &FrontWindow, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        let raw = w.id as isize;
        let rect = probe::windows()
            .into_iter()
            .find(|(h, i)| *h == raw && i.on_screen)
            .map(|(_, i)| i.rect)
            .ok_or("uia: the window in front is gone")?;
        let (_, root) = probe::owner_of(probe::hwnd(raw));
        // SAFETY: a window handle; a stale one fails with an error.
        let root = unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) }
            .map_err(err("the window in front"))?;
        let mut e = self.read(&root, false, 0, true)?;
        map_rects(&mut e, region, frame);
        uia::mark_front(&mut e, w.owner.pid, uia::frame_rect(rect, region, frame));
        self.last.push(e);
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn open_apps(&mut self) -> Vec<OpenApp> {
        let front = probe::front_window().map(|(h, _)| h);
        winlist::open_apps(&probe::raw_windows(), front, &probe::image_path, &probe::app_name)
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // SAFETY: pattern calls on a live element of the bound target.
        let done = unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        };
        match done {
            // A button that opens a dialog may answer only once it closes:
            // the press went out, and the next screenshot shows what it did.
            Err(e) if e.code() == UIA_TIMEOUT && act != UiaAct::Focus => {
                crate::diag::line("uia", &format!("{} sent, the app did not answer in time", act.via()));
            }
            other => other.map_err(err("act"))?,
        }
        Ok(act.via())
    }
}

#[cfg(test)]
mod live {
    use super::*;
    use freefall_client_core::privacy;

    /// Reads the real window in front: counts and times only, never a name.
    /// `cargo test -p freefall-windows --lib -- --ignored --nocapture the_window_in_front`
    #[test]
    #[ignore]
    fn the_window_in_front_is_read_in_time() {
        // SAFETY: once, on this test's own thread.
        let _ = unsafe {
            windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED)
        };
        let mut ax = WinAx::new(false).unwrap();
        let Some(w) = ax.front_window() else {
            println!("no window in front");
            return;
        };
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let tree = ax.front_tree(&w, [0.0, 0.0, 1920.0, 1080.0], [1280, 720]).unwrap();
            let read = t.elapsed();
            let (table, cut) = privacy::element_table(&tree, w.owner, [1280, 720]);
            println!(
                "{} elements (cut: {cut}), {} read in {read:?}",
                table.len(),
                ax.store.len()
            );
        }
        let t = std::time::Instant::now();
        let open = ax.open_apps();
        println!("{} open apps in {:?}", open.len(), t.elapsed());
        assert!(open.iter().any(|o| o.front && o.app == w.app));
    }
}
