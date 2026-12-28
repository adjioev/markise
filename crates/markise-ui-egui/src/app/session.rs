//! Session restore (issue #290): at quit the folder and the document shown are recorded with
//! their caret, scroll position and view mode ([`markise_engine::last_session`]); the next
//! start reopens them, unless the setting `files.restoreSession` is off or files were given
//! to open. The file is read by the recovery worker (no I/O on the UI thread) and written at
//! quit. Only files on disk are recorded: an unsaved or recovered draft is never reopened from
//! here (crash recovery offers those).
use super::*;
use markise_engine::last_session::{self, LastSession, ScrollPos, SessionDoc, SessionView};

/// What the session restore is doing.
#[derive(Default)]
pub(super) struct SessionRestore {
    /// [`AppOptions::session`]: the last session is recorded at quit and offered at start.
    pub(super) enabled: bool,
    /// The start may restore and the last session has not been read yet (nothing was given
    /// to open, nothing was opened yet).
    pub(super) allowed: bool,
    /// The last session as read (its paths not checked yet), waiting for the settings.
    waiting: Option<LastSession>,
    /// Its paths being checked on a thread of their own (issue #299).
    checking: Option<SessionCheck>,
    /// The document being reopened: its place is applied once it is installed whole.
    doc: Option<SessionDoc>,
    /// The reopened document's revision, caret and top block when its first part was shown
    /// (progressive open): if the reader changes them before the rest arrives, the recorded
    /// place is not forced on them.
    seen: Option<(u64, markise_doc::Selection, usize)>,
}

impl SessionRestore {
    pub(super) fn new(enabled: bool, nothing_to_open: bool) -> Self {
        SessionRestore {
            enabled,
            allowed: enabled && nothing_to_open,
            waiting: None,
            checking: None,
            doc: None,
            seen: None,
        }
    }
}

/// How long resolving the last session's paths may take before the restore is given up (an
/// unavailable network mount can block a path lookup for much longer).
const SESSION_CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// The last session's paths being resolved off the UI thread and the recovery worker.
pub(super) struct SessionCheck {
    rx: std::sync::mpsc::Receiver<(LastSession, Vec<PathBuf>)>,
    deadline: Instant,
}

impl SessionCheck {
    /// Starts resolving `s` against the state folder `state_dir` ([`LastSession::checked`]);
    /// `wake` is called when the answer is there.
    fn start(s: LastSession, state_dir: PathBuf, wake: Wake) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("markise-session-check".into())
            .spawn(move || {
                let _ = tx.send(s.checked(&state_dir));
                wake();
            });
        spawned.ok().map(|_| SessionCheck {
            rx,
            deadline: Instant::now() + SESSION_CHECK_TIMEOUT,
        })
    }
}

fn view_of(m: ViewMode) -> SessionView {
    match m {
        ViewMode::Rendered => SessionView::Rendered,
        ViewMode::Source => SessionView::Source,
        ViewMode::SideBySide => SessionView::SideBySide,
    }
}

fn mode_of(v: SessionView) -> ViewMode {
    match v {
        SessionView::Rendered => ViewMode::Rendered,
        SessionView::Source => ViewMode::Source,
        SessionView::SideBySide => ViewMode::SideBySide,
    }
}

/// Input of the reader in this frame (typing, clicking, scrolling): it takes over from a
/// position still to be restored.
fn reader_input(ctx: &Context) -> bool {
    use egui::Event as E;
    ctx.input(|i| {
        i.events.iter().any(|e| match e {
            E::Key { pressed, .. } | E::PointerButton { pressed, .. } => *pressed,
            E::Text(_) | E::Paste(_) | E::Cut | E::Ime(_) | E::MouseWheel { .. } => true,
            _ => false,
        })
    })
}

/// "a.md", "b.md and c.md", "a.md and 2 more" for the missing-files notice.
fn names(paths: &[PathBuf]) -> String {
    let name = |p: &PathBuf| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string())
    };
    match paths {
        [one] => name(one),
        [a, b] => format!("{} and {}", name(a), name(b)),
        [a, rest @ ..] => format!("{} and {} more", name(a), rest.len()),
        [] => String::new(),
    }
}

impl MarkiseApp {
    /// The app's state folder (crash drafts, recent paths, the last session).
    pub(super) fn state_dir(&self) -> Option<PathBuf> {
        let settings = self.themes.settings_file()?;
        Some(settings.parent()?.join("recovery"))
    }

