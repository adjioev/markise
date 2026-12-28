//! The panel: a locked-down `WKWebView` (ADR 0023's configuration plus the bridge) docked over the
//! body of an egui side panel, as a subview of winit's view or in a borderless child window.

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSBackingStoreType, NSImage, NSView, NSWindow, NSWindowOrderingMode, NSWindowStyleMask};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest, ns_string};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
};

use super::delegates::{Delegate, error_text};
use super::{lockdown, scheme};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Subview,
    Child,
}

impl Variant {
    pub fn name(self) -> &'static str {
        match self {
            Variant::Subview => "subview",
            Variant::Child => "child-window",
        }
    }
}

const BRIDGE_JS: &str = include_str!("../../pages/bridge.js");

define_class!(
    /// A borderless window that can take the keyboard (a plain borderless one cannot).
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[name = "MarkiseSpikePanelWindow"]
    pub struct PanelWindow;

    impl PanelWindow {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool {
            false
        }
    }
);

struct Panel {
    web: Retained<WKWebView>,
    _delegate: Retained<Delegate>,
    child: Option<Retained<PanelWindow>>,
    /// Last frame set, in winit's view coordinates.
    frame: Option<NSRect>,
    zoom: f64,
    hidden: bool,
}

struct Mac {
    view: Retained<NSView>,
    window: Retained<NSWindow>,
    variant: Variant,
    rules: Option<Retained<WKContentRuleList>>,
    compiling: bool,
    /// The page to load once the rules are compiled.
    waiting: Option<String>,
    panel: Option<Panel>,
}

thread_local! {
    static MAC: RefCell<Option<Mac>> = const { RefCell::new(None) };
}

/// What the page's engine did, for the driver.
pub struct Events {
    pub loaded: AtomicU64,
    pub crashed: AtomicU64,
    pub frames_set: AtomicU64,
    pub refused: Mutex<Vec<String>>,
}

pub static EVENTS: Events = Events {
    loaded: AtomicU64::new(0),
    crashed: AtomicU64::new(0),
    frames_set: AtomicU64::new(0),
    refused: Mutex::new(Vec::new()),
};

fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("the main thread")
}

fn with<R>(f: impl FnOnce(&mut Mac) -> R) -> Option<R> {
    MAC.with(|m| m.borrow_mut().as_mut().map(f))
}

pub fn note_refused(what: &str) {
    EVENTS.refused.lock().unwrap().push(what.to_string());
}

pub fn loaded() {
    EVENTS.loaded.fetch_add(1, Ordering::SeqCst);
}

pub fn crashed() {
    EVENTS.crashed.fetch_add(1, Ordering::SeqCst);
}

/// winit's view and window, from the raw handle; once.
pub fn init(ns_view: *mut std::ffi::c_void, variant: Variant) {
    let view = unsafe { Retained::retain(ns_view.cast::<NSView>()) }.expect("winit's view");
    let window = view.window().expect("winit's window");
    MAC.with(|m| {
        *m.borrow_mut() = Some(Mac {
            view,
            window,
            variant,
            rules: None,
            compiling: false,
            waiting: None,
            panel: None,
        })
    });
}

pub fn is_ready() -> bool {
    MAC.with(|m| m.borrow().is_some())
}

pub fn window() -> Option<Retained<NSWindow>> {
    with(|m| m.window.clone())
}

pub fn view() -> Option<Retained<NSView>> {
    with(|m| m.view.clone())
}

pub fn variant() -> Option<Variant> {
    with(|m| m.variant)
}

/// Whether this system can run a page closed off (macOS 14: the proxy, the feature switches).
pub fn usable() -> bool {
    let mtm = mtm();
    let store = unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) };
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    let prefs = unsafe { config.preferences() };
    lockdown::usable(&store, &prefs)
}

/// Opens `page` (a file of the plugin), after the content rules are compiled.
pub fn open(page: &str) {
    let compile = with(|m| {
        m.waiting = Some(page.to_string());
        let need = m.rules.is_none() && !m.compiling;
        m.compiling |= need;
        need
    });
    if compile == Some(true) {
        compile_rules();
    } else {
        create_waiting();
    }
}

