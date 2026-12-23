//! The document as accessible text (ADR 0005 §4.5, milestone T8).
//!
//! When an accessibility client is active (egui builds AccessKit nodes only then), the surface
//! publishes the items laid out this frame — the visible ones and half a screen around them —
//! plus the items holding the selection ends: one node per item (paragraph, heading with its
//! level, list item, quote, code, table with rows and cells), link nodes inside them, and one
//! text run per visual line from [`ItemAccess`] (character lengths, positions, widths, word
//! starts and bounds from the `TextBlock` geometry), and one checkbox node per task box drawn
//! on an item (its checked state; `Click` toggles it as the pointer does). The surface node
//! carries the caret and selection as its text selection, is a multi-line text input when the
//! document is editable (a document otherwise) and takes `SetTextSelection`, `ScrollUp` and
//! `ScrollDown`; text nodes take `ScrollIntoView`. Node ids derive from the item's source
//! position and the run's fragment, line and part, so they stay stable across frames while the
//! text above is unchanged.

use std::sync::Arc;

use egui::accesskit::{
    self, Action, ActionData, ActionRequest, Role, TextDirection, TextPosition, TextSelection, Toggled,
};
use egui::{Event, Id, Pos2, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use markise_doc::{DocPos, Selection};
use markise_layout::access::{AccessRun, ItemAccess, Preedit};
use markise_layout::block::BlockLayout;
use markise_layout::model::{Container, ItemKind, Marker};
use markise_layout::text::FragmentKind;
use markise_layout::view::Visible;
use markise_layout::{Images, TextShaper};

use super::{DocViewer, with_shaper};
use crate::text_paint::ParleyText;

/// One item exposed in a frame.
pub(super) struct Exposed {
    idx: usize,
    /// Top relative to the surface (points).
    y: f32,
    layout: Arc<BlockLayout>,
    /// The layout's description (reused while the layout is unchanged) and what is exposed:
    /// the same, or with the preedit overlay drawn this frame.
    base: Arc<ItemAccess>,
    access: Arc<ItemAccess>,
    node: Id,
    runs: Vec<Id>,
    /// The task boxes drawn on the item: node and list item ordinal ([`BlockLayout::tasks`]).
    tasks: Vec<(Id, u16)>,
    /// The item by source position ([`DocViewer::item_key`]): an assistive technology's click
    /// names the item it saw, whatever the item's index is by the time it arrives.
    key: (usize, usize),
}

/// What the surface exposed in its last frame.
#[derive(Default)]
pub(super) struct AccessState {
    exposed: Vec<Exposed>,
    /// The document's change count when the tree was published: a task box click names the
    /// text of that moment (as a pointer press held across an edit, it does nothing after one).
    changes: u64,
    /// The preedit drawn as an overlay this frame (an empty paragraph or cell, the virtual
    /// paragraph) and its top-left on screen.
    pub(super) overlay: Option<(Arc<dyn markise_layout::TextBlock>, Pos2)>,
}

/// The IME composition shown this frame (ADR 0005 §4.4), located.
struct Shown {
    idx: usize,
    /// Item-relative anchor.
    anchor: u32,
    virt: bool,
    preedit: String,
    /// The IME caret's byte in the preedit.
    cursor: usize,
}

impl Shown {
    fn preedit(&self) -> Preedit<'_> {
        Preedit {
            anchor: self.anchor,
            text: &self.preedit,
        }
    }
}

/// The frame facts the tree is built from.
pub(super) struct AccessFrame<'a> {
    pub id: Id,
    pub rect: Rect,
    pub left: f32,
    pub col_w: f32,
    pub visible: &'a [Visible],
    pub editable: bool,
}

impl DocViewer {
    /// Takes this frame's accessibility requests for the surface and the nodes it exposed out of
    /// the input, before the surface widget is created: egui would otherwise apply the surface's
    /// scroll requests to its own scroll areas, and a run's `ScrollIntoView` to its placeholder
    /// rectangle.
    pub(super) fn take_access_requests(&self, ui: &Ui, id: Id) -> Vec<ActionRequest> {
        let doc = id.accesskit_id();
        let ours = |r: &ActionRequest| match r.action {
            Action::SetTextSelection | Action::ScrollDown | Action::ScrollUp => r.target_node == doc,
            Action::ScrollIntoView => self.access.owns(r.target_node),
            Action::Click => self.access.find_task(r.target_node).is_some(),
            _ => false,
        };
        let mut taken = Vec::new();
        ui.ctx().input_mut(|i| {
            i.events.retain(|e| match e {
                Event::AccessKitActionRequest(r) if ours(r) => {
                    taken.push(r.clone());
                    false
                }
                _ => true,
            })
        });
        taken
    }

