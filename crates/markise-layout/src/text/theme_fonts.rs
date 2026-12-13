//! Theme fonts for the parley path (ADR 0005 §4.1, T4): the theme importer's `@font-face` rules
//! become `markise-text` [`FaceRule`]s, loaded off the UI thread into [`LoadedFace`]s, and the
//! theme's CSS stacks become per-role family lists that `markise-text` matches per CSS Fonts 4.
//!
//! [`ParleyFontPlan`] is what a worker hands to [`ParleyShaper::set_fonts`](super::ParleyShaper):
//! the loaded theme faces, the installed families the stacks name (resolved with ADR 0004's
//! system font index, all their faces so weight and style match like CSS), and the stacks
//! themselves in CSS order. Registering a plan does no file I/O.

use std::sync::Arc;

use epaint::text::FontData;
use markise_text::{FaceNameIndex, FaceRule, FaceSlope, FaceSource, LoadPolicy, LoadedFace};
use markise_theme::{FontFace, FontSource};

/// One entry of a theme's CSS stack, as the parley path uses it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanEntry {
    /// A family declared by `@font-face` rules with at least one loaded face (CSS matching in
    /// `markise-text` picks the face per run and cluster).
    Theme(String),
    /// An installed family: index into [`ParleyFontPlan::installed`].
    Installed(usize),
}

/// An installed family named by a theme stack, with the faces loaded for it.
#[derive(Clone)]
pub struct InstalledFamily {
    /// Family name as installed.
    pub name: String,
    /// Faces of the family (e.g. regular, bold, italic, bold italic); weight and style are read
    /// from each font.
    pub faces: Vec<Arc<FontData>>,
}

impl std::fmt::Debug for InstalledFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstalledFamily")
            .field("name", &self.name)
            .field("faces", &self.faces.len())
            .finish()
    }
}

/// Theme fonts for [`ParleyShaper::set_fonts`](super::ParleyShaper::set_fonts), built off the
/// UI thread, and the per-script fallback families. Empty = the fonts of the epaint definitions
/// only (the default theme before any fallback was needed).
#[derive(Clone, Debug, Default)]
pub struct ParleyFontPlan {
    /// Loaded `@font-face` faces, in declaration order.
    pub faces: Vec<LoadedFace>,
    pub installed: Vec<InstalledFamily>,
    /// Body stack (CSS order).
    pub body: Vec<PlanEntry>,
    /// Heading stack; `None` = the body stack.
    pub heading: Option<Vec<PlanEntry>>,
    pub mono: Vec<PlanEntry>,
    /// Per-script fallback families (ADR 0005 §4.6, T6): indices into [`Self::installed`], tried
    /// in every role after the theme's stack and the epaint chain (Thai, Devanagari, …).
    pub scripts: Vec<usize>,
}

impl ParleyFontPlan {
    pub fn is_empty(&self) -> bool {
        self.faces.is_empty() && self.installed.is_empty()
    }

    /// Whether a loaded `@font-face` face belongs to `family` (case-insensitive).
    pub fn has_theme_family(&self, family: &str) -> bool {
        self.faces.iter().any(|f| same_family(&f.rule().family, family))
    }
}

/// CSS family names compare case-insensitively.
pub fn same_family(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The `markise-text` rule of an imported `@font-face` rule: `local()` and file sources in
/// order (remote and `data:` sources are never loaded); `None` when no source is loadable.
pub fn face_rule(face: &FontFace) -> Option<FaceRule> {
    let sources: Vec<FaceSource> = face.sources.iter().filter_map(face_source).collect();
    if sources.is_empty() {
        return None;
    }
    let (lo, hi) = face.weight;
    let slope = if face.italic {
        FaceSlope::Italic
    } else {
        FaceSlope::Normal
    };
    let ranges = face.unicode_range.iter().map(|&(a, b)| a..=b);
    Some(
        FaceRule::new(&face.family, sources)
            .weight(f32::from(lo), f32::from(hi))
            .slope(slope)
            .unicode_range(ranges),
    )
}

fn face_source(s: &FontSource) -> Option<FaceSource> {
    match s {
        FontSource::Local(name) => Some(FaceSource::Local(name.clone())),
        FontSource::File { path, .. } => Some(FaceSource::File(path.clone())),
        FontSource::Remote(_) | FontSource::Embedded { .. } => None,
    }
}

/// File sources of `face` must resolve inside its theme folder (TI-9).
pub fn load_policy(face: &FontFace) -> LoadPolicy {
    LoadPolicy {
        root: face.root.clone(),
        ..LoadPolicy::default()
    }
}

/// Loads the `@font-face` rules of a theme (file reads and WOFF/WOFF2 decoding: call off the
/// UI thread). Returns the loaded faces in declaration order and one message per rule that
/// did not load.
pub fn load_theme_faces(faces: &[FontFace], names: Option<&FaceNameIndex>) -> (Vec<LoadedFace>, Vec<String>) {
    let mut loaded = Vec::new();
    let mut errors = Vec::new();
    for face in faces {
        let Some(rule) = face_rule(face) else {
            continue;
        };
        match LoadedFace::load(&rule, &load_policy(face), names) {
            Ok(f) => loaded.push(f),
            Err(e) => errors.push(format!("@font-face {}: {e}", face.family)),
        }
    }
    (loaded, errors)
}