fn compile_rules() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let folder = std::env::temp_dir().join(format!("markise-spike-rules-{}-{nanos}", std::process::id()));
    let _ = std::fs::create_dir_all(&folder);
    let url = NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()));
    let store = unsafe { WKContentRuleListStore::storeWithURL(Some(&url), mtm()) }.expect("a rule store");
    let done = RcBlock::new(move |list: *mut WKContentRuleList, err: *mut NSError| {
        let _ = std::fs::remove_dir_all(&folder);
        if let Some(e) = unsafe { err.as_ref() } {
            eprintln!("spike: content rules failed: {}", error_text(e));
        }
        let list = unsafe { Retained::retain(list) };
        with(|m| {
            m.rules = list;
            m.compiling = false;
        });
        create_waiting();
    });
    unsafe {
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(ns_string!("markise-plugin-no-network")),
            Some(&NSString::from_str(lockdown::RULES)),
            Some(&done),
        );
    }
}

fn create_waiting() {
    let ready = with(|m| m.rules.clone().zip(m.waiting.take()));
    let Some(Some((rules, page))) = ready else {
        return;
    };
    close();
    let panel = new_panel(&rules);
    let request = NSURLRequest::requestWithURL(&NSURL::URLWithString(&NSString::from_str(&format!(
        "{}{page}",
        scheme::ORIGIN
    )))
    .expect("a URL"));
    unsafe { panel.web.loadRequest(&request) };
    with(|m| m.panel = Some(panel));
}

fn configuration(delegate: &Delegate, rules: &WKContentRuleList) -> Retained<WKWebViewConfiguration> {
    let mtm = mtm();
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    unsafe {
        // nothing is kept, nothing is shared with another plugin
        let store = WKWebsiteDataStore::nonPersistentDataStore(mtm);
        lockdown::dead_proxy(&store);
        config.setWebsiteDataStore(&store);
        let content = config.userContentController();
        content.addContentRuleList(rules);
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
            WKUserScript::alloc(mtm),
            &NSString::from_str(BRIDGE_JS),
            WKUserScriptInjectionTime::AtDocumentStart,
            true,
        );
        content.addUserScript(&script);
        content.addScriptMessageHandlerWithReply_contentWorld_name(
            ProtocolObject::from_ref(delegate),
            &WKContentWorld::pageWorld(mtm),
            ns_string!("markise"),
        );
        config.setURLSchemeHandler_forURLScheme(
            Some(ProtocolObject::from_ref(delegate)),
            &NSString::from_str(scheme::SCHEME),
        );
        config.setUpgradeKnownHostsToHTTPS(false);
        config.setMediaTypesRequiringUserActionForPlayback(objc2_web_kit::WKAudiovisualMediaTypes::All);
        let prefs = config.preferences();
        prefs.setJavaScriptCanOpenWindowsAutomatically(false);
        lockdown::engine_features_off(&prefs);
        prefs.setFraudulentWebsiteWarningEnabled(false);
    }
    config
}

fn new_panel(rules: &WKContentRuleList) -> Panel {
    let mtm = mtm();
    let delegate = Delegate::new(mtm);
    let config = configuration(&delegate, rules);
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(320.0, 400.0));
    let web = unsafe { WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), rect, &config) };
    unsafe {
        web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        web.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        web.setInspectable(false);
    }
    let (view, window, variant) = with(|m| (m.view.clone(), m.window.clone(), m.variant)).expect("init");
    let child = match variant {
        Variant::Subview => {
            view.addSubview(&web);
            None
        }
        Variant::Child => Some(child_window(&window, &web, rect)),
    };
    Panel {
        web,
        _delegate: delegate,
        child,
        frame: None,
        zoom: 1.0,
        hidden: false,
    }
}

