//! What a screen reader sees. Two looks: the tree as this process's own objects answer it
//! (NSAccessibility, on the main thread), and the tree as the accessibility server hands it to any
//! client (AXUIElement on this process, from another thread; needs the Accessibility permission of
//! the app that started the spike). Only the second crosses into the page's process.

use std::ffi::{CStr, c_char, c_void};

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSString};

/// The tree under `root` (an NSWindow), one line per element: depth, role, title or label.
pub fn in_process(root: &AnyObject, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    walk(root, 0, limit, &mut out);
    out
}

fn text(o: &AnyObject, selector: objc2::runtime::Sel) -> String {
    let responds: bool = unsafe { msg_send![o, respondsToSelector: selector] };
    if !responds {
        return String::new();
    }
    let value: Option<Retained<AnyObject>> = unsafe { msg_send![o, performSelector: selector] };
    value
        .and_then(|v| v.downcast_ref::<NSString>().map(|s| s.to_string()))
        .unwrap_or_default()
}

fn walk(o: &AnyObject, depth: usize, limit: usize, out: &mut Vec<String>) {
    if out.len() >= limit || depth > 14 {
        return;
    }
    let role = text(o, objc2::sel!(accessibilityRole));
    let mut name = text(o, objc2::sel!(accessibilityTitle));
    if name.is_empty() {
        name = text(o, objc2::sel!(accessibilityLabel));
    }
    out.push(format!("{}{} {:?}", "  ".repeat(depth), role, name));
    let responds: bool = unsafe { msg_send![o, respondsToSelector: objc2::sel!(accessibilityChildren)] };
    if !responds {
        return;
    }
    let kids: Option<Retained<NSArray<AnyObject>>> = unsafe { msg_send![o, accessibilityChildren] };
    for k in kids.map(|k| k.to_vec()).unwrap_or_default() {
        walk(&k, depth + 1, limit, out);
    }
}

type Ref = *const c_void;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: Ref, value: *mut Ref) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, encoding: u32) -> Ref;
    fn CFStringGetCString(s: Ref, buf: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFGetTypeID(cf: Ref) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: Ref) -> isize;
    fn CFArrayGetValueAtIndex(a: Ref, i: isize) -> Ref;
    fn CFRelease(cf: Ref);
}

const UTF8: u32 = 0x0800_0100;

pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

fn cf_string(s: &CStr) -> Ref {
    unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) }
}

fn attribute(e: Ref, name: &CStr) -> Option<Ref> {
    let key = cf_string(name);
    let mut value: Ref = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(e, key, &mut value) };
    unsafe { CFRelease(key) };
    (err == 0 && !value.is_null()).then_some(value)
}

fn string_attribute(e: Ref, name: &CStr) -> String {
    let Some(v) = attribute(e, name) else { return String::new() };
    let mut out = String::new();
    if unsafe { CFGetTypeID(v) == CFStringGetTypeID() } {
        let mut buf = vec![0 as c_char; 512];
        if unsafe { CFStringGetCString(v, buf.as_mut_ptr(), buf.len() as isize, UTF8) } != 0 {
            out = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
        }
    }
    unsafe { CFRelease(v) };
    out
}

fn ax_walk(e: Ref, depth: usize, limit: usize, out: &mut Vec<String>) {
    if out.len() >= limit || depth > 16 {
        return;
    }
    let role = string_attribute(e, c"AXRole");
    let mut name = string_attribute(e, c"AXTitle");
    if name.is_empty() {
        name = string_attribute(e, c"AXDescription");
    }
    out.push(format!("{}{} {:?}", "  ".repeat(depth), role, name));
    let Some(kids) = attribute(e, c"AXChildren") else { return };
    if unsafe { CFGetTypeID(kids) == CFArrayGetTypeID() } {
        for i in 0..unsafe { CFArrayGetCount(kids) } {
            ax_walk(unsafe { CFArrayGetValueAtIndex(kids, i) }, depth + 1, limit, out);
        }
    }
    unsafe { CFRelease(kids) };
}

/// The tree of this process as the accessibility server serves it. Call off the main thread: the
/// main thread answers.
pub fn as_server_sees(pid: i32, limit: usize) -> Vec<String> {
    let app = unsafe { AXUIElementCreateApplication(pid) };
    unsafe { AXUIElementSetMessagingTimeout(app, 3.0) };
    let mut out = Vec::new();
    ax_walk(app, 0, limit, &mut out);
    unsafe { CFRelease(app) };
    out
}
