//! File → Export submenu and the export job status (spec 04 §8): the menu picks a format, a
//! save dialog picks the file, the export runs on a worker ([`markise_engine::export`]) and the
//! status bar shows progress with Cancel, then the result or the error.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use markise_engine::export::{ExportDone, ExportJob, ExportKind, ExportRequest, HtmlSize, spawn_export};

use crate::app::MarkiseApp;

/// What the Export menu asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportAction {
    /// Ask for a file, then export.
    Export(ExportKind),
    /// The previous export again, asking for the file (pre-filled).
    Previous,
    /// The previous export again to the same file, without asking.
    OverwritePrevious,
}

/// Outcome shown in the status bar.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportMessage {
    Done { text: String, at: Instant },
    Failed(String),
}

/// Export state of the window.
#[derive(Default)]
pub struct ExportUi {
    job: Option<ExportJob>,
    last: Option<ExportRequest>,
    message: Option<ExportMessage>,
    /// "Export and Overwrite with Previous" waiting for its one-time confirmation.
    pending_overwrite: Option<ExportRequest>,
    /// The (document, destination) pair for which overwriting without the dialog was
    /// confirmed; any other document or destination asks again (spec 04: warns once).
    overwrite_ok_for: Option<(Option<PathBuf>, PathBuf)>,
    /// An HTML export that stopped before writing because it would be very large (issue
    /// #29), waiting for "Export Anyway" / Cancel.
    pending_large: Option<(ExportRequest, HtmlSize)>,
}

impl ExportUi {
    pub fn is_running(&self) -> bool {
        self.job.is_some()
    }

    pub fn message(&self) -> Option<&ExportMessage> {
        self.message.as_ref()
    }

    /// An overwrite confirmation is waiting.
    pub fn is_asking_overwrite(&self) -> bool {
        self.pending_overwrite.is_some()
    }

    /// The export waiting for its overwrite confirmation.
    pub(crate) fn pending_overwrite(&self) -> Option<&ExportRequest> {
        self.pending_overwrite.as_ref()
    }

    pub(crate) fn answer_overwrite(&mut self, overwrite: bool) -> Option<ExportRequest> {
        let req = self.pending_overwrite.take()?;
        if !overwrite {
            return None;
        }
        self.overwrite_ok_for = Some((req.doc_path.clone(), req.output.clone()));
        Some(req)
    }

    /// A size confirmation is waiting (issue #29).
    pub fn is_asking_large(&self) -> bool {
        self.pending_large.is_some()
    }

    /// The export waiting for its size confirmation, with its size.
    pub(crate) fn pending_large(&self) -> Option<&(ExportRequest, HtmlSize)> {
        self.pending_large.as_ref()
    }

    /// "Export Anyway" returns the request to run again without the size limit; Cancel
    /// drops it (nothing was written).
    pub(crate) fn answer_large(&mut self, export: bool) -> Option<ExportRequest> {
        let (mut req, _) = self.pending_large.take()?;
        if !export {
            return None;
        }
        req.confirm_html_above = None;
        Some(req)
    }

    /// Format label of the previous export, if any ("Export with Previous (PDF)").
    pub fn previous_label(&self) -> Option<String> {
        self.last.as_ref().map(|r| r.kind.label())
    }

    pub fn has_previous(&self) -> bool {
        self.last.is_some()
    }

    /// Polls the running job; returns true when it finished this frame.
    pub fn poll(&mut self) -> bool {
        let Some(job) = &self.job else { return false };
        let res = match job.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the export worker stopped unexpectedly".into()),
        };
        let label = job.label.clone();
        self.job = None;
        if let Ok(ExportDone {
            too_large: Some(est), ..
        }) = &res
        {
            // nothing written yet: ask (the app shows the question), then run it again
            if let Some(req) = self.last.clone() {
                self.pending_large = Some((req, *est));
            }
            self.message = None;
            return true;
        }
        self.message = Some(match res {
            Ok(done) => ExportMessage::Done {
                text: done_text(&label, &done),
                at: Instant::now(),
            },
            Err(e) => ExportMessage::Failed(format!("{label} export failed: {e}")),
        });
        true
    }

    /// Status bar part: progress + Cancel while running, else the last result.
    pub fn status(&mut self, ui: &mut egui::Ui) {
        if let Some(job) = &self.job {
            ui.spinner();
            let name = job.output.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
            ui.label(format!("Exporting {} ({:.0}%)", name, job.progress() * 100.0));
            if ui.small_button("Cancel").clicked() {
                job.cancel();
            }
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            return;
        }
        match &self.message {
            Some(ExportMessage::Done { text, at }) => {
                ui.weak(text);
                // the success note fades after a while
                let left = Duration::from_secs(8).saturating_sub(at.elapsed());
                if left.is_zero() {
                    self.message = None;
                } else {
                    ui.ctx().request_repaint_after(left);
                }
            }
            Some(ExportMessage::Failed(e)) => {
                ui.colored_label(ui.visuals().error_fg_color, e)
                    .on_hover_text(e.clone());
                if ui.small_button("✕").clicked() {
                    self.message = None;
                }
            }
            None => {}
        }
    }
}

