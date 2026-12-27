//! macOS: the panel in WebKit, the native menu, made-up input, pictures and the accessibility tree.

pub mod ax;
pub mod capture;
pub mod delegates;
pub mod host;
pub mod input;
pub mod lockdown;
pub mod menu;
pub mod panel;
pub mod scheme;

use dispatch2::DispatchQueue;

/// Runs `f` on the main thread, between events (not inside an egui frame).
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    DispatchQueue::main().exec_async(f);
}

/// The app in front and its window the key window: made-up input goes to the key window.
pub fn activate() -> bool {
    let mtm = objc2::MainThreadMarker::new().expect("main");
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
    if app.isActive() {
        // already in front: the key window (the panel's, maybe) stays as it is
        return true;
    }
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    if let Some(w) = panel::window() {
        w.makeKeyAndOrderFront(None);
    }
    app.isActive()
}

pub fn is_active() -> bool {
    let mtm = objc2::MainThreadMarker::new().expect("main");
    objc2_app_kit::NSApplication::sharedApplication(mtm).isActive()
}