    fn session_file(&self) -> Option<PathBuf> {
        Some(last_session::session_path(&self.state_dir()?))
    }

    /// The recovery worker read the last session.
    pub(super) fn session_read(&mut self, s: Option<LastSession>) {
        if std::mem::take(&mut self.session.allowed) {
            self.session.waiting = s;
        }
    }

    /// Something was opened before the session came back: it is not restored.
    pub(super) fn session_cancel(&mut self) {
        self.session.allowed = false;
        self.session.waiting = None;
        self.session.checking = None;
        self.session.doc = None;
    }

    /// The last session is not read or not started yet (the first-launch tutorial waits).
    pub(super) fn session_deciding(&self) -> bool {
        self.session.allowed || self.session.waiting.is_some() || self.session.checking.is_some()
    }

    /// Nothing of the restore is outstanding (tests: background settled).
    pub(super) fn session_settled(&self) -> bool {
        let s = &self.session;
        !s.allowed && s.waiting.is_none() && s.checking.is_none() && s.doc.is_none()
    }

    /// The document being reopened, if any (tests).
    pub fn session_restoring(&self) -> bool {
        !self.session_settled()
    }

    /// Per frame: starts the restore once the settings are read, applies the document's place
    /// once it is installed whole.
    pub(super) fn session_poll(&mut self) {
        // no state folder, or its worker did not start: there is no last session to read
        if self.session.allowed && self.workflow.started && self.workflow.worker.is_none() {
            self.session.allowed = false;
        }
        if self.session.waiting.is_some() && self.themes.settings_loaded() {
            let waiting = self.session.waiting.take();
            if let Some(s) = waiting
                && self.session_may_start()
            {
                self.session_check_start(s);
            }
        }
        self.session_check_poll();
        self.session_follow_doc();
    }

    /// Restoring is on and nothing was opened meanwhile.
    fn session_may_start(&self) -> bool {
        self.themes.file_settings().restore_session && self.doc.is_none() && !self.is_loading()
    }

    /// Resolves the last session's paths on a thread of its own: only now that it is restored,
    /// never on the recovery worker (issue #299).
    fn session_check_start(&mut self, s: LastSession) {
        let Some(state) = self.state_dir() else { return };
        self.session.checking = SessionCheck::start(s, state, self.wake_handle());
    }

