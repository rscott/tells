//! Thin safe wrappers over the Accessibility C API.
//!
//! Every call here is IPC to another process. Callers set a messaging
//! timeout on each element so a busy app can't stall us for long.

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRange, CFRetained, CFString, CFType, CGPoint,
    CGRect, CGSize,
};

use crate::Rect;

/// Seconds an AX call may block before giving up.
pub const MESSAGING_TIMEOUT: f32 = 0.25;

pub mod attr {
    pub const FOCUSED_UI_ELEMENT: &str = "AXFocusedUIElement";
    pub const FOCUSED_APPLICATION: &str = "AXFocusedApplication";
    pub const ROLE: &str = "AXRole";
    pub const SUBROLE: &str = "AXSubrole";
    pub const VALUE: &str = "AXValue";
    pub const NUMBER_OF_CHARACTERS: &str = "AXNumberOfCharacters";
    pub const VISIBLE_CHARACTER_RANGE: &str = "AXVisibleCharacterRange";
    pub const BOUNDS_FOR_RANGE: &str = "AXBoundsForRange";
    pub const POSITION: &str = "AXPosition";
    pub const SIZE: &str = "AXSize";
    pub const CHILDREN: &str = "AXChildren";
    pub const FOCUSED_WINDOW: &str = "AXFocusedWindow";
    pub const START_MARKER_FOR_BOUNDS: &str = "AXStartTextMarkerForBounds";
    pub const MARKER_FOR_POSITION: &str = "AXTextMarkerForPosition";
    pub const MARKER_RANGE_FOR_ELEMENT: &str = "AXTextMarkerRangeForUIElement";
    pub const END_MARKER_FOR_BOUNDS: &str = "AXEndTextMarkerForBounds";
    pub const MARKER_RANGE_FOR_UNORDERED: &str = "AXTextMarkerRangeForUnorderedTextMarkers";
    pub const STRING_FOR_MARKER_RANGE: &str = "AXStringForTextMarkerRange";
    pub const BOUNDS_FOR_MARKER_RANGE: &str = "AXBoundsForTextMarkerRange";
    pub const INDEX_FOR_MARKER: &str = "AXIndexForTextMarker";
    pub const MARKER_FOR_INDEX: &str = "AXTextMarkerForIndex";
}

pub mod notif {
    pub const FOCUSED_UI_ELEMENT_CHANGED: &str = "AXFocusedUIElementChanged";
    pub const FOCUSED_WINDOW_CHANGED: &str = "AXFocusedWindowChanged";
    pub const VALUE_CHANGED: &str = "AXValueChanged";
    pub const WINDOW_MOVED: &str = "AXWindowMoved";
    pub const WINDOW_RESIZED: &str = "AXWindowResized";
    pub const MOVED: &str = "AXMoved";
    pub const RESIZED: &str = "AXResized";
    pub const LAYOUT_CHANGED: &str = "AXLayoutChanged";
    pub const LOAD_COMPLETE: &str = "AXLoadComplete";
    pub const LIVE_REGION_CHANGED: &str = "AXLiveRegionChanged";
    pub const CREATED: &str = "AXCreated";
    pub const ELEMENT_DESTROYED: &str = "AXUIElementDestroyed";
    pub const SELECTED_CHILDREN_CHANGED: &str = "AXSelectedChildrenChanged";
}

pub mod role {
    pub const TEXT_AREA: &str = "AXTextArea";
    pub const TEXT_FIELD: &str = "AXTextField";
    pub const SECURE_TEXT_FIELD: &str = "AXSecureTextField";
    pub const STATIC_TEXT: &str = "AXStaticText";
    pub const WEB_AREA: &str = "AXWebArea";
}

/// An owned AX element. `AXUIElementRef` is a CF type that the AX client
/// library lets any thread use, so it is safe to send between threads.
#[derive(Clone)]
pub struct Element(pub CFRetained<AXUIElement>);

unsafe impl Send for Element {}
unsafe impl Sync for Element {}

impl PartialEq for Element {
    fn eq(&self, o: &Self) -> bool {
        // CFEqual on AX elements compares the remote object identity.
        *self.0 == *o.0
    }
}

impl Element {
    pub fn system_wide() -> Self {
        let e = Self(unsafe { AXUIElement::new_system_wide() });
        e.set_timeout(MESSAGING_TIMEOUT);
        e
    }

    pub fn application(pid: i32) -> Self {
        let e = Self(unsafe { AXUIElement::new_application(pid) });
        e.set_timeout(MESSAGING_TIMEOUT);
        e
    }

    pub fn set_timeout(&self, secs: f32) {
        unsafe { self.0.set_messaging_timeout(secs) };
    }

    pub fn pid(&self) -> Option<i32> {
        let mut pid = 0;
        let err = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (err == AXError::Success).then_some(pid)
    }