    /// Handles the accessibility requests taken this frame (against the last frame's tree).
    /// Returns `true` when the selection or (`editable`: a task box clicked) the text changed.
    pub(super) fn access_actions(
        &mut self,
        requests: &[ActionRequest],
        vh: f32,
        editable: bool,
        parley: &mut ParleyText,
        images: &dyn Images,
    ) -> bool {
        if requests.is_empty() {
            return false;
        }
        let mut moved = false;
        with_shaper(parley, |sh| {
            for r in requests {
                match (r.action, &r.data) {
                    (Action::SetTextSelection, Some(ActionData::SetTextSelection(sel))) => {
                        moved |= self.select_from_access(sel, sh, images);
                    }
                    (Action::ScrollDown, _) => self.ed.view.scroll_by(vh * 0.9),
                    (Action::ScrollUp, _) => self.ed.view.scroll_by(-vh * 0.9),
                    (Action::ScrollIntoView, _) => self.scroll_node_into_view(r.target_node, vh),
                    (Action::Click, _) if editable => moved |= self.click_task_node(r.target_node),
                    _ => {}
                }
            }
        });
        moved
    }

    /// Toggles the task box of checkbox node `node`, as a click on the painted box does: only
    /// while the document is the one the tree was published for, on the item found again by its
    /// source position.
    fn click_task_node(&mut self, node: accesskit::NodeId) -> bool {
        let Some((exposed, li)) = self.access.find_task(node) else {
            return false;
        };
        if self.access.changes != self.ed.changes() {
            return false;
        }
        let Some(idx) = self.item_by_key(self.access.exposed[exposed].key) else {
            return false;
        };
        self.toggle_task(idx, li)
    }

    /// Sets the selection an assistive technology asked for, ending a composition first.
    fn select_from_access(&mut self, sel: &TextSelection, sh: &mut dyn TextShaper, images: &dyn Images) -> bool {
        let Some(focus) = self.doc_pos_of(sel.focus, sh, images) else {
            return false;
        };
        let anchor = self.doc_pos_of(sel.anchor, sh, images).unwrap_or(focus);
        // the caret moves away from a composition: it ends without its text (like a pointer
        // press, ADR 0005 §4.4), and the platform is asked to drop it, so a later commit goes
        // to the new place
        let cancelled = self.ed.session.ime_cancel();
        self.ime_interrupt |= cancelled;
        let before = self.ed.session.selection().clone();
        self.ed.set_selection(Selection::single(anchor, focus));
        cancelled || &before != self.ed.session.selection()
    }

    /// The document position of an exposed text position (normalised to a caret stop).
    fn doc_pos_of(&mut self, p: TextPosition, sh: &mut dyn TextShaper, images: &dyn Images) -> Option<DocPos> {
        let (slot, run) = self.access.find_run(p.node)?;
        let e = &self.access.exposed[slot];
        let ip = e.access.item_pos(&e.layout, run, p.character_index)?;
        let idx = e.idx;
        let mut g = self.ed.geometry(sh, images);
        let pos = g.doc_pos(idx, ip);
        Some(g.normalize(pos))
    }

    /// Scrolls an exposed item (or the item of an exposed run) into view when it is outside.
    fn scroll_node_into_view(&mut self, node: accesskit::NodeId, vh: f32) {
        let slot = self
            .access
            .find_run(node)
            .map(|(s, _)| s)
            .or_else(|| self.access.find_item(node));
        let Some(e) = slot.map(|s| &self.access.exposed[s]) else {
            return;
        };
        if e.y < 0.0 || e.y + e.layout.height > vh {
            self.ed.view.scroll_to_item(e.idx);
        }
    }

    /// Publishes the accessibility tree of the surface for this frame (nothing when no
    /// accessibility client is active).
    pub(super) fn publish_access(
        &mut self,
        ui: &mut Ui,
        f: &AccessFrame<'_>,
        parley: &mut ParleyText,
        images: &dyn Images,
    ) {
        let ctx = ui.ctx().clone();
        let on = ctx.accesskit_node_builder(f.id, |n| self.doc_node(n, f)).is_some();
        if !on {
            self.access.exposed.clear();
            return;
        }
        let items = with_shaper(parley, |sh| self.exposed_items(f, sh, images));
        self.access.exposed = self.describe(f, items);
        self.access.changes = self.ed.changes();
        if let Some(sel) = self.access_selection() {
            ctx.accesskit_node_builder(f.id, |n| n.set_text_selection(sel));
        }
        for e in &self.access.exposed {
            self.item_nodes(ui, f, e);
        }
    }

