//! The Island for screen readers and other UI Automation clients (Windows
//! only): a fragment tree under the island's window. The root is the
//! window (named after what the island says); its children are the text and
//! every button, each with a name, a bounding rectangle in screen pixels,
//! keyboard focus, and Invoke for buttons (Invoke answers the question the
//! same way a click does). A new question is announced with a notification
//! event, so a screen reader reads it without the island taking focus.
//!
//! The island updates a snapshot here each time it draws; the providers read
//! the snapshot, so they never touch the island itself (UIA may call them on
//! its own threads).
// The UIA property constants keep Microsoft's names in match patterns.
#![allow(non_upper_case_globals)]

use std::sync::Mutex;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::{
    IInvokeProvider, IInvokeProvider_Impl, IRawElementProviderFragment, IRawElementProviderFragment_Impl,
    IRawElementProviderFragmentRoot, IRawElementProviderFragmentRoot_Impl, IRawElementProviderSimple,
    IRawElementProviderSimple_Impl, NavigateDirection, NavigateDirection_FirstChild, NavigateDirection_LastChild,
    NavigateDirection_NextSibling, NavigateDirection_Parent, NavigateDirection_PreviousSibling,
    NotificationKind_ActionCompleted, NotificationProcessing_ImportantMostRecent, ProviderOptions,
    ProviderOptions_ServerSideProvider, ProviderOptions_UseComThreading, UIA_AutomationFocusChangedEventId,
    UIA_AutomationIdPropertyId, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_InvokePatternId, UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsKeyboardFocusablePropertyId, UIA_NamePropertyId, UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_PaneControlTypeId,
    UIA_TextControlTypeId, UiaAppendRuntimeId, UiaClientsAreListening, UiaHostProviderFromHwnd,
    UiaRaiseAutomationEvent, UiaRaiseNotificationEvent, UiaRect, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::core::{BSTR, IUnknown, Interface, Result, implement};

use crate::island_model::Btn;

/// One child of the island: its text or a button.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub id: &'static str,
    pub name: String,
    pub button: Option<Btn>,
    /// Screen pixels: left, top, width, height.
    pub rect: [f64; 4],
}

/// What the island shows now, for UIA clients.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    pub hwnd: isize,
    pub name: String,
    pub parts: Vec<Part>,
    pub focus: Option<usize>,
    /// The id of the question being asked (announced once when it appears).
    pub asking: Option<u64>,
}

static SNAP: Mutex<Option<Snap>> = Mutex::new(None);

fn snap() -> Option<Snap> {
    SNAP.lock().ok().and_then(|s| s.clone())
}

type Sink = Box<dyn Fn(Btn, bool) + Send + Sync>;
static INVOKE: std::sync::OnceLock<Sink> = std::sync::OnceLock::new();

/// Where Invoke (true) and SetFocus (false) on a button go.
pub fn set_sink(f: impl Fn(Btn, bool) + Send + Sync + 'static) {
    let _ = INVOKE.set(Box::new(f));
}

/// Take the island's new state; tell listening clients what changed.
pub fn update(next: Snap) {
    let prev = SNAP.lock().ok().and_then(|mut s| s.replace(next.clone()));
    // SAFETY: a plain query.
    if !unsafe { UiaClientsAreListening() }.as_bool() {
        return;
    }
    let root: IRawElementProviderSimple = Root.into();
    if next.asking.is_some() && prev.as_ref().and_then(|p| p.asking) != next.asking {
        // SAFETY: raising an event for our own provider.
        unsafe {
            let _ = UiaRaiseNotificationEvent(
                &root,
                NotificationKind_ActionCompleted,
                NotificationProcessing_ImportantMostRecent,
                &BSTR::from(next.name.as_str()),
                &BSTR::from("freefall.question"),
            );
        }
    }
    if let Some(i) = next.focus
        && prev.as_ref().and_then(|p| p.focus) != Some(i)
    {
        let part: IRawElementProviderSimple = Part_(i).into();
        // SAFETY: raising an event for our own provider.
        unsafe {
            let _ = UiaRaiseAutomationEvent(&part, UIA_AutomationFocusChangedEventId);
        }
    }
}

/// WM_GETOBJECT for the island's window: the root provider, or None to let
/// Windows answer (other object ids).
pub fn get_object(h: HWND, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if lp.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Root.into();
    // SAFETY: hands our provider to UIA for this window.
    Some(unsafe { UiaReturnRawElementProvider(h, wp, lp, &root) })
}

fn options() -> ProviderOptions {
    ProviderOptions(ProviderOptions_ServerSideProvider.0 | ProviderOptions_UseComThreading.0)
}

