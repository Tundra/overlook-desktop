//! Finds System Settings on screen. macOS gives window positions to every app; titles and
//! contents would need Screen Recording, and are not read.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSRunningApplication, NSScreen, NSWorkspace};
use objc2_core_graphics::{kCGNullWindowID, CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{ns_string, NSArray, NSDictionary, NSNumber, NSRect, NSSize, NSString};

use super::geometry::from_top_left;

type Info = NSDictionary<NSString, AnyObject>;

const BUNDLE_ID: &str = "com.apple.systempreferences";
/// Smaller windows are its popovers and sheets.
const MIN_SIDE: f64 = 300.0;

pub fn is_running() -> bool {
    !NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(BUNDLE_ID))
        .is_empty()
}

/// The frame of System Settings while the user is in it.
pub fn frame(mtm: MainThreadMarker) -> Option<NSRect> {
    let front = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    if front.bundleIdentifier()?.to_string() != BUNDLE_ID {
        return None;
    }
    let pid = front.processIdentifier();
    let primary_height = NSScreen::screens(mtm).firstObject()?.frame().size.height;

    on_screen_windows()?
        .iter()
        .filter(|info| {
            number(info, ns_string!("kCGWindowOwnerPID")).map(|n| n.as_i32()) == Some(pid)
                && number(info, ns_string!("kCGWindowLayer")).map(|n| n.as_i32()) == Some(0)
        })
        .filter_map(|info| bounds(&info, primary_height))
        .filter(|frame| frame.size.width >= MIN_SIDE && frame.size.height >= MIN_SIDE)
        .max_by(|a, b| (a.size.width * a.size.height).total_cmp(&(b.size.width * b.size.height)))
}

#[allow(unsafe_code)]
fn on_screen_windows() -> Option<Retained<NSArray<Info>>> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID)?;
    // SAFETY: CFArray and NSArray are toll-free bridged, and this call is documented to return
    // dictionaries with string keys. The array is retained before `list` is released.
    unsafe {
        Retained::retain(
            std::ptr::from_ref(&*list)
                .cast::<NSArray<Info>>()
                .cast_mut(),
        )
    }
}

fn number(info: &Info, key: &NSString) -> Option<Retained<NSNumber>> {
    info.objectForKey(key)?.downcast::<NSNumber>().ok()
}

#[allow(unsafe_code)]
fn bounds(info: &Info, primary_height: f64) -> Option<NSRect> {
    let bounds = info
        .objectForKey(ns_string!("kCGWindowBounds"))?
        .downcast::<NSDictionary>()
        .ok()?;
    // SAFETY: the bounds dictionary has string keys, like every CGRect dictionary.
    let bounds = unsafe { Retained::cast_unchecked::<Info>(bounds) };
    let side = |key: &NSString| number(&bounds, key).map(|n| n.as_f64());
    Some(from_top_left(
        side(ns_string!("X"))?,
        side(ns_string!("Y"))?,
        NSSize::new(side(ns_string!("Width"))?, side(ns_string!("Height"))?),
        primary_height,
    ))
}