fn done_text(label: &str, d: &ExportDone) -> String {
    let name = |p: &PathBuf| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let files = d.outputs.iter().map(name).collect::<Vec<_>>().join(", ");
    let mut s = format!("Exported {label}: {files} ({:.1} s)", d.elapsed.as_secs_f32());
    for w in &d.warnings {
        s.push_str(" · ");
        s.push_str(w);
    }
    s
}

fn default_output(doc: Option<&Path>, ext: &str) -> PathBuf {
    match doc {
        Some(p) => p.with_extension(ext),
        None => PathBuf::from(format!("Untitled.{ext}")),
    }
}

impl MarkiseApp {
    /// Runs a menu action (save dialog on the UI thread, export on a worker).
    pub(crate) fn export_action(&mut self, a: ExportAction) {
        if self.is_partial() {
            return; // only the first part of the file is loaded (issue #126; the menu is disabled)
        }
        let Some(text) = self.document_text() else { return };
        let doc_path = self.document_path().map(Path::to_path_buf);
        let theme = self.theme().clone();
        let sections = self.viewer().is_some_and(|v| v.ed.view.sections_on());
        let req = match a {
            ExportAction::Export(kind) => {
                let ext = kind.extension();
                let proposal = default_output(doc_path.as_deref(), &ext);
                let Some(output) = save_dialog(&proposal, &kind.label(), &ext) else {
                    return;
                };
                let mut req = ExportRequest::new(kind, text, doc_path, output, theme);
                req.sections = sections;
                req
            }
            ExportAction::Previous => {
                let Some(prev) = self.export.last.clone() else { return };
                let ext = prev.kind.extension();
                let proposal = match &prev.output.parent() {
                    Some(dir) => dir.join(
                        default_output(doc_path.as_deref(), &ext)
                            .file_name()
                            .unwrap_or_default(),
                    ),
                    None => default_output(doc_path.as_deref(), &ext),
                };
                let Some(output) = save_dialog(&proposal, &prev.kind.label(), &ext) else {
                    return;
                };
                let mut r = prev.again(text, doc_path, theme);
                r.output = output;
                r
            }
            ExportAction::OverwritePrevious => {
                let Some(prev) = self.export.last.clone() else { return };
                let req = prev.again(text, doc_path, theme);
                let confirmed =
                    self.export.overwrite_ok_for.as_ref() == Some(&(req.doc_path.clone(), req.output.clone()));
                if !confirmed {
                    self.export.pending_overwrite = Some(req);
                    self.opened_export_question();
                    return;
                }
                req
            }
        };
        self.start_export(req);
    }

    /// Starts an export without a dialog (menu, tests).
    /// Every export — new, repeated, or confirmed later — parses with the current wikilinks
    /// setting and resolves wikilinks against the current vault (spec 06 Q-V11).
    pub fn start_export(&mut self, mut req: ExportRequest) {
        if self.export.job.is_some() {
            return;
        }
        if self.is_partial() {
            // a request (or an answered overwrite question) arriving while the first part of a
            // file is shown is not run (issue #126 review: every write boundary checks)
            self.export.message = Some(ExportMessage::Failed(
                "Export is available once the whole file has loaded.".into(),
            ));
            return;
        }
        req.wikilinks = self.wikilinks();
        req.vault = self.vault_index().cloned();
        // comments and suggestions (ADR 0012): parsed as in the editor, comments kept or
        // stripped by File → Export → Include Comments
        req.critic_markup = self.critic_markup();
        req.highlight = self.highlight();
        req.tags = self.tags();
        req.subscript = self.subscript();
        req.superscript = self.superscript();
        req.comments = if self.export_comments() {
            markise_engine::export::CommentExport::Keep
        } else {
            markise_engine::export::CommentExport::Strip
        };
        let wake = self.wake_handle();
        self.export.message = None;
        self.export.last = Some(req.clone());
        self.export.job = Some(spawn_export(req, wake));
    }

    /// Runs an action that needs no dialog ("Export and Overwrite with Previous"; tests).
    pub fn export_action_for_test(&mut self, a: ExportAction) {
        if a == ExportAction::OverwritePrevious {
            self.export_action(a);
        }
    }

    /// Answers the overwrite confirmation directly (tests; the app asks through
    /// [`crate::confirm`]).
    pub fn answer_overwrite_for_test(&mut self, overwrite: bool) {
        if let Some(r) = self.export.answer_overwrite(overwrite) {
            self.start_export(r);
        }
    }

    /// Export state (tests).
    pub fn export_state(&self) -> &ExportUi {
        &self.export
    }
}

fn save_dialog(proposal: &Path, label: &str, ext: &str) -> Option<PathBuf> {
    let mut d = rfd::FileDialog::new().add_filter(label, &[ext]);
    if let Some(dir) = proposal.parent().filter(|d| !d.as_os_str().is_empty()) {
        d = d.set_directory(dir);
    }
    if let Some(name) = proposal.file_name() {
        d = d.set_file_name(name.to_string_lossy());
    }
    d.save_file()
}