    /// The surface's own node: role, state, scroll position, actions.
    fn doc_node(&self, n: &mut accesskit::Node, f: &AccessFrame<'_>) {
        n.set_role(if f.editable {
            Role::MultilineTextInput
        } else {
            Role::Document
        });
        n.set_label("Document");
        if !f.editable {
            n.set_read_only();
        }
        let vh = f64::from(f.rect.height());
        n.set_scroll_y(self.ed.view.scroll_y());
        n.set_scroll_y_min(0.0);
        n.set_scroll_y_max((self.ed.view.total_height() - vh).max(0.0));
        for a in [Action::SetTextSelection, Action::ScrollDown, Action::ScrollUp] {
            n.add_action(a);
        }
    }

    /// The laid-out items to expose (index, top relative to the surface, layout): this frame's
    /// visible items and the items of the selection ends, in document order.
    fn exposed_items(
        &mut self,
        f: &AccessFrame<'_>,
        sh: &mut dyn TextShaper,
        images: &dyn Images,
    ) -> Vec<(usize, f32, Arc<BlockLayout>)> {
        let mut out: Vec<_> = f.visible.iter().map(|v| (v.idx, v.y, v.layout.clone())).collect();
        let sel = self.ed.session.selection().primary();
        for pos in [sel.anchor, sel.focus] {
            let Some((i, _)) = markise_layout::caret::item_pos(&self.ed.view, pos) else {
                continue;
            };
            if out.iter().any(|(j, ..)| *j == i) || self.ed.view.model().is_page(i) {
                continue;
            }
            let y = (self.ed.view.item_y(i) - self.ed.view.scroll_y()) as f32;
            out.push((i, y, self.ed.view.layout(i, sh, images)));
        }
        out.sort_by_key(|(i, ..)| *i);
        out
    }

    /// Accessible descriptions of `items`, reusing the last frame's for unchanged layouts.
    fn describe(&self, f: &AccessFrame<'_>, items: Vec<(usize, f32, Arc<BlockLayout>)>) -> Vec<Exposed> {
        let shown = self.shown_composition();
        let mut out = Vec::with_capacity(items.len());
        for (idx, y, layout) in items {
            let here = shown.as_ref().filter(|c| c.idx == idx);
            let base = self.base_access(idx, &layout, here);
            let origin = pos2(f.left, f.rect.top() + y);
            let access = match (&self.access.overlay, here) {
                (Some((block, at)), Some(c)) => {
                    let mut a = (*base).clone();
                    a.show_overlay(block.as_ref(), *at - origin.to_vec2(), c.virt);
                    Arc::new(a)
                }
                _ => base.clone(),
            };
            let node = f.id.with(("a11y-item", self.item_key(idx)));
            let runs = access.runs.iter().map(|r| run_id(node, r)).collect();
            let tasks = self.task_node_ids(idx, &layout, node);
            let key = self.item_key(idx);
            out.push(Exposed {
                idx,
                y,
                layout,
                base,
                access,
                node,
                runs,
                tasks,
                key,
            });
        }
        out
    }

    /// The checkbox node ids of the task boxes on item `idx`. None for a Practice answer: that
    /// one is a control of its own (`practice_tools`). The ids carry the document's change
    /// count: a click sent for a box of an older text names no box of the current one, even
    /// where an edit put another task at the same place.
    fn task_node_ids(&self, idx: usize, layout: &BlockLayout, node: Id) -> Vec<(Id, u16)> {
        if self.ed.view.native_item(idx).is_some() {
            return Vec::new();
        }
        let revision = self.ed.changes();
        let id = |li: u16| node.with(("a11y-task", li, revision));
        layout.tasks.iter().map(|&(_, li)| (id(li), li)).collect()
    }

    /// The description of `layout` (item `idx`): the last frame's when the layout is the same.
    fn base_access(&self, idx: usize, layout: &Arc<BlockLayout>, shown: Option<&Shown>) -> Arc<ItemAccess> {
        let reused = self.access.exposed.iter().find(|e| Arc::ptr_eq(&e.layout, layout));
        if let Some(e) = reused {
            return e.base.clone();
        }
        let preedit = shown.filter(|c| !c.virt).map(Shown::preedit);
        Arc::new(ItemAccess::describe(layout, self.ends_block(idx), preedit))
    }

