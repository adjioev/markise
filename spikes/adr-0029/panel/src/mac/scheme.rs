//! `markise-plugin://spike/<file>`: the plugin's own files, from memory, with the panel's CSP.
//! Nothing else exists for the page.

use std::cell::RefCell;

use objc2::AnyThread;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSData, NSDictionary, NSError, NSHTTPURLResponse, NSString, NSURL, ns_string};
use objc2_web_kit::WKURLSchemeTask;

use super::delegates::url_text;
use super::lockdown;

pub const SCHEME: &str = "markise-plugin";
pub const ORIGIN: &str = "markise-plugin://spike/";

const FILES: &[(&str, &str)] = &[
    ("fixture.html", include_str!("../../pages/fixture.html")),
    ("fixture.css", include_str!("../../pages/fixture.css")),
    ("fixture.js", include_str!("../../pages/fixture.js")),
    ("hostile.html", include_str!("../../pages/hostile.html")),
    ("hostile.js", include_str!("../../pages/hostile.js")),
    ("forbidden.html", include_str!("../../pages/forbidden.html")),
    ("forbidden.js", include_str!("../../pages/forbidden.js")),
    ("forbidden-attempts.js", include_str!("../../pages/forbidden-attempts.js")),
];

thread_local! {
    /// The listener the forbidden page aims at (`host:port`).
    static TARGET: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn set_target(target: &str) {
    TARGET.with(|t| *t.borrow_mut() = target.to_string());
}

fn file(path: &str) -> Option<String> {
    let (_, body) = FILES.iter().find(|(name, _)| *name == path)?;
    let target = TARGET.with(|t| t.borrow().clone());
    Some(body.replace("TARGET", &target).replace("CELLpx", "8px"))
}

fn mime_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html",
        "css" => "text/css",
        "js" => "text/javascript",
        _ => "application/octet-stream",
    }
}

pub fn serve(task: &ProtocolObject<dyn WKURLSchemeTask>) {
    let url = unsafe { task.request() }.URL().map_or(String::new(), |u| url_text(&u));
    let path = url.strip_prefix(ORIGIN).unwrap_or("");
    let path = path.split(['?', '#']).next().unwrap_or("");
    match file(path) {
        Some(body) => respond(task, 200, &url, Some(mime_of(path)), body.as_bytes()),
        None => respond(task, 404, &url, None, &[]),
    }
}

fn respond(task: &ProtocolObject<dyn WKURLSchemeTask>, status: isize, url: &str, mime: Option<&str>, bytes: &[u8]) {
    let fail_with = |code| {
        let error = unsafe { NSError::errorWithDomain_code_userInfo(ns_string!("markise"), code, None) };
        unsafe { task.didFailWithError(&error) };
    };
    let Some(nsurl) = NSURL::URLWithString(&NSString::from_str(url)) else {
        return fail_with(1);
    };
    let mut keys = vec![ns_string!("Content-Security-Policy")];
    let csp = NSString::from_str(lockdown::CSP);
    let mut values = vec![&*csp];
    let mime = mime.map(NSString::from_str);
    if let Some(m) = &mime {
        keys.push(ns_string!("Content-Type"));
        values.push(m);
    }
    let headers = NSDictionary::<NSString, NSString>::from_slices(&keys, &values);
    let Some(response) = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
        NSHTTPURLResponse::alloc(),
        &nsurl,
        status,
        Some(ns_string!("HTTP/1.1")),
        Some(&headers),
    ) else {
        return fail_with(2);
    };
    unsafe {
        task.didReceiveResponse(&response);
        if !bytes.is_empty() {
            task.didReceiveData(&NSData::with_bytes(bytes));
        }
        task.didFinish();
    }
}