fn runtime_id(i: usize) -> Result<*mut SAFEARRAY> {
    // SAFETY: a two-element VT_I4 vector filled here; UIA owns it after.
    unsafe {
        let a = SafeArrayCreateVector(VT_I4, 0, 2);
        if a.is_null() {
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_OUTOFMEMORY,
            ));
        }
        let values = [UiaAppendRuntimeId as i32, i as i32 + 1];
        for (k, v) in values.iter().enumerate() {
            let index = k as i32;
            SafeArrayPutElement(a, &index, (v as *const i32).cast())?;
        }
        Ok(a)
    }
}

fn none<T: Interface>() -> Result<T> {
    Err(windows::core::Error::empty())
}

/// The island's window.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Root;

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(options())
    }
    fn GetPatternProvider(&self, _id: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let s = snap().unwrap_or_default();
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from(s.name.as_str()),
            UIA_ControlTypePropertyId => VARIANT::from(UIA_PaneControlTypeId.0),
            UIA_AutomationIdPropertyId => VARIANT::from("FreefallIsland"),
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        let s = snap().unwrap_or_default();
        // SAFETY: the host provider of our own window.
        unsafe { UiaHostProviderFromHwnd(HWND(s.hwnd as *mut core::ffi::c_void)) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let n = snap().map(|s| s.parts.len()).unwrap_or(0);
        match d {
            x if x == NavigateDirection_FirstChild && n > 0 => Ok(Part_(0).into()),
            x if x == NavigateDirection_LastChild && n > 0 => Ok(Part_(n - 1).into()),
            _ => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        // The host (the window) gives its own rectangle.
        Ok(UiaRect::default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root.into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let s = snap().unwrap_or_default();
        s.parts
            .iter()
            .position(|p| x >= p.rect[0] && x < p.rect[0] + p.rect[2] && y >= p.rect[1] && y < p.rect[1] + p.rect[3])
            .map(|i| Part_(i).into())
            .map_or_else(none, Ok)
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        snap()
            .and_then(|s| s.focus)
            .map(|i| Part_(i).into())
            .map_or_else(none, Ok)
    }
}

/// A child: the island's text or one of its buttons, by index.
#[implement(IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider)]
struct Part_(usize);

impl Part_ {
    fn part(&self) -> Option<(Part, bool)> {
        let s = snap()?;
        let p = s.parts.get(self.0)?.clone();
        Some((p, s.focus == Some(self.0)))
    }
}

impl IRawElementProviderSimple_Impl for Part__Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(options())
    }
    fn GetPatternProvider(&self, id: UIA_PATTERN_ID) -> Result<IUnknown> {
        let button = snap()
            .and_then(|s| s.parts.get(self.0).and_then(|p| p.button))
            .is_some();
        if id == UIA_InvokePatternId && button {
            let me: IInvokeProvider = Part_(self.0).into();
            return me.cast();
        }
        none()
    }
    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let Some(s) = snap() else { return Ok(VARIANT::default()) };
        let Some(p) = s.parts.get(self.0) else {
            return Ok(VARIANT::default());
        };
        let focused = s.focus == Some(self.0);
        let button = p.button.is_some();
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from(p.name.as_str()),
            UIA_ControlTypePropertyId => VARIANT::from(if button {
                UIA_ButtonControlTypeId.0
            } else {
                UIA_TextControlTypeId.0
            }),
            UIA_AutomationIdPropertyId => VARIANT::from(p.id),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(button),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(focused),
            UIA_IsEnabledPropertyId | UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => {
                VARIANT::from(true)
            }
            _ => VARIANT::default(),
        })
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Part__Impl {
    fn Navigate(&self, d: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let n = snap().map(|s| s.parts.len()).unwrap_or(0);
        match d {
            x if x == NavigateDirection_Parent => Ok(Root.into()),
            x if x == NavigateDirection_NextSibling && self.0 + 1 < n => Ok(Part_(self.0 + 1).into()),
            x if x == NavigateDirection_PreviousSibling && self.0 > 0 && self.0 - 1 < n => Ok(Part_(self.0 - 1).into()),
            _ => none(),
        }
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        runtime_id(self.0)
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        Ok(self
            .part()
            .map(|(p, _)| UiaRect {
                left: p.rect[0],
                top: p.rect[1],
                width: p.rect[2],
                height: p.rect[3],
            })
            .unwrap_or_default())
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        if let Some((p, _)) = self.part()
            && let (Some(b), Some(sink)) = (p.button, INVOKE.get())
        {
            sink(b, false);
        }
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root.into())
    }
}

impl IInvokeProvider_Impl for Part__Impl {
    fn Invoke(&self) -> Result<()> {
        if let Some((p, _)) = self.part()
            && let (Some(b), Some(sink)) = (p.button, INVOKE.get())
        {
            sink(b, true);
        }
        Ok(())
    }
}