    /// The composition shown this frame, if its preedit is not empty.
    fn shown_composition(&self) -> Option<Shown> {
        let c = self.ed.session.composition()?;
        if c.preedit.is_empty() {
            return None;
        }
        let (idx, ip) = markise_layout::caret::item_pos(&self.ed.view, c.anchor)?;
        Some(Shown {
            idx,
            anchor: ip.rel,
            virt: ip.virt,
            preedit: c.preedit.clone(),
            cursor: c.caret(),
        })
    }

    /// Item `idx` ends its paragraph: not a segment followed by more of the same paragraph.
    fn ends_block(&self, idx: usize) -> bool {
        let items = &self.ed.view.model().items;
        let more = |it: &markise_layout::model::Item| {
            it.kind == ItemKind::Paragraph && it.segment.as_ref().is_some_and(|s| !s.last())
        };
        items.get(idx).is_none_or(|it| !more(it))
    }

    /// The session's selection as exposed text positions (the focus alone when the anchor's
    /// item is not exposed).
    fn access_selection(&self) -> Option<TextSelection> {
        if let Some(caret) = self.shown_composition().and_then(|c| self.preedit_caret(&c)) {
            return Some(TextSelection {
                anchor: caret,
                focus: caret,
            });
        }
        let sel = self.ed.session.selection().primary();
        let focus = self.access_position(sel.focus)?;
        let anchor = self.access_position(sel.anchor).unwrap_or(focus);
        Some(TextSelection { anchor, focus })
    }

    /// The IME caret inside the shown preedit (in its fragment, or in the overlay).
    fn preedit_caret(&self, c: &Shown) -> Option<TextPosition> {
        let e = self.access.exposed.iter().find(|e| e.idx == c.idx)?;
        let (run, k) = e
            .access
            .preedit_position(&e.layout, c.preedit(), c.cursor)
            .or_else(|| e.access.overlay_position(c.virt, c.cursor))?;
        Some(TextPosition {
            node: e.runs[run].accesskit_id(),
            character_index: k,
        })
    }

    fn access_position(&self, pos: DocPos) -> Option<TextPosition> {
        let (i, ip) = markise_layout::caret::item_pos(&self.ed.view, pos)?;
        let e = self.access.exposed.iter().find(|e| e.idx == i)?;
        let (run, k) = e.access.position(&e.layout, ip)?;
        Some(TextPosition {
            node: e.runs[run].accesskit_id(),
            character_index: k,
        })
    }

    /// The nodes of one exposed item: its block node and, inside it, rows and cells of a table,
    /// links and text runs.
    fn item_nodes(&self, ui: &mut Ui, f: &AccessFrame<'_>, e: &Exposed) {
        let Some(item) = self.ed.view.model().items.get(e.idx) else {
            return;
        };
        let (role, level) = item_role(&item.kind, &item.containers);
        if e.access.runs.is_empty() {
            return;
        }
        let origin = pos2(f.left, f.rect.top() + e.y);
        let bounds = Rect::from_min_size(origin, vec2(f.col_w, e.layout.height));
        let mut block = child(ui, e.node, f.id, role, bounds);
        ui.ctx().accesskit_node_builder(e.node, |n| {
            n.set_bounds(ak_rect(bounds));
            n.add_action(Action::ScrollIntoView);
            if let Some(l) = level {
                n.set_level(l);
            }
        });
        if role == Role::Table {
            table_nodes(&mut block, e, origin);
        } else {
            run_group_nodes(&mut block, e, 0..e.runs.len(), origin);
        }
        self.task_nodes(&mut block, e, &item.containers, origin, f.editable);
    }

    /// The checkbox nodes of the task boxes drawn on an item: bounds, checked state, and `Click`
    /// when the view is `editable` (read-only otherwise).
    fn task_nodes(&self, block: &mut Ui, e: &Exposed, containers: &[Container], origin: Pos2, editable: bool) {
        for (&(id, li), &(rect, _)) in e.tasks.iter().zip(&e.layout.tasks) {
            let checked = task_checked(containers, li);
            let bounds = rect.translate(origin.to_vec2());
            let _ = child(block, id, e.node, Role::CheckBox, bounds);
            block.ctx().accesskit_node_builder(id, |n| {
                n.set_bounds(ak_rect(bounds));
                n.set_label(if checked { "Done" } else { "To do" });
                n.set_toggled(Toggled::from(checked));
                if editable {
                    n.add_action(Action::Click);
                } else {
                    n.set_read_only();
                }
            });
        }
    }
}

