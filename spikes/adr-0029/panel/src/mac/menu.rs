//! A minimal native menu, as the app's (muda) menu routes chords: app chords reach the app from
//! inside the panel through key equivalents; Undo, Paste and Select All go to the panel's own field
//! when the panel has the keyboard, else to the document (ADR 0029 §3, "Shortcuts").

use std::sync::atomic::{AtomicU64, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

use super::{input, panel};

pub struct Counts {
    pub palette: AtomicU64,
    pub next_pane: AtomicU64,
    pub to_panel: AtomicU64,
    pub to_document: AtomicU64,
}

pub static COUNTS: Counts = Counts {
    palette: AtomicU64::new(0),
    next_pane: AtomicU64::new(0),
    to_panel: AtomicU64::new(0),
    to_document: AtomicU64::new(0),
};

/// Edit commands the panel's field takes when it has the keyboard.
fn route(action: Sel) {
    if panel::panel_focused() {
        COUNTS.to_panel.fetch_add(1, Ordering::SeqCst);
        let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("main"));
        unsafe { app.sendAction_to_from(action, None, None) };
    } else {
        COUNTS.to_document.fetch_add(1, Ordering::SeqCst);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarkiseSpikeMenuTarget"]
    pub struct Target;

    impl Target {
        #[unsafe(method(spikePalette:))]
        fn palette(&self, _sender: Option<&AnyObject>) {
            COUNTS.palette.fetch_add(1, Ordering::SeqCst);
        }

        #[unsafe(method(spikeNextPane:))]
        fn next_pane(&self, _sender: Option<&AnyObject>) {
            COUNTS.next_pane.fetch_add(1, Ordering::SeqCst);
            if panel::panel_focused() {
                panel::focus_document();
            } else {
                panel::focus_panel();
            }
        }

        #[unsafe(method(spikeUndo:))]
        fn undo(&self, _sender: Option<&AnyObject>) {
            route(sel!(undo:));
        }

        #[unsafe(method(spikePaste:))]
        fn paste(&self, _sender: Option<&AnyObject>) {
            route(sel!(paste:));
        }

        #[unsafe(method(spikeSelectAll:))]
        fn select_all(&self, _sender: Option<&AnyObject>) {
            route(sel!(selectAll:));
        }
    }
);

thread_local! {
    static TARGET: std::cell::RefCell<Option<Retained<Target>>> = const { std::cell::RefCell::new(None) };
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    action: Sel,
    key: &str,
    flags: NSEventModifierFlags,
    target: Option<&Target>,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
    item.setKeyEquivalentModifierMask(flags);
    if let Some(t) = target {
        unsafe { item.setTarget(Some(t)) };
    }
    item
}

fn submenu(mtm: MainThreadMarker, title: &str, items: &[Retained<NSMenuItem>]) -> Retained<NSMenuItem> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
    for i in items {
        menu.addItem(i);
    }
    let holder = NSMenuItem::new(mtm);
    holder.setSubmenu(Some(&menu));
    holder
}

/// While the panel has the keyboard, a chord goes to the menu before the page sees it: WebKit takes
/// every key equivalent for the page and, measured, the menu never gets it back. `SPIKE_NO_MONITOR=1`
/// leaves this out, to measure without.
fn install_monitor() {
    if std::env::var_os("SPIKE_NO_MONITOR").is_some() {
        return;
    }
    let block = block2::RcBlock::new(|event: std::ptr::NonNull<objc2_app_kit::NSEvent>| -> *mut objc2_app_kit::NSEvent {
        let e = unsafe { event.as_ref() };
        let flags = e.modifierFlags();
        let chord = flags.contains(NSEventModifierFlags::Command) || e.keyCode() == input::F6;
        if chord && panel::panel_focused() {
            let app = NSApplication::sharedApplication(MainThreadMarker::new().expect("main"));
            if app.mainMenu().is_some_and(|m| m.performKeyEquivalent(e)) {
                return std::ptr::null_mut();
            }
        }
        event.as_ptr()
    });
    let mask = objc2_app_kit::NSEventMask::KeyDown;
    let monitor = unsafe { objc2_app_kit::NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
    MONITOR.with(|m| *m.borrow_mut() = monitor);
}

thread_local! {
    static MONITOR: std::cell::RefCell<Option<Retained<AnyObject>>> = const { std::cell::RefCell::new(None) };
}

pub fn install() {
    install_monitor();
    let mtm = MainThreadMarker::new().expect("main");
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };
    let t = Some(&*target);
    let cmd = input::command();
    let none = input::no_flags();
    let f6 = input::F6_CHAR.to_string();
    let app_menu = submenu(mtm, "Spike", &[item(mtm, "Quit", sel!(terminate:), "q", cmd, None)]);
    let edit = submenu(
        mtm,
        "Edit",
        &[
            item(mtm, "Undo", sel!(spikeUndo:), "z", cmd, t),
            item(mtm, "Paste", sel!(spikePaste:), "v", cmd, t),
            item(mtm, "Select All", sel!(spikeSelectAll:), "a", cmd, t),
        ],
    );
    let go = submenu(
        mtm,
        "Go",
        &[
            item(mtm, "Command Palette", sel!(spikePalette:), "p", input::command_shift(), t),
            item(mtm, "Next Pane", sel!(spikeNextPane:), &f6, none, t),
        ],
    );
    let bar = NSMenu::new(mtm);
    bar.addItem(&app_menu);
    bar.addItem(&edit);
    bar.addItem(&go);
    NSApplication::sharedApplication(mtm).setMainMenu(Some(&bar));
    TARGET.with(|s| *s.borrow_mut() = Some(target));
}
