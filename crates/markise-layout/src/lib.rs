//! `markise-layout` — block layout, layout cache and viewport virtualisation (layer L2).
//!
//! Design (see `docs/adr/0002-ui-layout.md`):
//! - Layout depends only on the format-neutral seam of `markise-doc` (ADR 0006 §1): the
//!   document is read through `&dyn FormatDoc` (flatten, inline, table and heading views),
//!   never through a format's own types.
//! - A document is flattened into leaf [`Item`]s ([`model`]); each is laid out independently
//!   into a [`BlockLayout`] of positioned primitives ([`block`]); text is shaped through the
//!   backend-neutral [`TextShaper`] / [`TextBlock`] seam ([`text`], ADR 0005 T2), implemented by
//!   parley (`markise-text`, [`ParleyShaper`]; the only text path since ADR 0005 T9).
//! - Layouts are cached per item, keyed by (item content hash, document context hash, width,
//!   theme fingerprint, pixels-per-point, …) ([`cache`]).
//! - [`View`] keeps the scroll anchor and a Fenwick tree of item heights (estimated until laid
//!   out) and lays out only the items that intersect the viewport plus a margin ([`view`]).

pub mod access;
pub mod block;
pub mod cache;
pub mod caret;
pub mod compose;
pub mod diagram;
pub mod fenwick;
pub mod highlight;
pub mod links;
pub mod math;
pub mod model;
pub mod native;
pub mod source;
pub mod text;
pub mod view;

pub use block::{
    BlockLayout, FontSet, ImageState, Images, ItemFocus, LinkHit, Prim, ReviewView, RoleFaces, reveal_set,
};
pub use cache::{CacheKey, LayoutCache};
pub use compose::{CompositionLook, ItemCompose};
pub use diagram::{DiagramQuery, DiagramState, Diagrams, NoDiagrams};
pub use highlight::{CodeQuery, Highlights, NoHighlights};
pub use links::{AllResolved, LinkTargets, TAG_LINK_PREFIX};
pub use math::{MATH_SCALE, MathBox, MathQuery, MathState};
pub use model::{
    CodeRef, Container, DocModel, FoldKind, Gap, Item, ItemKind, Items, Marker, ModelChange, Moved, OutlineEntry,
    PAGE_TOPS, PageStats, Paging, PagingCounters, ViewFold, ViewFolds, paging_counters,
};
pub use native::{
    BlockLook, BlockViews, NativeBlock, NativeKind, NativeRole, NativeView, PracticeAnswer, PracticeItem,
    PracticeParts, SitePicture, SiteQuery, SiteShot,
};
pub use source::{SourceCtx, SourceLayout, SourceLine, SourceParams, SourceView, SourceVisible};
pub use text::{
    FontRole, FragmentId, FragmentKind, MapPiece, ParleyShaper, PieceKind, SourceMap, StyledText, TextBlock,
    TextShaper, TextStyle,
};
pub use view::{
    BlockCan, BlockViewMode, NativeAt, OutlineRow, Plaque, PracticeShow, SectionLook, SectionStyle, SiteLook, View,
    Visible,
};

/// Font family names the layout uses; the UI must register all of them
/// (see [`block::register_families`]).
pub const FAMILY_BODY: &str = "markise-body";
pub const FAMILY_BOLD: &str = "markise-bold";
pub const FAMILY_HEADING: &str = "markise-heading";
pub const FAMILY_HEADING_BOLD: &str = "markise-heading-bold";
pub const FAMILY_MONO: &str = "markise-mono";
pub const FAMILY_MONO_BOLD: &str = "markise-mono-bold";
/// Sidebar items (UI font unless the theme styles the sidebar font).
pub const FAMILY_SIDEBAR: &str = "markise-sidebar";
pub const FAMILY_SIDEBAR_BOLD: &str = "markise-sidebar-bold";

/// Helpers for tests and headless measurements: font definitions with the Markise families
/// registered (egui's bundled fonts only) and a parley shaper over them.
pub mod testing {
    use std::sync::Arc;

    use epaint::text::FontDefinitions;
    use markise_doc::FormatDoc;
    use markise_theme::Theme;

    use crate::{DocModel, View};

    /// A document with its view model (tests, headless tools). Dereferences to the model.
    #[derive(Clone)]
    pub struct Shown {
        pub doc: Arc<dyn FormatDoc>,
        pub model: Arc<DocModel>,
    }

    impl Shown {
        /// With the default model ([`crate::Paging::from_env`]: paged).
        pub fn new(doc: Arc<dyn FormatDoc>) -> Self {
            let model = DocModel::build(&*doc, None);
            Shown { doc, model }
        }

        /// With a full model (one item per leaf: tests that address items by index across the
        /// whole document).
        pub fn full(doc: Arc<dyn FormatDoc>) -> Self {
            let model = Arc::new(DocModel::build_with(&*doc, None, crate::Paging::Full));
            Shown { doc, model }
        }

        /// A view of the document.
        pub fn view(&self, theme: Theme, width: f32, ppp: f32) -> View {
            View::new(self.doc.clone(), self.model.clone(), theme, width, ppp)
        }
    }

    impl std::ops::Deref for Shown {
        type Target = DocModel;
        fn deref(&self) -> &DocModel {
            &self.model
        }
    }

    /// egui's bundled fonts with the Markise families registered.
    pub fn font_definitions() -> FontDefinitions {
        let mut defs = FontDefinitions::default();
        crate::block::register_families(&mut defs, &crate::block::FontSet::default());
        defs
    }

    /// A parley shaper over the bundled fonts at 1 pixel per point (no system fonts:
    /// deterministic).
    pub fn parley() -> crate::ParleyShaper {
        crate::ParleyShaper::from_font_definitions(&font_definitions())
    }

    /// The parley block behind a text primitive (every block is one since ADR 0005 T9).
    pub fn parley_block(text: &dyn crate::TextBlock) -> &crate::text::ParleyBlock {
        text.as_any().downcast_ref().expect("a parley block")
    }

    /// [`parley`] at `ppp` pixels per point.
    pub fn parley_at(ppp: f32) -> crate::ParleyShaper {
        let mut sh = parley();
        sh.set_scale(ppp);
        sh
    }
}

mod callout;
mod disclosure;
