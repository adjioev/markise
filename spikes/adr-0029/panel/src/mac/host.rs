//! The bridge's UI-thread side: a frame arrives from WebKit on the main thread, is checked,
//! copied and handed to the worker; an answer comes back on the main thread and goes to the
//! page through WebKit's reply block. This is all the UI thread does for a read.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::NSString;
use objc2_web_kit::WKScriptMessage;

use crate::bridge::{Inbound, error};

/// ADR 0029 §6: 200 messages a second per plugin, 1 MiB a message from the page.
const RATE_PER_SECOND: u32 = 200;
const MESSAGE_LIMIT: usize = 1 << 20;

type Reply = RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>;

thread_local! {
    static REPLIES: RefCell<HashMap<u64, Reply>> = RefCell::new(HashMap::new());
    static WORKER: RefCell<Option<Sender<Inbound>>> = const { RefCell::new(None) };
    static WINDOW: RefCell<(Option<Instant>, u32)> = const { RefCell::new((None, 0)) };
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// What the UI thread spent on the bridge.
pub struct Stats {
    pub received: AtomicU64,
    pub refused: AtomicU64,
    /// Main-thread time in [`received`], nanoseconds.
    pub in_ns: AtomicU64,
    /// Main-thread time in [`answer`], nanoseconds.
    pub out_ns: AtomicU64,
    /// Main-thread milliseconds of each answer over 256 KiB (the 1 MiB slice).
    pub big_answers_ms: Mutex<Vec<(usize, f64)>>,
}

pub static STATS: Stats = Stats {
    received: AtomicU64::new(0),
    refused: AtomicU64::new(0),
    in_ns: AtomicU64::new(0),
    out_ns: AtomicU64::new(0),
    big_answers_ms: Mutex::new(Vec::new()),
};

pub fn install(worker: Sender<Inbound>) {
    WORKER.with(|w| *w.borrow_mut() = Some(worker));
}

fn reply_now(reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>, json: &str) {
    let text = NSString::from_str(json);
    reply.call((Retained::as_ptr(&text) as *mut AnyObject, std::ptr::null_mut()));
}

fn over_rate() -> bool {
    WINDOW.with(|w| {
        let mut w = w.borrow_mut();
        let now = Instant::now();
        if w.0.is_none_or(|start| now.duration_since(start).as_secs_f64() >= 1.0) {
            *w = (Some(now), 0);
        }
        w.1 += 1;
        w.1 > RATE_PER_SECOND
    })
}

fn refuse(reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>, code: &str, why: &str) {
    STATS.refused.fetch_add(1, Ordering::Relaxed);
    reply_now(reply, &error(serde_json::Value::Null, code, why).to_string());
}

pub fn received(message: &WKScriptMessage, reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>) {
    let t = Instant::now();
    STATS.received.fetch_add(1, Ordering::Relaxed);
    take(message, reply);
    let ns = t.elapsed().as_nanos() as u64;
    STATS.in_ns.fetch_add(ns, Ordering::Relaxed);
}

fn take(message: &WKScriptMessage, reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>) {
    let frame = unsafe { message.frameInfo() };
    let origin = unsafe { frame.securityOrigin() };
    let ours = unsafe { origin.protocol() }.to_string() == super::scheme::SCHEME;
    if !unsafe { frame.isMainFrame() } || !ours {
        return refuse(reply, "permission_denied", "only the plugin's own main frame");
    }
    if over_rate() {
        return refuse(reply, "flooding", "over 200 messages a second");
    }
    let body = unsafe { message.body() };
    let Some(text) = body.downcast_ref::<NSString>() else {
        return refuse(reply, "malformed", "a frame is a string");
    };
    if text.length() > MESSAGE_LIMIT {
        return refuse(reply, "too_large", "at most 1 MiB a message");
    }
    let raw = text.to_string();
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    REPLIES.with(|r| r.borrow_mut().insert(key, reply.copy()));
    let sent = WORKER.with(|w| w.borrow().as_ref().map(|w| w.send(Inbound { key, raw })));
    if !matches!(sent, Some(Ok(()))) {
        let reply = REPLIES.with(|r| r.borrow_mut().remove(&key));
        if let Some(reply) = reply {
            refuse(&reply, "unavailable", "the bridge is gone");
        }
    }
}

/// On the main thread: the page gets its answer.
pub fn answer(key: u64, json: &str) {
    let t = Instant::now();
    let Some(reply) = REPLIES.with(|r| r.borrow_mut().remove(&key)) else {
        return;
    };
    reply_now(&reply, json);
    let elapsed = t.elapsed();
    STATS.out_ns.fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
    if json.len() > 256 * 1024 {
        let ms = elapsed.as_secs_f64() * 1e3;
        STATS.big_answers_ms.lock().unwrap().push((json.len(), ms));
    }
}

/// A page that is gone gets no answers; its blocks are dropped.
pub fn forget_all() {
    REPLIES.with(|r| r.borrow_mut().clear());
}
