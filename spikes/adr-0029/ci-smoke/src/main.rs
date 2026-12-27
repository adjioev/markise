//! One bridge round trip with a stub host (ADR 0029 §14, CI part).
//!
//! The page says `hello`; the stub host answers as data (a JSON string handed to a function, never
//! spliced into script); the page acknowledges what it got; the host checks it and exits 0.
//! Exit 1 on anything else, and after 60 s whatever happens.
//!
//! Windows: the web view is a WebView2 child of a winit window, in this process (ADR 0029 §3, A).
//! Linux: the web view lives in a helper process (this program with `--helper`, WebKitGTK); the
//! frames travel over its stdin and stdout, one JSON per line (ADR 0029 §3, B).

use serde_json::{Value, json};

const PAGE: &str = r#"<!doctype html><html><body><p>ADR 0029 CI smoke</p><script>
window.__markiseEvent = (text) => {
  window.ipc.postMessage(JSON.stringify({ ack: JSON.parse(text) }));
};
window.ipc.postMessage(JSON.stringify({ id: 1, method: 'hello' }));
</script></body></html>"#;

/// What the stub host says to a frame from the page.
enum Step {
    Answer(String),
    Done,
    Fail(String),
}

fn host(frame: &str) -> Step {
    let Ok(m) = serde_json::from_str::<Value>(frame) else {
        return Step::Fail(format!("not JSON: {frame}"));
    };
    if m["method"] == "hello" {
        return Step::Answer(json!({ "id": m["id"], "result": { "api": 1, "minor": 0 } }).to_string());
    }
    let ack = &m["ack"];
    if ack["id"] == 1 && ack["result"]["api"] == 1 {
        return Step::Done;
    }
    Step::Fail(format!("unexpected frame: {frame}"))
}

/// The script that hands an answer to the page: the answer is a JSON string literal.
fn deliver(answer: &str) -> String {
    format!("window.__markiseEvent({})", serde_json::to_string(answer).expect("a string"))
}

fn watchdog() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(60));
        eprintln!("ci-smoke: no round trip within 60 s");
        std::process::exit(1);
    });
}

fn main() {
    watchdog();
    platform::run();
}

#[cfg(windows)]
mod platform {
    use std::time::Instant;

    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
    use winit::window::{Window, WindowId};
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{Rect, WebView, WebViewBuilder};

    use super::{PAGE, Step, deliver, host};

    struct App {
        proxy: EventLoopProxy<String>,
        window: Option<Window>,
        web: Option<WebView>,
        start: Instant,
    }

    impl ApplicationHandler<String> for App {
        fn resumed(&mut self, el: &ActiveEventLoop) {
            let attrs = Window::default_attributes().with_title("ADR 0029 CI smoke");
            let window = el.create_window(attrs).expect("a window");
            let proxy = self.proxy.clone();
            let bounds = Rect {
                position: LogicalPosition::new(0, 0).into(),
                size: LogicalSize::new(400, 300).into(),
            };
            let web = WebViewBuilder::new()
                .with_html(PAGE)
                .with_bounds(bounds)
                .with_ipc_handler(move |req| {
                    let _ = proxy.send_event(req.body().clone());
                })
                .build_as_child(&window)
                .expect("a WebView2 child");
            self.window = Some(window);
            self.web = Some(web);
        }

        fn user_event(&mut self, el: &ActiveEventLoop, frame: String) {
            match host(&frame) {
                Step::Answer(a) => {
                    let web = self.web.as_ref().expect("the web view");
                    web.evaluate_script(&deliver(&a)).expect("evaluate");
                }
                Step::Done => {
                    println!("ROUND TRIP OK in {:.0} ms (WebView2, in process)", self.start.elapsed().as_secs_f64() * 1e3);
                    el.exit();
                }
                Step::Fail(why) => {
                    eprintln!("ci-smoke: {why}");
                    std::process::exit(1);
                }
            }
        }

        fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, e: WindowEvent) {
            if matches!(e, WindowEvent::CloseRequested) {
                el.exit();
            }
        }
    }

    pub fn run() {
        let el = EventLoop::<String>::with_user_event().build().expect("an event loop");
        let mut app = App { proxy: el.create_proxy(), window: None, web: None, start: Instant::now() };
        el.run_app(&mut app).expect("the event loop");
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use gtk::prelude::*;
    use wry::{WebViewBuilder, WebViewBuilderExtUnix};

    use super::{PAGE, Step, deliver, host};

    pub fn run() {
        if std::env::args().nth(1).as_deref() == Some("--helper") {
            helper();
        } else {
            parent();
        }
    }

    /// The editor's side: no web engine here, only frames over a pipe.
    fn parent() {
        let start = Instant::now();
        let exe = std::env::current_exe().expect("this program");
        let mut child = Command::new(exe)
            .arg("--helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the helper");
        let mut to_helper = child.stdin.take().expect("stdin");
        let from_helper = BufReader::new(child.stdout.take().expect("stdout"));
        for line in from_helper.lines() {
            let line = line.expect("a frame");
            match host(&line) {
                Step::Answer(a) => writeln!(to_helper, "{a}").expect("write a frame"),
                Step::Done => {
                    println!("ROUND TRIP OK in {:.0} ms (WebKitGTK, helper process)", start.elapsed().as_secs_f64() * 1e3);
                    let _ = child.kill();
                    std::process::exit(0);
                }
                Step::Fail(why) => {
                    eprintln!("ci-smoke: {why}");
                    let _ = child.kill();
                    std::process::exit(1);
                }
            }
        }
        eprintln!("ci-smoke: the helper ended early");
        std::process::exit(1);
    }

    /// The helper: GTK and WebKitGTK, never in the editor's process.
    fn helper() {
        gtk::init().expect("gtk");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_default_size(400, 300);
        let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
        window.add(&vbox);
        let web = WebViewBuilder::new()
            .with_html(PAGE)
            .with_ipc_handler(|req| {
                println!("{}", req.body());
                let _ = std::io::stdout().flush();
            })
            .build_gtk(&vbox)
            .expect("a WebKitGTK view");
        window.show_all();
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
            std::process::exit(0);
        });
        gtk::glib::timeout_add_local(Duration::from_millis(10), move || {
            while let Ok(answer) = rx.try_recv() {
                web.evaluate_script(&deliver(&answer)).expect("evaluate");
            }
            gtk::glib::ControlFlow::Continue
        });
        gtk::main();
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    pub fn run() {
        eprintln!("ci-smoke: Windows and Linux only (macOS has the full spike in ../panel)");
        std::process::exit(2);
    }
}