fn child_window(parent: &NSWindow, web: &WKWebView, rect: NSRect) -> Retained<PanelWindow> {
    let mtm = mtm();
    let child: Retained<PanelWindow> = unsafe {
        msg_send![
            PanelWindow::alloc(mtm),
            initWithContentRect: rect,
            styleMask: NSWindowStyleMask::Borderless,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { child.setReleasedWhenClosed(false) };
    child.setExcludedFromWindowsMenu(true);
    child.setHasShadow(false);
    child.setContentView(Some(web));
    unsafe { parent.addChildWindow_ordered(&child, NSWindowOrderingMode::Above) };
    child
}

/// The panel's body, in window points from the top left (egui points times the zoom).
/// The view's frame is set only when it changed (ADR 0029 §3).
pub fn place(x: f64, y: f64, w: f64, h: f64, zoom: f64) {
    with(|m| {
        let Some(p) = m.panel.as_mut() else { return };
        let height = m.view.bounds().size.height;
        let top = if m.view.isFlipped() { y } else { height - y - h };
        let rect = NSRect::new(NSPoint::new(x, top), NSSize::new(w, h));
        if p.frame != Some(rect) {
            p.frame = Some(rect);
            EVENTS.frames_set.fetch_add(1, Ordering::Relaxed);
            match &p.child {
                None => p.web.setFrame(rect),
                Some(child) => {
                    let in_window = m.view.convertRect_toView(rect, None);
                    child.setFrame_display(m.window.convertRectToScreen(in_window), true);
                }
            }
        }
        if (p.zoom - zoom).abs() > 1e-6 {
            p.zoom = zoom;
            unsafe { p.web.setPageZoom(zoom) };
        }
    });
}

/// While egui draws over the panel, the native view steps aside (its snapshot stands in).
pub fn set_hidden(hidden: bool) {
    with(|m| {
        let Some(p) = m.panel.as_mut() else { return };
        if p.hidden == hidden {
            return;
        }
        p.hidden = hidden;
        match &p.child {
            None => p.web.setHidden(hidden),
            Some(child) => {
                child.setAlphaValue(if hidden { 0.0 } else { 1.0 });
                child.setIgnoresMouseEvents(hidden);
            }
        }
    });
}

pub fn is_open() -> bool {
    with(|m| m.panel.is_some()).unwrap_or(false)
}

pub fn close() {
    let panel = with(|m| m.panel.take()).flatten();
    let Some(p) = panel else { return };
    let window = window().expect("init");
    unsafe {
        p.web.stopLoading();
        p.web.configuration().userContentController().removeAllScriptMessageHandlers();
        p.web.setNavigationDelegate(None);
        p.web.setUIDelegate(None);
    }
    match &p.child {
        None => p.web.removeFromSuperview(),
        Some(child) => {
            window.removeChildWindow(child);
            child.orderOut(None);
            child.setContentView(None);
        }
    }
    super::host::forget_all();
}

pub fn web() -> Option<Retained<WKWebView>> {
    with(|m| m.panel.as_ref().map(|p| p.web.clone())).flatten()
}

/// The window the page's view is in.
pub fn web_window() -> Option<Retained<NSWindow>> {
    with(|m| {
        let p = m.panel.as_ref()?;
        Some(match &p.child {
            Some(c) => Retained::into_super(c.clone()),
            None => m.window.clone(),
        })
    })
    .flatten()
}

pub fn child_window_number() -> Option<isize> {
    with(|m| m.panel.as_ref()?.child.as_ref().map(|c| c.windowNumber())).flatten()
}

/// The page's process (WebKit SPI; measurement only).
pub fn pid() -> Option<i32> {
    let web = web()?;
    let there: bool = unsafe { msg_send![&*web, respondsToSelector: objc2::sel!(_webProcessIdentifier)] };
    if !there {
        return None;
    }
    let pid: i32 = unsafe { msg_send![&*web, _webProcessIdentifier] };
    (pid > 0).then_some(pid)
}

pub fn reload() {
    if let Some(web) = web() {
        unsafe { web.reload() };
    }
}

/// A point of the page (CSS pixels from its top left) in its window's coordinates.
pub fn page_point_in_window(x: f64, y: f64) -> Option<NSPoint> {
    let web = web()?;
    let zoom = with(|m| m.panel.as_ref().map(|p| p.zoom)).flatten().unwrap_or(1.0);
    let (x, y) = (x * zoom, y * zoom);
    let local = if web.isFlipped() { NSPoint::new(x, y) } else { NSPoint::new(x, web.bounds().size.height - y) };
    Some(web.convertPoint_toView(local, None))
}

/// Runs `body` in the page's world with one string argument `arg`; the answer is text.
pub fn eval(body: &str, arg: &str, done: impl FnOnce(Result<String, String>) + 'static) {
    eval_ns(body, &NSString::from_str(arg), done);
}

/// As [`eval`], with the argument already made (off the UI thread, say).
pub fn eval_ns(body: &str, value: &NSString, done: impl FnOnce(Result<String, String>) + 'static) {
    let Some(web) = web() else {
        return done(Err("no panel".into()));
    };
    let key = NSString::from_str("arg");
    let args = NSDictionary::<NSString, AnyObject>::from_slices(&[&*key], &[value as &AnyObject]);
    let done = RefCell::new(Some(done));
    let block = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
        let Some(done) = done.borrow_mut().take() else { return };
        if let Some(e) = unsafe { error.as_ref() } {
            let message = e
                .userInfo()
                .objectForKey(ns_string!("WKJavaScriptExceptionMessage"))
                .and_then(|o| o.downcast_ref::<NSString>().map(|s| s.to_string()))
                .unwrap_or_else(|| error_text(e));
            return done(Err(message));
        }
        let text = unsafe { result.as_ref() }.map_or(String::new(), |o| {
            o.downcast_ref::<NSString>().map_or_else(
                || o.downcast_ref::<NSNumber>().map_or(String::new(), |n| n.doubleValue().to_string()),
                |s| s.to_string(),
            )
        });
        done(Ok(text));
    });
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(body),
            Some(&args),
            None,
            &WKContentWorld::pageWorld(mtm()),
            Some(&block),
        );
    }
}

