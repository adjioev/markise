//! A headless editing surface over either text shaper (ADR 0005 T7): the same editing and IME
//! scenarios run on the epaint path and on the parley path (both over egui's bundled fonts).
#![allow(dead_code)]

use std::sync::Arc;

use epaint::text::Fonts;
use markise_doc::{DocPos, DocumentFormat, Params, Selection};
use markise_engine::editor::{EditorSession, EditorView, HistoryLimits, ManualClock};
use markise_layout::block::NoImages;
use markise_layout::{DocModel, Paging, ParleyShaper, TextShaper, View, testing};
use markise_md::MarkdownFormat;
use markise_theme::Theme;

/// Which text backend lays the document out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Epaint,
    Parley,
}

pub const BOTH: [Backend; 2] = [Backend::Epaint, Backend::Parley];

enum Shaper {
    Epaint(Box<Fonts>),
    Parley(Box<ParleyShaper>),
}

pub struct E {
    pub ed: EditorView,
    shaper: Shaper,
    pub backend: Backend,
}

impl E {
    /// `src` with `‸` at the caret, or `⟦…⟧` around a selection.
    pub fn at(backend: Backend, src: &str) -> E {
        let (text, sel) = parse_marks(src);
        let mut e = E::new(backend, &text);
        e.ed.set_selection(sel);
        e.frame();
        e
    }

    pub fn new(backend: Backend, text: &str) -> E {
        let format: Arc<dyn DocumentFormat> = Arc::new(MarkdownFormat::default());
        let clock = Box::new(ManualClock::default());
        let session = EditorSession::with(format, text, HistoryLimits::default(), clock);
        let model = Arc::new(DocModel::build_with(session.doc(), None, Paging::Full));
        let view = View::new(session.doc_arc().clone(), model, Theme::light(), 600.0, 1.0);
        let shaper = match backend {
            Backend::Epaint => Shaper::Epaint(Box::new(testing::fonts())),
            Backend::Parley => Shaper::Parley(Box::new(testing::parley())),
        };
        let mut e = E {
            ed: EditorView::new(session, view, None),
            shaper,
            backend,
        };
        e.frame();
        e
    }

    /// Runs `f` with the shaper and the editing surface.
    pub fn with<R>(&mut self, f: impl FnOnce(&mut EditorView, &mut dyn TextShaper) -> R) -> R {
        match &mut self.shaper {
            Shaper::Epaint(fonts) => {
                let mut v = fonts.with_pixels_per_point(1.0);
                f(&mut self.ed, &mut v)
            }
            Shaper::Parley(p) => f(&mut self.ed, &mut **p),
        }
    }

    /// One frame: focus, composition and layout of the viewport.
    pub fn frame(&mut self) {
        self.with(|ed, sh| {
            ed.refresh_focus();
            ed.view.frame(800.0, 400.0, sh, &NoImages);
        });
    }

    pub fn run(&mut self, id: &str) {
        self.run_p(id, Params::new());
    }

    pub fn run_p(&mut self, id: &str, p: Params) {
        let r = self.with(|ed, sh| ed.execute(id, &p, sh, &NoImages, 400.0));
        if let Err(e) = r {
            assert!(
                matches!(e, markise_engine::editor::command::CommandError::Disabled(_)),
                "{id}: {e}"
            );
        }
        self.frame();
    }

    pub fn typ(&mut self, s: &str) {
        for c in s.chars() {
            self.run_p("edit.insertText", Params::text("text", c.to_string()));
        }
    }

    /// An IME commit as the document view handles it: the composition ends with its target
    /// selected, then the text is typed as one undo step.
    pub fn commit(&mut self, text: &str) {
        self.ed.session.ime_commit();
        self.ed.session.close_typing();
        self.run_p("edit.insertText", Params::text("text", text));
        self.ed.session.close_typing();
    }

    pub fn preedit(&mut self, text: &str) {
        self.ed.session.ime_preedit(text, None);
        self.frame();
    }

    /// The end of a UI frame (`saw_ime`: it delivered IME events).
    pub fn end_frame(&mut self, saw_ime: bool) {
        self.ed.session.ime_end_frame(saw_ime);
        self.frame();
    }

    pub fn text(&self) -> &str {
        self.ed.session.text()
    }

    pub fn caret(&self) -> DocPos {
        self.ed.session.selection().primary().focus
    }

    pub fn set(&mut self, off: usize) {
        self.ed.set_caret(DocPos::new(off), false);
        self.frame();
    }

    /// Text with `‸` at the caret (or `⟦…⟧` around the selection).
    pub fn shown(&self) -> String {
        let r = self.ed.session.selection().primary();
        let (a, f) = (r.anchor.offset, r.focus.offset);
        let mut s = self.text().to_string();
        if a == f {
            s.insert(a, '‸');
        } else {
            s.insert(a.max(f), '⟧');
            s.insert(a.min(f), '⟦');
        }
        s
    }

    /// The rendered text of every text fragment of the item holding `offset`.
    pub fn fragments_at(&mut self, offset: usize) -> Vec<String> {
        self.with(|ed, sh| {
            let i = ed.view.model().item_at_offset(offset);
            let l = ed.view.layout(i, sh, &NoImages);
            l.prims
                .iter()
                .filter_map(|p| match p {
                    markise_layout::Prim::Text { text, .. } if text.source_map().is_some() => {
                        Some(text.text().to_string())
                    }
                    _ => None,
                })
                .collect()
        })
    }

    /// All rendered text of the item holding `offset`, fragments joined with `|`.
    pub fn rendered_at(&mut self, offset: usize) -> String {
        self.fragments_at(offset).join("|")
    }

    /// The caret rectangle (document coordinates).
    pub fn caret_rect(&mut self) -> Option<epaint::Rect> {
        self.with(|ed, sh| ed.caret_rect(sh, &NoImages))
    }

    /// The caret inside the shown preedit (document coordinates).
    pub fn preedit_caret(&mut self) -> Option<epaint::Rect> {
        self.with(|ed, sh| ed.preedit_caret_rect(sh, &NoImages))
    }

    /// Rendered text and positions stay consistent with a full model rebuild.
    pub fn check_model(&self) {
        let doc = self.ed.session.doc();
        self.ed
            .view
            .model()
            .diff(&DocModel::build_with(doc, None, Paging::Full))
            .expect("incremental model == full build");
    }
}

/// `src` without its `‸` / `⟦` `⟧` marks, and the selection they mark.
fn parse_marks(src: &str) -> (String, Selection) {
    if let Some(at) = src.find('‸') {
        return (src.replace('‸', ""), Selection::caret(at));
    }
    let a = src.find('⟦').expect("a caret or a selection mark");
    let text = src.replace('⟦', "");
    let b = text.find('⟧').expect("selection end");
    (text.replace('⟧', ""), Selection::range(a, b))
}