    /// The paths are resolved: the restore starts; they did not answer in time: it is given up.
    fn session_check_poll(&mut self) {
        let Some(c) = self.session.checking.as_ref() else {
            return;
        };
        match c.rx.try_recv() {
            Ok((s, missing)) => {
                self.session.checking = None;
                if self.session_may_start() {
                    self.session_start(s, &missing);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) if Instant::now() < c.deadline => {
                let left = c.deadline.saturating_duration_since(Instant::now());
                if let Some(ctx) = &self.ctx {
                    ctx.request_repaint_after(left);
                }
            }
            Err(_) => {
                self.session.checking = None;
                self.banner = Some(Banner::Info(
                    "The last session was not reopened: its files did not answer in time.".into(),
                ));
            }
        }
    }

    fn session_start(&mut self, s: LastSession, missing: &[PathBuf]) {
        if let Some(folder) = s.folder.clone() {
            self.mount_folder(folder);
        }
        if let Some(d) = s.active_document().cloned() {
            self.open_now(d.path.clone(), LoadReason::Open);
            self.session.doc = Some(d);
        }
        if !missing.is_empty() {
            let what = names(missing);
            self.banner = Some(Banner::Info(format!(
                "Not reopened from the last session: {what} (moved or deleted)."
            )));
        }
    }

    /// The reopened document arrived whole: its caret, scroll position and view mode come
    /// back. A load that failed or was replaced drops the restore.
    fn session_follow_doc(&mut self) {
        let Some(want) = self.session.doc.as_ref() else { return };
        let here = self.document_path() == Some(want.path.as_path());
        if here && self.reader_took_over() {
            self.session.doc = None;
            self.session.seen = None;
        } else if here && !self.is_loading() && !self.is_partial() {
            let d = self.session.doc.take().expect("checked");
            self.session.seen = None;
            self.session_apply(d);
        } else if !here && !self.is_loading() && self.pending_open.is_empty() {
            self.session.doc = None;
        }
    }

    /// While the reopened document is shown before it is whole (progressive open): the reader
    /// typed, clicked, scrolled or moved the caret.
    fn reader_took_over(&mut self) -> bool {
        if self.ctx.as_ref().is_some_and(reader_input) {
            return true;
        }
        let Some(d) = self.doc.as_ref() else { return false };
        let now = (
            d.viewer.ed.session.revision().counter,
            d.viewer.ed.session.selection().clone(),
            d.viewer.ed.view.source_anchor().0,
        );
        if !self.is_partial() {
            // (the whole document replaced the part in place: its state is not compared)
            return false;
        }
        match &self.session.seen {
            Some(seen) => *seen != now,
            None => {
                self.session.seen = Some(now);
                false
            }
        }
    }

    fn session_apply(&mut self, s: SessionDoc) {
        // the folds first: what they hide has no height, the scroll position counts on it
        self.restore_session_folds(&s);
        let Some(d) = self.doc.as_mut() else { return };
        let text = d.viewer.ed.session.text();
        let caret = text.floor_char_boundary(s.caret);
        let top = text.floor_char_boundary(s.scroll.offset);
        d.viewer.ed.view.scroll_to_source(top, s.scroll.nth, s.scroll.dy);
        d.viewer
            .ed
            .edit(|e| e.set_selection(markise_doc::Selection::caret(caret)));
        if s.view != SessionView::Rendered {
            self.set_view_mode(mode_of(s.view));
        }
        if s.view == SessionView::Source {
            self.session_scroll_source(top);
        }
    }

    /// Full Source mode: the source line holding `offset` at the top, placed when the pane is
    /// laid out at its real width (its y depends on how the lines above it wrap).
    fn session_scroll_source(&mut self, offset: usize) {
        let Some(d) = self.doc.as_mut() else { return };
        let Some(p) = d.viewer.ed.source.as_ref() else { return };
        let line = p.view.line_of(d.viewer.ed.session.text(), offset);
        d.source_ui.top_line(line);
    }

    /// What is open now, as the session to restore.
    pub fn current_session(&self) -> LastSession {
        LastSession {
            folder: self.tree.as_ref().map(|t| t.root.clone()),
            documents: self.session_doc().into_iter().collect(),
            active: 0,
        }
    }

    fn session_doc(&self) -> Option<SessionDoc> {
        let d = self.doc.as_ref()?;
        let path = d.file()?.to_path_buf();
        let view = view_of(self.view_mode());
        Some(SessionDoc {
            path,
            caret: d.viewer.ed.session.selection().primary().focus.offset,
            scroll: self.session_scroll(view)?,
            view,
            folds: d.viewer.ed.view.fold_state(),
        })
    }

    /// The position at the top of the view shown: the source editor's top line in Source mode,
    /// the rendered view's otherwise.
    fn session_scroll(&self, view: SessionView) -> Option<ScrollPos> {
        let d = self.doc.as_ref()?;
        if view == SessionView::Source
            && let Some(p) = d.viewer.ed.source.as_ref()
        {
            let text = d.viewer.ed.session.text();
            let line = p.view.line_at_y(p.view.scroll_y()).floor().max(0.0) as usize;
            return Some(ScrollPos {
                offset: p.view.line_start(text, line),
                nth: 0,
                dy: 0.0,
            });
        }
        let (offset, nth, dy) = d.viewer.ed.view.source_anchor();
        Some(ScrollPos { offset, nth, dy })
    }

    /// The setting as the settings file holds it now: another instance may have turned it off
    /// since this one read it (the record is shared). Read at quit only.
    fn restore_session_saved(&self) -> bool {
        match self.themes.settings_file() {
            Some(f) if f.is_file() => markise_engine::settings::Settings::load(&f).files.restore_session,
            _ => self.themes.file_settings().restore_session,
        }
    }

    /// Turns session restore on or off (Preferences → General; tests).
    pub fn set_restore_session(&mut self, on: bool) {
        let files = markise_engine::settings::FileSettings {
            restore_session: on,
            ..self.themes.file_settings()
        };
        self.themes.set_file_settings(files);
    }

    /// At quit: records the session, or removes the record when restoring is off.
    pub(super) fn session_write(&mut self) {
        if !self.session.enabled {
            return;
        }
        let Some(file) = self.session_file() else { return };
        let result = if self.restore_session_saved() {
            last_session::save(&file, &self.current_session())
        } else {
            last_session::forget(&file)
        };
        if let Err(e) = result {
            eprintln!("markise: could not record the session in {}: {e}", file.display());
        }
    }
}