impl AccessState {
    /// An item or run node exposed in the last frame.
    fn owns(&self, node: accesskit::NodeId) -> bool {
        self.find_run(node).is_some() || self.find_item(node).is_some()
    }

    /// The exposed item whose node is `node`.
    fn find_item(&self, node: accesskit::NodeId) -> Option<usize> {
        self.exposed.iter().position(|e| e.node.accesskit_id() == node)
    }

    /// The exposed item (index into the exposed list) and list item ordinal of a task node.
    fn find_task(&self, node: accesskit::NodeId) -> Option<(usize, u16)> {
        self.exposed.iter().enumerate().find_map(|(s, e)| {
            let task = e.tasks.iter().find(|(id, _)| id.accesskit_id() == node);
            task.map(|&(_, li)| (s, li))
        })
    }

    /// The exposed item and run of a run node.
    fn find_run(&self, node: accesskit::NodeId) -> Option<(usize, usize)> {
        self.exposed
            .iter()
            .enumerate()
            .find_map(|(s, e)| e.runs.iter().position(|r| r.accesskit_id() == node).map(|k| (s, k)))
    }
}

/// The id of a run node inside item node `item`.
fn run_id(item: Id, r: &AccessRun) -> Id {
    item.with((r.source, r.frag, r.line, r.part))
}

/// The role of an item (and a heading's level).
fn item_role(kind: &ItemKind, containers: &[Container]) -> (Role, Option<usize>) {
    match kind {
        ItemKind::Heading { level } => (Role::Heading, Some(usize::from(*level))),
        ItemKind::Code { .. } => (Role::Code, None),
        ItemKind::Math => (Role::Math, None),
        ItemKind::Table => (Role::Table, None),
        _ => (container_role(containers), None),
    }
}

/// Whether the task box of list item `li` (ordinal among the item's list item containers,
/// 0 = outermost) is checked.
fn task_checked(containers: &[Container], li: u16) -> bool {
    let items = containers.iter().filter(|c| matches!(c, Container::ListItem { .. }));
    let marker = items.clone().nth(usize::from(li));
    matches!(
        marker,
        Some(Container::ListItem {
            marker: Some(Marker::Task { checked: true }),
            ..
        })
    )
}

/// A paragraph's role from its innermost container: list item, quote or plain paragraph.
fn container_role(containers: &[Container]) -> Role {
    match containers.last() {
        Some(Container::ListItem { .. }) => Role::ListItem,
        Some(Container::Quote { .. }) => Role::Blockquote,
        _ => Role::Paragraph,
    }
}

/// A child `Ui` whose AccessKit node (id `node`, role `role`) hangs under `parent`'s node.
fn child(ui: &mut Ui, node: Id, parent: Id, role: Role, bounds: Rect) -> Ui {
    ui.new_child(
        UiBuilder::new()
            .scope_id(node)
            .accessibility_parent(parent)
            .accessibility_role(role)
            .max_rect(bounds)
            .sense(Sense::hover()),
    )
}

/// Rows and cells of a table item, each cell holding its runs.
fn table_nodes(table: &mut Ui, e: &Exposed, origin: Pos2) {
    let mut k = 0;
    let mut row_no = 0;
    while k < e.runs.len() {
        let row = cell_of(&e.access.runs[k]).map(|(r, _)| r);
        let end = run_end(e, k, |r| cell_of(r).map(|(r, _)| r) == row);
        let id = e.node.with(("row", row));
        let mut row_ui = child(table, id, e.node, Role::Row, table.max_rect());
        cell_nodes(&mut row_ui, e, k..end, origin, row_no == 0);
        table.ctx().accesskit_node_builder(id, |n| n.set_row_index(row_no));
        row_no += 1;
        k = end;
    }
    table.ctx().accesskit_node_builder(e.node, |n| n.set_row_count(row_no));
}