    pub fn attr(&self, name: &str) -> Option<CFRetained<CFType>> {
        let name = CFString::from_str(name);
        let mut out: *const CFType = ptr::null();
        let err = unsafe { self.0.copy_attribute_value(&name, NonNull::from(&mut out)) };
        if err != AXError::Success || out.is_null() {
            return None;
        }
        // Copy rule: we own the returned reference.
        Some(unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFType)) })
    }

    pub fn param_attr(&self, name: &str, param: &CFType) -> Option<CFRetained<CFType>> {
        self.param_attr_err(name, param).ok()
    }

    pub fn param_attr_err(&self, name: &str, param: &CFType) -> Result<CFRetained<CFType>, i32> {
        let name = CFString::from_str(name);
        let mut out: *const CFType = ptr::null();
        let err = unsafe {
            self.0
                .copy_parameterized_attribute_value(&name, param, NonNull::from(&mut out))
        };
        if err != AXError::Success {
            return Err(err.0);
        }
        if out.is_null() {
            return Err(0);
        }
        Ok(unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFType)) })
    }

    pub fn element_attr(&self, name: &str) -> Option<Element> {
        let v = self.attr(name)?.downcast::<AXUIElement>().ok()?;
        let e = Element(v);
        e.set_timeout(MESSAGING_TIMEOUT);
        Some(e)
    }

    /// The element at a screen point (AX coordinates) in this application.
    pub fn element_at(&self, x: f64, y: f64) -> Option<Element> {
        let mut out: *const AXUIElement = ptr::null();
        let err = unsafe {
            self.0
                .copy_element_at_position(x as f32, y as f32, NonNull::from(&mut out))
        };
        if err != AXError::Success || out.is_null() {
            return None;
        }
        let e = Element(unsafe {
            CFRetained::from_raw(NonNull::new_unchecked(out as *mut AXUIElement))
        });
        e.set_timeout(MESSAGING_TIMEOUT);
        Some(e)
    }

    /// A string attribute. Only use for metadata (role, subrole) or for text
    /// that goes straight into `Redacted`.
    pub fn string_attr(&self, name: &str) -> Option<String> {
        let v = self.attr(name)?.downcast::<CFString>().ok()?;
        Some(v.to_string())
    }

    /// A URL attribute (AXURL of a web area) as a string. Metadata only:
    /// used to recognise a site, never logged.
    pub fn url_attr(&self, name: &str) -> Option<String> {
        let v = self
            .attr(name)?
            .downcast::<objc2_core_foundation::CFURL>()
            .ok()?;
        Some(v.string().to_string())
    }

    pub fn range_attr(&self, name: &str) -> Option<CFRange> {
        let v = self.attr(name)?.downcast::<AXValue>().ok()?;
        let mut r = CFRange {
            location: 0,
            length: 0,
        };
        get_value(&v, AXValueType::CFRange, &mut r).then_some(r)
    }

    pub fn float_attr(&self, name: &str) -> Option<f64> {
        let v = self
            .attr(name)?
            .downcast::<objc2_core_foundation::CFNumber>()
            .ok()?;
        v.as_f64()
    }

    pub fn number_attr(&self, name: &str) -> Option<i64> {
        let v = self
            .attr(name)?
            .downcast::<objc2_core_foundation::CFNumber>()
            .ok()?;
        v.as_i64()
    }

    /// `AXBoundsForRange` for a UTF-16 range, top-left-origin global coords.
    pub fn bounds_for_range(&self, location: usize, length: usize) -> Option<Rect> {
        let mut range = CFRange {
            location: location as isize,
            length: length as isize,
        };
        let param = unsafe {
            AXValue::new(
                AXValueType::CFRange,
                NonNull::from(&mut range).cast::<c_void>(),
            )
        }?;
        let v = self
            .param_attr(attr::BOUNDS_FOR_RANGE, &param)?
            .downcast::<AXValue>()
            .ok()?;
        let mut r = CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize {
                width: 0.0,
                height: 0.0,
            },
        };
        get_value(&v, AXValueType::CGRect, &mut r)
            .then(|| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height))
    }

    /// `AXSelectedTextRange` as (location, length), UTF-16 units.
    pub fn selected_range(&self) -> Option<(usize, usize)> {
        let v = self
            .attr("AXSelectedTextRange")?
            .downcast::<AXValue>()
            .ok()?;
        let mut r = CFRange {
            location: 0,
            length: 0,
        };
        get_value(&v, AXValueType::CFRange, &mut r)
            .then(|| (r.location.max(0) as usize, r.length.max(0) as usize))
    }

    /// The caret (the end of the selection) as a thin rect, top-left-origin
    /// global coordinates, when the app reports one. Positions only.
    pub fn caret(&self) -> Option<Rect> {
        let (loc, len) = self.selected_range()?;
        let end = loc + len;
        let ok = |r: &Rect| r.h > 0.0 && r.h < 200.0 && (r.x != 0.0 || r.y != 0.0);
        if let Some(r) = self.bounds_for_range(end, 0).filter(ok) {
            return Some(Rect::new(r.x, r.y, r.w.max(1.0), r.h));
        }
        // Zero-length ranges have no bounds in some apps: the character
        // before the caret does.
        let r = self.bounds_for_range(end.checked_sub(1)?, 1).filter(ok)?;
        Some(Rect::new(r.max_x(), r.y, 1.0, r.h))
    }

    /// Names of the element's parameterized attributes (metadata only).
    pub fn param_attr_names(&self) -> Vec<String> {
        let mut out: *const objc2_core_foundation::CFArray = ptr::null();
        let err = unsafe {
            self.0
                .copy_parameterized_attribute_names(NonNull::from(&mut out))
        };
        if err != AXError::Success || out.is_null() {
            return Vec::new();
        }
        let arr = unsafe {
            CFRetained::from_raw(NonNull::new_unchecked(
                out as *mut objc2_core_foundation::CFArray,
            ))
        };
        let n = arr.count();
        (0..n)
            .filter_map(|i| {
                let p = unsafe { arr.value_at_index(i) } as *const CFString;
                (!p.is_null()).then(|| unsafe { &*p }.to_string())
            })
            .collect()
    }

    pub fn set_bool_attr(&self, name: &str, v: bool) -> Result<(), i32> {
        let name = CFString::from_str(name);
        let e = unsafe { self.0.set_attribute_value(&name, CFBoolean::new(v)) };
        if e == AXError::Success {
            Ok(())
        } else {
            Err(e.0)
        }
    }

    /// Whether the app lets `name` be changed (`None` if it won't say).
    pub fn is_settable(&self, name: &str) -> Option<bool> {
        let name = CFString::from_str(name);
        let mut v: u8 = 0;
        let e = unsafe { self.0.is_attribute_settable(&name, NonNull::from(&mut v)) };
        (e == AXError::Success).then_some(v != 0)
    }

    /// Error code of reading an attribute, for diagnostics.
    pub fn attr_error(&self, name: &str) -> i32 {
        let name = CFString::from_str(name);
        let mut out: *const CFType = ptr::null();
        let err = unsafe { self.0.copy_attribute_value(&name, NonNull::from(&mut out)) };
        if !out.is_null() {
            drop(unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFType)) });
        }
        err.0
    }

    /// Several attributes in one IPC round trip. Missing ones are `None`.
    pub fn multi(&self, names: &[&str]) -> Vec<Option<CFRetained<CFType>>> {
        let names: Vec<CFRetained<CFString>> =
            names.iter().map(|n| CFString::from_str(n)).collect();
        let arr = CFArray::<CFString>::from_retained_objects(&names);
        let mut out: *const CFArray = ptr::null();
        let err = unsafe {
            self.0.copy_multiple_attribute_values(
                arr.as_opaque(),
                AXCopyMultipleAttributeOptions::empty(),
                NonNull::from(&mut out),
            )
        };
        if err != AXError::Success || out.is_null() {
            return vec![None; names.len()];
        }
        let vals = unsafe { CFRetained::from_raw(NonNull::new_unchecked(out as *mut CFArray)) };
        (0..names.len())
            .map(|i| {
                if i as isize >= vals.count() {
                    return None;
                }
                let p = unsafe { vals.value_at_index(i as isize) } as *const CFType;
                let v = unsafe { p.as_ref() }?;
                // Missing attributes come back as an AXValue wrapping an AXError.
                if let Some(ax) = v.downcast_ref::<AXValue>() {
                    if unsafe { ax.r#type() } == AXValueType::AXError {
                        return None;
                    }
                }
                Some(retain(v))
            })
            .collect()
    }

    /// The element's own frame (AXPosition + AXSize), top-left-origin global.
    pub fn frame(&self) -> Option<Rect> {
        let p = self.attr(attr::POSITION)?.downcast::<AXValue>().ok()?;
        let s = self.attr(attr::SIZE)?.downcast::<AXValue>().ok()?;
        let mut pt = CGPoint { x: 0.0, y: 0.0 };
        let mut sz = CGSize {
            width: 0.0,
            height: 0.0,
        };
        (get_value(&p, AXValueType::CGPoint, &mut pt)
            && get_value(&s, AXValueType::CGSize, &mut sz))
        .then(|| Rect::new(pt.x, pt.y, sz.width, sz.height))
    }
}