/// An event to the page: data as an argument, never as script text.
pub fn event(json: &str) {
    eval("window.__markiseEvent(arg); return 1;", json, |_| {});
}

/// The view's picture, as RGBA rows, with what the UI thread spent on it.
pub fn snapshot(done: impl FnOnce(Option<(usize, usize, Vec<u8>)>, f64) + 'static) {
    let Some(web) = web() else {
        return done(None, 0.0);
    };
    let done = RefCell::new(Some(done));
    let block = RcBlock::new(move |image: *mut NSImage, _error: *mut NSError| {
        let Some(done) = done.borrow_mut().take() else { return };
        let t = Instant::now();
        let Some(image) = (unsafe { image.as_ref() }) else {
            return done(None, 0.0);
        };
        let cg = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) };
        let bytes = cg.and_then(|cg| super::capture::rgba(&cg));
        done(bytes, t.elapsed().as_secs_f64() * 1e3);
    });
    unsafe { web.takeSnapshotWithConfiguration_completionHandler(None, &block) };
}

/// Focus: the keyboard goes to the panel's page.
pub fn focus_panel() {
    with(|m| {
        let Some(p) = m.panel.as_ref() else { return };
        match &p.child {
            None => {
                m.window.makeFirstResponder(Some(&p.web));
            }
            Some(child) => {
                child.makeKeyWindow();
                child.makeFirstResponder(Some(&p.web));
            }
        }
    });
}

/// Focus: the keyboard goes back to the document (winit's view).
pub fn focus_document() {
    with(|m| {
        m.window.makeKeyWindow();
        m.window.makeFirstResponder(Some(&m.view));
    });
}

/// Whether the page has the keyboard: the one fact the app keeps (ADR 0029 §3).
pub fn panel_focused() -> bool {
    with(|m| {
        let Some(p) = m.panel.as_ref() else { return false };
        match &p.child {
            Some(child) => child.isKeyWindow(),
            None => m.window.firstResponder().is_some_and(|r| {
                r.downcast_ref::<NSView>().is_some_and(|v| v.isDescendantOf(&p.web))
            }),
        }
    })
    .unwrap_or(false)
}