/// The cells of one table row over the runs `runs`.
fn cell_nodes(row: &mut Ui, e: &Exposed, runs: std::ops::Range<usize>, origin: Pos2, header: bool) {
    let role = if header { Role::ColumnHeader } else { Role::Cell };
    let mut k = runs.start;
    while k < runs.end {
        let cell = cell_of(&e.access.runs[k]);
        let end = run_end(e, k, |r| cell_of(r) == cell).min(runs.end);
        let id = e.node.with(("cell", cell));
        let row_id = row.unique_id();
        let mut cell_ui = child(row, id, row_id, role, row.max_rect());
        run_group_nodes(&mut cell_ui, e, k..end, origin);
        if let Some((_, col)) = cell {
            row.ctx()
                .accesskit_node_builder(id, |n| n.set_column_index(col as usize));
        }
        k = end;
    }
}

/// The (row, column) of a table cell run.
fn cell_of(r: &AccessRun) -> Option<(u32, u32)> {
    match r.frag.kind {
        FragmentKind::Cell { row, col } => Some((row, col)),
        _ => None,
    }
}

/// End of the group of runs starting at `k` that `same` keeps together.
fn run_end(e: &Exposed, k: usize, same: impl Fn(&AccessRun) -> bool) -> usize {
    let mut end = k + 1;
    while end < e.runs.len() && same(&e.access.runs[end]) {
        end += 1;
    }
    end
}

/// The runs `runs` under `parent`, consecutive runs of one link inside a link node.
fn run_group_nodes(parent: &mut Ui, e: &Exposed, runs: std::ops::Range<usize>, origin: Pos2) {
    let mut k = runs.start;
    while k < runs.end {
        let link = e.access.runs[k].link;
        let end = run_end(e, k, |r| r.link == link && link.is_some()).min(runs.end);
        match link {
            Some(l) => link_node(parent, e, l, k..end, origin),
            None => {
                for r in k..end {
                    run_node(parent, e, r, origin);
                }
            }
        }
        k = end;
    }
}

/// A link node holding the runs `runs`.
fn link_node(parent: &mut Ui, e: &Exposed, link: u32, runs: std::ops::Range<usize>, origin: Pos2) {
    let id = e.node.with(("link", link, runs.start));
    let parent_id = parent.unique_id();
    let mut link_ui = child(parent, id, parent_id, Role::Link, parent.max_rect());
    let target = e.layout.links.get(link as usize).map(|l| l.target.clone());
    let runs_of = || e.access.runs[runs.clone()].iter();
    let name: String = runs_of().map(|r| r.value.trim_end_matches('\n')).collect();
    let bounds = runs_of()
        .fold(Rect::NOTHING, |b, r| b.union(r.rect))
        .translate(origin.to_vec2());
    parent.ctx().accesskit_node_builder(id, |n| {
        n.set_label(name);
        n.set_bounds(ak_rect(bounds));
        if let Some(t) = target {
            n.set_url(t);
        }
    });
    for r in runs {
        run_node(&mut link_ui, e, r, origin);
    }
}

/// The text run node of run `k` of an exposed item.
fn run_node(parent: &mut Ui, e: &Exposed, k: usize, origin: Pos2) {
    let id = e.runs[k];
    parent.interact(Rect::NOTHING, id, Sense::hover());
    let run = &e.access.runs[k];
    let prev = (k > 0 && e.access.runs[k - 1].next_on_line).then(|| e.runs[k - 1]);
    let next = run.next_on_line.then(|| e.runs.get(k + 1).copied()).flatten();
    parent.ctx().accesskit_node_builder(id, |n| {
        fill_run(n, run, origin);
        if let Some(p) = prev {
            n.set_previous_on_line(p.accesskit_id());
        }
        if let Some(x) = next {
            n.set_next_on_line(x.accesskit_id());
        }
    });
}

/// The text run properties of `run` placed at `origin` (screen points).
fn fill_run(n: &mut accesskit::Node, run: &AccessRun, origin: Pos2) {
    n.set_role(Role::TextRun);
    n.add_action(Action::ScrollIntoView);
    n.set_text_direction(if run.rtl {
        TextDirection::RightToLeft
    } else {
        TextDirection::LeftToRight
    });
    n.set_bounds(ak_rect(run.rect.translate(origin.to_vec2())));
    n.set_value(run.value.as_str());
    n.set_character_lengths(run.char_lens.as_slice());
    n.set_character_positions(run.char_x.as_slice());
    n.set_character_widths(run.char_w.as_slice());
    n.set_word_starts(run.word_starts.as_slice());
}

fn ak_rect(r: Rect) -> accesskit::Rect {
    accesskit::Rect {
        x0: r.min.x.into(),
        y0: r.min.y.into(),
        x1: r.max.x.into(),
        y1: r.max.y.into(),
    }
}