/// Upcast any CF object to `CFType`.
pub fn up<T: objc2_core_foundation::Type>(v: CFRetained<T>) -> CFRetained<CFType> {
    let p = CFRetained::into_raw(v).cast::<CFType>();
    unsafe { CFRetained::from_raw(p) }
}

/// +1 on a borrowed CF object.
pub fn retain(v: &CFType) -> CFRetained<CFType> {
    unsafe { CFRetained::retain(NonNull::from(v)) }
}

pub fn as_string(v: &CFType) -> Option<String> {
    v.downcast_ref::<CFString>().map(|s| s.to_string())
}

pub fn as_element(v: CFRetained<CFType>) -> Option<Element> {
    let e = Element(v.downcast::<AXUIElement>().ok()?);
    e.set_timeout(MESSAGING_TIMEOUT);
    Some(e)
}

pub fn as_elements(v: CFRetained<CFType>) -> Vec<Element> {
    let Ok(arr) = v.downcast::<CFArray>() else {
        return Vec::new();
    };
    (0..arr.count())
        .filter_map(|i| {
            let p = unsafe { arr.value_at_index(i) } as *const CFType;
            let v = retain(unsafe { p.as_ref() }?);
            as_element(v)
        })
        .collect()
}

pub fn as_i64(v: &CFType) -> Option<i64> {
    v.downcast_ref::<CFNumber>()?.as_i64()
}

