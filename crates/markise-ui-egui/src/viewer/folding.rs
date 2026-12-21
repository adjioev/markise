//! Fold toggles in the rendered view (issue #291): a chevron in the margin beside a heading of the
//! document's own and beside a code block's first line. It shows while the pointer is on that
//! row, and always while folded, pointing right; a click folds or unfolds.

use egui::accesskit::Role;
use egui::{CursorIcon, Pos2, Rect, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2};
use markise_layout::block::Prim;
use markise_layout::{BlockLayout, FoldKind, Visible};
use markise_theme::Theme;

use super::{DocViewer, ViewerOutput};

/// A fold toggle drawn this frame (tests: where to click).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FoldToggle {
    /// The item it folds.
    pub item: usize,
    pub kind: FoldKind,
    pub folded: bool,
    pub rect: Rect,
}

impl DocViewer {
    /// The fold toggles drawn in the last frame.
    pub fn fold_toggles(&self) -> &[FoldToggle] {
        &self.fold_toggles
    }

    pub(super) fn fold_toggles_ui(
        &mut self,
        ui: &mut Ui,
        visible: &[Visible],
        surface: Rect,
        left: f32,
        theme: &Theme,
        out: &mut ViewerOutput,
    ) {
        self.fold_toggles.clear();
        let side = theme.line_px().clamp(14.0, 20.0);
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| surface.contains(*p));
        for v in visible {
            let Some(kind) = self.ed.view.foldable(v.idx) else {
                continue;
            };
            let folded = self.ed.view.folded(v.idx).is_some();
            let top = surface.top() + v.y;
            let row_hovered = pointer.is_some_and(|p| p.y >= top && p.y < top + v.layout.height);
            if !folded && !row_hovered {
                continue;
            }
            let Some(row) = first_row(&v.layout, pos2(left, top)) else {
                continue;
            };
            let x = (left - side - 6.0).max(surface.left() + 1.0);
            let r = Rect::from_center_size(pos2(x + side * 0.5, row.center().y), vec2(side, side));
            if !surface.contains_rect(r) {
                continue;
            }
            self.fold_toggles.push(FoldToggle {
                item: v.idx,
                kind,
                folded,
                rect: r,
            });
            if self.fold_toggle(ui, r, v.idx, kind, folded) {
                out.fold_toggled = true;
                ui.ctx().request_repaint();
            }
        }
    }

    /// One toggle: its button and its chevron. `true` when it was clicked (and toggled).
    fn fold_toggle(&mut self, ui: &mut Ui, r: Rect, item: usize, kind: FoldKind, folded: bool) -> bool {
        let start = self.ed.view.model().item_start(item);
        let id = ui.scope_id().with(("markise-fold-toggle", start));
        let label = toggle_label(kind, folded);
        let resp = ui
            .interact(r.expand(3.0), id, Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(label);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        if resp.hovered() {
            self.pointer_on_block_control = true;
        }
        let tone = if resp.hovered() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        ui.painter().add(chevron(r, folded, tone));
        if resp.clicked() {
            self.ed.toggle_fold(item);
            return true;
        }
        false
    }
}

/// What a toggle says, for the pointer and for accessibility.
fn toggle_label(kind: FoldKind, folded: bool) -> &'static str {
    match (kind, folded) {
        (FoldKind::Section, false) => "Fold Section",
        (FoldKind::Section, true) => "Unfold Section",
        (FoldKind::Code, false) => "Fold Code Block",
        (FoldKind::Code, true) => "Unfold Code Block",
    }
}

/// The screen rectangle of an item's first row of text (`origin`: the item's top left).
fn first_row(layout: &BlockLayout, origin: Pos2) -> Option<Rect> {
    layout.prims.iter().find_map(|p| match p {
        Prim::Text { pos, text, .. } => {
            let h = text.first_line_height().unwrap_or(text.size().y);
            Some(Rect::from_min_size(origin + pos.to_vec2(), vec2(text.size().x, h)))
        }
        _ => None,
    })
}

/// A chevron in `r`: pointing right when folded, down when open.
fn chevron(r: Rect, folded: bool, tone: egui::Color32) -> Shape {
    let c = r.center();
    let s = r.width() * 0.2;
    let points = if folded {
        vec![c + vec2(-s * 0.6, -s), c + vec2(s * 0.6, 0.0), c + vec2(-s * 0.6, s)]
    } else {
        vec![c + vec2(-s, -s * 0.6), c + vec2(0.0, s * 0.6), c + vec2(s, -s * 0.6)]
    };
    Shape::line(points, Stroke::new(1.5, tone))
}
