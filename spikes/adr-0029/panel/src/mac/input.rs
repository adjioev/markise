//! Input made in this process, as AppKit would deliver it: key and mouse events posted to
//! `NSApp`'s queue, so monitors, key equivalents and the view hierarchy see them as real ones. Needs this app active with its window key (the driver activates it). IME and dead keys
//! cannot be made this way: they come from the input method, so they are on the owner's checklist.

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
use objc2_foundation::{NSPoint, NSProcessInfo, NSString};

fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("the main thread")
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// macOS virtual key codes (US layout positions) for the letters the driver types.
pub fn key_code(c: char) -> u16 {
    const CODES: &[(char, u16)] = &[
        ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7), ('c', 8), ('v', 9),
        ('b', 11), ('q', 12), ('w', 13), ('e', 14), ('r', 15), ('y', 16), ('t', 17), ('o', 31), ('u', 32),
        ('i', 34), ('p', 35), ('l', 37), ('j', 38), ('k', 40), ('n', 45), ('m', 46),
    ];
    CODES.iter().find(|(k, _)| *k == c).map_or(0, |(_, code)| *code)
}

pub const F6: u16 = 97;
pub const ESCAPE: u16 = 53;
/// NSF6FunctionKey
pub const F6_CHAR: char = '\u{F709}';

fn key_event(kind: NSEventType, window: &NSWindow, chars: &str, code: u16, flags: NSEventModifierFlags) -> Retained<NSEvent> {
    let text = NSString::from_str(chars);
    let plain = NSString::from_str(&chars.to_lowercase());
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        kind,
        NSPoint::new(0.0, 0.0),
        flags,
        now(),
        window.windowNumber(),
        None,
        &text,
        &plain,
        false,
        code,
    )
    .expect("a key event")
}

/// One key press and release, posted to the application's queue: it is taken from there as a real
/// key is (local event monitors, key equivalents, the key window), on the next turn of the run loop.
pub fn key(window: &NSWindow, chars: &str, code: u16, flags: NSEventModifierFlags) {
    let app = NSApplication::sharedApplication(mtm());
    app.postEvent_atStart(&key_event(NSEventType::KeyDown, window, chars, code, flags), false);
    app.postEvent_atStart(&key_event(NSEventType::KeyUp, window, chars, code, flags), false);
}

pub fn command() -> NSEventModifierFlags {
    NSEventModifierFlags::Command
}

pub fn command_shift() -> NSEventModifierFlags {
    NSEventModifierFlags::Command | NSEventModifierFlags::Shift
}

pub fn no_flags() -> NSEventModifierFlags {
    NSEventModifierFlags::empty()
}

/// What a real F-key press carries.
pub fn function_key() -> NSEventModifierFlags {
    NSEventModifierFlags::Function
}

fn mouse_event(kind: NSEventType, window: &NSWindow, at: NSPoint) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        at,
        NSEventModifierFlags::empty(),
        now(),
        window.windowNumber(),
        None,
        0,
        1,
        if kind == NSEventType::LeftMouseUp { 0.0 } else { 1.0 },
    )
    .expect("a mouse event")
}

/// A click at `at` (the window's coordinates, from the bottom left).
pub fn click(window: &NSWindow, at: NSPoint) {
    let app = NSApplication::sharedApplication(mtm());
    app.postEvent_atStart(&mouse_event(NSEventType::LeftMouseDown, window, at), false);
    app.postEvent_atStart(&mouse_event(NSEventType::LeftMouseUp, window, at), false);
}

pub fn mouse(window: &NSWindow, kind: NSEventType, at: NSPoint) {
    let app = NSApplication::sharedApplication(mtm());
    app.postEvent_atStart(&mouse_event(kind, window, at), false);
}