pub fn as_point(v: &CFType) -> Option<(f64, f64)> {
    let ax = v.downcast_ref::<AXValue>()?;
    let mut p = CGPoint { x: 0.0, y: 0.0 };
    get_value(ax, AXValueType::CGPoint, &mut p).then_some((p.x, p.y))
}

pub fn as_size(v: &CFType) -> Option<(f64, f64)> {
    let ax = v.downcast_ref::<AXValue>()?;
    let mut s = CGSize {
        width: 0.0,
        height: 0.0,
    };
    get_value(ax, AXValueType::CGSize, &mut s).then_some((s.width, s.height))
}

pub fn as_range(v: &CFType) -> Option<CFRange> {
    let ax = v.downcast_ref::<AXValue>()?;
    let mut r = CFRange {
        location: 0,
        length: 0,
    };
    get_value(ax, AXValueType::CFRange, &mut r).then_some(r)
}

pub fn as_rect(v: &CFType) -> Option<Rect> {
    let ax = v.downcast_ref::<AXValue>()?;
    let mut r = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: 0.0,
            height: 0.0,
        },
    };
    get_value(ax, AXValueType::CGRect, &mut r)
        .then(|| Rect::new(r.origin.x, r.origin.y, r.size.width, r.size.height))
}

pub fn rect_value(r: Rect) -> Option<CFRetained<CFType>> {
    let mut cg = CGRect {
        origin: CGPoint { x: r.x, y: r.y },
        size: CGSize {
            width: r.w,
            height: r.h,
        },
    };
    let v = unsafe { AXValue::new(AXValueType::CGRect, NonNull::from(&mut cg).cast::<c_void>()) }?;
    Some(up(v))
}

pub fn point_value(x: f64, y: f64) -> Option<CFRetained<CFType>> {
    let mut p = CGPoint { x, y };
    let v = unsafe { AXValue::new(AXValueType::CGPoint, NonNull::from(&mut p).cast::<c_void>()) }?;
    Some(up(v))
}

pub fn number_value(n: i64) -> CFRetained<CFType> {
    up(CFNumber::new_i64(n))
}

/// A two-element CFArray, for AXTextMarkerRangeForUnorderedTextMarkers.
pub fn pair(a: &CFType, b: &CFType) -> CFRetained<CFType> {
    up(CFArray::<CFType>::from_objects(&[a, b]))
}

fn get_value<T>(v: &AXValue, ty: AXValueType, out: &mut T) -> bool {
    unsafe { v.r#type() == ty && v.value(ty, NonNull::from(out).cast::<c_void>()) }
}

/// Is this process allowed to use the Accessibility API? With `prompt`,
/// macOS shows its "would like to control this computer" dialog once.
pub fn is_trusted(prompt: bool) -> bool {
    if !prompt {
        return unsafe { objc2_application_services::AXIsProcessTrusted() };
    }
    let key = unsafe { objc2_application_services::kAXTrustedCheckOptionPrompt };
    let opts = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
    unsafe { objc2_application_services::AXIsProcessTrustedWithOptions(Some(opts.as_opaque())) }
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// True while any app has secure keyboard entry on (password prompts,
/// Terminal's Secure Keyboard Entry). We read nothing while it is.
pub fn secure_input_enabled() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

/// Seconds since any key was pressed in this login session. Only the
/// time: no key, no app, and no event tap.
pub fn seconds_since_key_press() -> f64 {
    // kCGEventSourceStateCombinedSessionState, kCGEventKeyDown.
    unsafe { CGEventSourceSecondsSinceLastEventType(0, 10) }
}
