//! parley + fontique (through `markise-text`) behind the seam: [`ParleyShaper`] → [`ParleyBlock`].
//!
//! The document text path (ADR 0005; the only one since T9). It shapes, breaks and measures with
//! parley and answers every [`TextBlock`] query; the egui front end paints its glyph runs through
//! a vello_cpu glyph atlas, and the run decorations of [`ParleyBlock::decorations`] with them.
//!
//! - Run backgrounds, underline and strikethrough of a [`TextStyle`] (Source mode tokens, IME
//!   preedits) are painted from [`ParleyBlock::decorations`]; the rendered view draws its own
//!   decorations as layout primitives from [`TextBlock::ink_spans`]. Superscript, subscript and
//!   footnote references use the CSS baseline shift of [`TextStyle::baseline_shift`], applied
//!   when painting (ADR 0005 T5).
//! - The faces come from egui font definitions (the `markise-*` families): of their `FontTweak`s
//!   only `tab_size` is matched (a tab is four spaces, in `markise-text`).
//! - Fonts (T4): the theme's CSS stacks ([`ParleyFontPlan`]: `@font-face` faces matched per CSS
//!   Fonts 4, installed families with all their faces) come first; the faces of the font
//!   definitions' families follow as the fallback tail, in their order (a face of a collection
//!   file is copied out on registration).

use std::any::Any;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use epaint::emath::Align;
use epaint::text::{FontDefinitions, FontFamily};
use epaint::{Color32, Pos2, Rect, Vec2, pos2, vec2};
use markise_text::{
    Family, FontStore, Generic, GlyphRun, InlineObject, Slope, StyledText as MtStyledText, TextEngine, TextLayout,
    TextStyle as MtStyle,
};

use super::theme_fonts::{ParleyFontPlan, PlanEntry};
use super::{Cluster, FontRole, InkSpan, LineInfo, LocalPos, StyledText, TextBlock, TextRun, TextShaper, TextStyle};

/// Font families per [`FontRole`] (index = [`FontRole::index`]), in fallback order.
#[derive(Clone, Debug, PartialEq)]
pub struct RoleFamilies {
    pub roles: [Vec<Family>; 6],
}

impl Default for RoleFamilies {
    /// Generic families (no faces registered): sans-serif text, monospace code.
    fn default() -> Self {
        let sans = vec![Family::Generic(Generic::SansSerif)];
        let mono = vec![Family::Generic(Generic::Monospace)];
        RoleFamilies {
            roles: [sans.clone(), sans.clone(), sans.clone(), sans, mono.clone(), mono],
        }
    }
}

/// Font-data name of the platform's colour emoji face in the epaint font definitions (Apple
/// Color Emoji, Segoe UI Emoji, Noto Color Emoji). Its faces are registered without a copy
/// ([`FontStore::register_interchangeable_faces`]): a face of Apple Color Emoji's collection is
/// some 190 MB.
pub const EMOJI_FACE: &str = "sys-emoji";

/// Font-data names of egui's monochrome emoji faces (bundled). Text-presentation clusters try
/// them before [`EMOJI_FACE`] ([`text_presentation_order`]).
pub const MONO_EMOJI_FACES: [&str; 2] = ["NotoEmoji-Regular", "emoji-icon-font"];

/// Family alias of an epaint face for a regular (`false`) or bold (`true`) role.
fn egui_alias(face: &str, bold: bool) -> String {
    if bold {
        format!("mk-egui-b-{face}")
    } else {
        format!("mk-egui-{face}")
    }
}

/// Family alias of an installed family of a [`ParleyFontPlan`].
fn installed_alias(index: usize) -> String {
    format!("mk-sys-{index}")
}

/// Weight a role asks for: bold roles 700, others 400 (CSS `bold` / `normal`).
fn role_weight(role: FontRole) -> f32 {
    if role.is_bold() { 700.0 } else { 400.0 }
}

impl RoleFamilies {
    /// Registers every face of `defs` in `store` twice without copying the font bytes — as a
    /// regular (weight 400) and as a bold (weight 700) family of its own — and returns the roles
    /// in the definitions' fallback order (the order window chrome uses too). A face in a bold
    /// role's chain is registered at 700 so a bold request never emboldens it again.
    pub fn from_font_definitions(defs: &FontDefinitions, store: &mut FontStore) -> Self {
        let registered = register_egui_faces(defs, store);
        let mut roles: [Vec<Family>; 6] = Default::default();
        for role in FontRole::ALL {
            roles[role.index()] = egui_chain(defs, &registered, role);
        }
        RoleFamilies { roles }
    }

    /// The theme's CSS stacks of `plan` (ADR 0005 T4) in front of the epaint chains of
    /// [`RoleFamilies::from_font_definitions`]: `@font-face` families by their CSS names
    /// (matched per CSS Fonts 4 in `markise-text`), installed families with all their loaded
    /// faces (weight and style matched by fontique). Registers the plan's faces in `store`.
    pub fn with_plan(defs: &FontDefinitions, plan: &ParleyFontPlan, store: &mut FontStore) -> Self {
        let mut this = Self::from_font_definitions(defs, store);
        register_installed(plan, store);
        for face in &plan.faces {
            store.add_loaded(face.clone());
        }
        let scripts = script_families(plan);
        for role in FontRole::ALL {
            let stack = plan_stack(plan, role);
            let mut families = plan_families(stack, store);
            families.append(&mut this.roles[role.index()]);
            insert_before_generic(&mut families, &scripts);
            this.roles[role.index()] = families;
        }
        this
    }
}

/// The per-script fallback families of `plan` (ADR 0005 T6), as parley families.
fn script_families(plan: &ParleyFontPlan) -> Vec<Family> {
    plan.scripts
        .iter()
        .filter(|&&i| i < plan.installed.len())
        .map(|&i| Family::named(&installed_alias(i)))
        .collect()
}

/// Inserts `extra` in front of the generic family that ends a role's chain (at the end when
/// there is none), skipping families the chain has already.
fn insert_before_generic(families: &mut Vec<Family>, extra: &[Family]) {
    let at = match families.last() {
        Some(Family::Generic(_)) => families.len() - 1,
        _ => families.len(),
    };
    let new: Vec<Family> = extra.iter().filter(|f| !families.contains(f)).cloned().collect();
    families.splice(at..at, new);
}

/// Registers the faces of `defs` (see [`RoleFamilies::from_font_definitions`]); returns the
/// names that were registered.
fn register_egui_faces(defs: &FontDefinitions, store: &mut FontStore) -> ahash::AHashSet<String> {
    let mut registered = ahash::AHashSet::default();
    // includes script override faces, which need not occur in a base role's chain
    for (name, data) in &defs.font_data {
        let (regular, bold) = (egui_alias(name, false), egui_alias(name, true));
        let aliases = [(regular.as_str(), 400.0), (bold.as_str(), 700.0)];
        let ok = if name == EMOJI_FACE {
            store.register_interchangeable_faces(&aliases, data.font.clone(), 100.0)
        } else {
            store.register_shared_aliases(&aliases, data.font.clone(), data.index, 100.0)
        };
        if ok {
            registered.insert(name.clone());
        }
    }
    registered
}

/// A role's epaint chain as parley families, ending with a generic family.
fn egui_chain(defs: &FontDefinitions, registered: &ahash::AHashSet<String>, role: FontRole) -> Vec<Family> {
    let mut v: Vec<Family> = defs
        .families
        .get(&FontFamily::Name(role.family_name().into()))
        .into_iter()
        .flatten()
        .filter(|name| registered.contains(*name))
        .map(|name| Family::named(&egui_alias(name, role.is_bold())))
        .collect();
    let generic = match role {
        FontRole::Mono | FontRole::MonoBold => Generic::Monospace,
        _ => Generic::SansSerif,
    };
    v.push(Family::Generic(generic));
    v
}

/// Registers the installed families of `plan`, each under its own alias.
fn register_installed(plan: &ParleyFontPlan, store: &mut FontStore) {
    for (i, family) in plan.installed.iter().enumerate() {
        let alias = installed_alias(i);
        for face in &family.faces {
            store.register_family_face(&alias, face.font.clone(), face.index);
        }
    }
}

/// The CSS stack of `plan` that serves `role`.
fn plan_stack(plan: &ParleyFontPlan, role: FontRole) -> &[PlanEntry] {
    match role {
        FontRole::Body | FontRole::Bold => &plan.body,
        FontRole::Heading | FontRole::HeadingBold => plan.heading.as_deref().unwrap_or(&plan.body),
        FontRole::Mono | FontRole::MonoBold => &plan.mono,
    }
}

/// Parley families of a stack; `@font-face` families without a registered face are skipped.
fn plan_families(stack: &[PlanEntry], store: &FontStore) -> Vec<Family> {
    stack
        .iter()
        .filter_map(|entry| match entry {
            PlanEntry::Theme(name) => store.has_theme_family(name).then(|| Family::named(name)),
            PlanEntry::Installed(i) => Some(Family::named(&installed_alias(*i))),
        })
        .collect()
}

/// The paragraph's `line-height` as a factor of its font size (CSS "strut"): that of its first
/// non-monospace text run (not an inline formula's placeholder, whose line height is the
/// formula's room); `None` for text that is all monospace (a code block keeps its own).
fn strut_factor(text: &StyledText) -> Option<f32> {
    let r = text
        .runs
        .iter()
        .find(|r| !is_mono(r.style.role) && !r.style.keep_together && r.style.size > 0.0)?;
    Some(r.style.line_height / r.style.size)
}

fn is_mono(role: FontRole) -> bool {
    matches!(role, FontRole::Mono | FontRole::MonoBold)
}

/// Line height of a run as a factor of its own size (ADR 0005 T4 row-height decision): themes
/// give `line-height` as a number, which CSS inherits as a number, so inline code inside a
/// paragraph gets the paragraph's factor times its own (smaller) size — its line box is centred
/// on its own glyphs and fits the paragraph's row, as in a browser and in the HTML export.
/// Other runs keep their absolute line height.
fn line_factor(s: &TextStyle, strut: Option<f32>) -> Option<f32> {
    if s.size <= 0.0 {
        return None;
    }
    match strut {
        Some(f) if is_mono(s.role) => Some(f),
        _ => Some(s.line_height / s.size),
    }
}

/// A face of the theme's stack for a role, for coverage checks (no shaping).
#[derive(Clone)]
enum PrefixFace {
    Theme(markise_text::LoadedFace),
    Installed(Arc<epaint::text::FontData>),
}

impl PrefixFace {
    /// The characters of `chars` this face cannot draw (a theme face only within its
    /// `unicode-range`).
    fn uncovered(&self, chars: &[char]) -> Vec<char> {
        match self {
            PrefixFace::Theme(f) => {
                let (inside, outside): (Vec<char>, Vec<char>) = chars.iter().partition(|&&c| f.rule().covers(c));
                let mut left = markise_text::fallback::uncovered(f.data(), f.index(), &inside);
                left.extend(outside);
                left
            }
            PrefixFace::Installed(d) => markise_text::fallback::uncovered((*d.font).as_ref(), d.index, chars),
        }
    }
}

/// The faces of each role's theme stack in `plan` (see [`plan_stack`]).
fn prefix_faces(plan: &ParleyFontPlan) -> [Vec<PrefixFace>; 6] {
    let mut out: [Vec<PrefixFace>; 6] = Default::default();
    for role in FontRole::ALL {
        out[role.index()] = plan_stack(plan, role)
            .iter()
            .flat_map(|entry| stack_faces(plan, entry))
            .collect();
    }
    out
}

fn stack_faces(plan: &ParleyFontPlan, entry: &PlanEntry) -> Vec<PrefixFace> {
    match entry {
        PlanEntry::Theme(name) => plan
            .faces
            .iter()
            .filter(|f| super::theme_fonts::same_family(&f.rule().family, name))
            .map(|f| PrefixFace::Theme(f.clone()))
            .collect(),
        PlanEntry::Installed(i) => plan.installed[*i]
            .faces
            .iter()
            .cloned()
            .map(PrefixFace::Installed)
            .collect(),
    }
}

/// Whether the faces together draw every character of `text` that picks a font
/// (letters, digits, marks: [`markise_text::fallback::required_chars`]).
fn prefix_covers(faces: &[PrefixFace], text: &str) -> bool {
    let mut left = markise_text::fallback::required_chars(text);
    for face in faces {
        if left.is_empty() {
            break;
        }
        left = face.uncovered(&left);
    }
    left.is_empty()
}

/// A Preferences script font (see [`super::fallback::script_family`]).
fn is_script_choice(choice: &super::fallback::Choice) -> bool {
    choice.family.contains(":script:")
}

/// Whether `defs` hold the colour emoji face in front of egui's monochrome emoji face (the
/// parley chain order with colour emoji, `markise-ui-egui` `fonts::for_parley`).
fn prefers_colour_emoji(defs: &FontDefinitions) -> bool {
    let Some(list) = defs.families.get(&FontFamily::Proportional) else {
        return false;
    };
    let at = |name: &str| list.iter().position(|n| n == name);
    match (at(EMOJI_FACE), at(MONO_EMOJI_FACES[0])) {
        (Some(colour), Some(mono)) => colour < mono,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Whether a grapheme cluster asks for emoji presentation (UTS #51): VS16, a flag, a ZWJ
/// sequence of emoji, or a first character with `Emoji_Presentation=Yes`; never with VS15.
fn is_emoji_cluster(g: &str) -> bool {
    use unicode_properties::emoji::{EmojiStatus as S, UnicodeEmoji};
    let Some(first) = g.chars().next() else { return false };
    if g.contains('\u{FE0E}') || first.is_ascii() {
        return g.contains('\u{FE0F}') && !g.contains('\u{FE0E}');
    }
    let presentation = matches!(
        first.emoji_status(),
        S::EmojiPresentation
            | S::EmojiPresentationAndModifierBase
            | S::EmojiPresentationAndEmojiComponent
            | S::EmojiPresentationAndModifierAndEmojiComponent
    );
    let sequence = first.is_emoji_char() && (g.contains('\u{200D}') || g.contains('\u{FE0F}'));
    presentation || sequence || unicode_properties::emoji::is_regional_indicator(first)
}

/// `range` of `text` split into maximal runs of emoji-presentation clusters (`true`) and
/// other text (`false`), on grapheme boundaries.
fn emoji_split(text: &str, range: Range<usize>) -> Vec<(Range<usize>, bool)> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut out: Vec<(Range<usize>, bool)> = Vec::new();
    let base = range.start;
    for (i, g) in text[range].grapheme_indices(true) {
        let (r, emoji) = (base + i..base + i + g.len(), is_emoji_cluster(g));
        match out.last_mut() {
            Some((last, e)) if *e == emoji => last.end = r.end,
            _ => out.push((r, emoji)),
        }
    }
    if out.is_empty() {
        out.push((base..base, false));
    }
    out
}

/// The family order of a cluster run with colour emoji: emoji presentation tries the colour
/// emoji face first, text presentation after the monochrome emoji faces.
fn presentation_order(families: &mut Vec<Family>, emoji: bool, bold: bool) {
    if emoji {
        families.insert(0, Family::named(&egui_alias(EMOJI_FACE, bold)));
    } else {
        text_presentation_order(families, bold);
    }
}

/// Text presentation (UTS #51: VS15, or no emoji presentation asked for): the colour emoji
/// face moves behind the last of egui's monochrome emoji faces in `families`, so a monochrome
/// glyph wins where one exists. With colour emoji the chains hold the colour face in front of
/// them (`fonts::for_parley`); that order is for emoji-presentation clusters only, and the
/// colour face may also stand first in a fallback choice's chain.
fn text_presentation_order(families: &mut Vec<Family>, bold: bool) {
    let colour = Family::named(&egui_alias(EMOJI_FACE, bold));
    let Some(from) = families.iter().position(|f| *f == colour) else {
        return;
    };
    let mono = MONO_EMOJI_FACES.map(|name| Family::named(&egui_alias(name, bold)));
    let Some(last_mono) = families.iter().rposition(|f| mono.contains(f)) else {
        return;
    };
    if from < last_mono {
        let face = families.remove(from);
        families.insert(last_mono, face);
    }
}

/// The parley backend.
pub struct ParleyShaper {
    engine: TextEngine,
    roles: RoleFamilies,
    /// Per role ([`FontRole::index`]): the faces of the theme's stack in front of the epaint
    /// chain (empty without theme fonts); see [`ParleyShaper::theme_wins`].
    prefix: [Vec<PrefixFace>; 6],
    font_defs: Option<FontDefinitions>,
    /// Display scale (pixels per point): glyphs are positioned and rasterised in pixels.
    scale: f32,
    /// Bumped when the font store is replaced (its own generation restarts).
    epoch: u64,
    /// The store's generation once the fonts it was built with are registered: a new shaper
    /// starts at generation 0.
    base_gen: u64,
    /// The colour emoji face is registered and preferred (not `monocolorEmoji`): emoji
    /// presentation clusters try it first ([`emoji_split`]).
    colour_emoji: bool,
}

impl ParleyShaper {
    pub fn new(engine: TextEngine, roles: RoleFamilies) -> Self {
        ParleyShaper {
            engine,
            roles,
            font_defs: None,
            scale: 1.0,
            epoch: 0,
            base_gen: 0,
            prefix: Default::default(),
            colour_emoji: false,
        }
    }

    /// A shaper over the faces of epaint font definitions (see
    /// [`RoleFamilies::from_font_definitions`]); no system font discovery.
    pub fn from_font_definitions(defs: &FontDefinitions) -> Self {
        Self::with_fonts(defs, &ParleyFontPlan::default())
    }

    /// A shaper over a theme's fonts (`plan`, see [`RoleFamilies::with_plan`]) in front of the
    /// faces of epaint font definitions. No file I/O.
    pub fn with_fonts(defs: &FontDefinitions, plan: &ParleyFontPlan) -> Self {
        let mut store = FontStore::new();
        let roles = RoleFamilies::with_plan(defs, plan, &mut store);
        let base_gen = store.generation();
        let mut this = Self::new(TextEngine::new(store), roles);
        this.base_gen = base_gen;
        this.prefix = prefix_faces(plan);
        this.colour_emoji = prefers_colour_emoji(defs);
        this.font_defs = Some(defs.clone());
        this
    }

    /// Replaces the fonts (theme change) with the epaint definitions only.
    pub fn set_font_definitions(&mut self, defs: &FontDefinitions) {
        self.set_fonts(defs, &ParleyFontPlan::default());
    }

    /// Replaces the fonts (theme change): a new store, so the generation changes. No file I/O.
    pub fn set_fonts(&mut self, defs: &FontDefinitions, plan: &ParleyFontPlan) {
        let mut store = FontStore::new();
        self.roles = RoleFamilies::with_plan(defs, plan, &mut store);
        self.prefix = prefix_faces(plan);
        self.colour_emoji = prefers_colour_emoji(defs);
        self.base_gen = store.generation();
        self.engine = TextEngine::new(store);
        self.epoch += 1;
        self.font_defs = Some(defs.clone());
    }

    /// Sets pixels per point (part of layout cache keys already).
    pub fn set_scale(&mut self, ppp: f32) {
        if ppp.is_finite() && ppp > 0.0 {
            self.scale = ppp;
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn engine_mut(&mut self) -> &mut TextEngine {
        &mut self.engine
    }

    fn mt_style(&self, s: &TextStyle, strut: Option<f32>) -> MtStyle {
        let c = s.color.to_srgba_unmultiplied();
        MtStyle {
            families: self.roles.roles[s.role.index()].clone(),
            size: s.size,
            weight: role_weight(s.role),
            slope: if s.italic { Slope::Italic } else { Slope::Normal },
            color: u32::from_be_bytes(c),
            underline: s.underline,
            strikethrough: s.strike,
            letter_spacing: s.letter_spacing,
            line_height: line_factor(s, strut),
            break_words: !s.keep_together,
            ..MtStyle::default()
        }
    }

    fn convert(&self, text: &StyledText) -> (MtStyledText, Vec<RunPaint>) {
        let mut styles = Vec::with_capacity(text.runs.len());
        let mut runs = Vec::with_capacity(text.runs.len());
        let mut paints = Vec::with_capacity(text.runs.len());
        let mut boxes = Vec::new();
        let mut resolver = self
            .font_defs
            .as_ref()
            .map(|defs| super::fallback::Resolver::new(defs, text));
        let strut = strut_factor(text);
        let mut theme_covers: [Option<bool>; 6] = Default::default();
        for (i, r) in text.runs.iter().enumerate() {
            let role = r.style.role;
            let whole = *theme_covers[role.index()].get_or_insert_with(|| self.theme_covers_all(role, &text.text));
            let resolved = match resolver.as_mut() {
                Some(resolver) if !whole => resolver.runs(role, r.range.clone()),
                _ => vec![super::fallback::Run {
                    range: r.range.clone(),
                    choice: None,
                }],
            };
            for run in resolved {
                let mut style = self.mt_style(&r.style, strut);
                let choice = run
                    .choice
                    .filter(|c| !self.theme_wins(role, c, &text.text[run.range.clone()]));
                if let Some(choice) = choice {
                    self.apply_choice(&mut style, &r.style, &choice);
                }
                for (range, emoji) in emoji_split(&text.text, run.range) {
                    let mut s = style.clone();
                    if self.colour_emoji {
                        presentation_order(&mut s.families, emoji, role.is_bold());
                    }
                    runs.push((range, styles.len() as u16));
                    styles.push(s);
                    paints.push(RunPaint::of(&r.style));
                }
            }
            if r.lead > 0.0 {
                boxes.push(InlineObject {
                    id: i as u64,
                    index: r.range.start,
                    width: r.lead,
                    height: 0.0,
                });
            }
        }
        (
            MtStyledText {
                text: text.text.clone(),
                styles,
                runs,
                base_dir: text.base_dir,
                inline_objects: boxes,
            },
            paints,
        )
    }

    /// Whether the theme's stack for `role` covers every character of `text` that picks a font
    /// and no Preferences script font applies to the role: then the epaint fallback resolver is
    /// not consulted at all.
    fn theme_covers_all(&self, role: FontRole, text: &str) -> bool {
        let prefix = &self.prefix[role.index()];
        !prefix.is_empty() && !self.has_script_override(role) && prefix_covers(prefix, text)
    }

    /// A choice of the epaint fallback resolver yields to the theme's stack (CSS: the stack
    /// decides; fallback only for what it cannot draw) unless it is a Preferences script font,
    /// an explicit user override.
    fn theme_wins(&self, role: FontRole, choice: &super::fallback::Choice, text: &str) -> bool {
        let prefix = &self.prefix[role.index()];
        !prefix.is_empty() && !is_script_choice(choice) && prefix_covers(prefix, text)
    }

    /// Whether Preferences set a script font for `role`'s family.
    fn has_script_override(&self, role: FontRole) -> bool {
        let Some(defs) = &self.font_defs else { return false };
        ["cyrillic", "greek", "cjk"].iter().any(|s| {
            let family = super::fallback::script_family(role.family_name(), s);
            defs.families.contains_key(&FontFamily::Name(family.into()))
        })
    }

    /// Applies a fallback resolver choice to `style`. With theme fonts the theme's families stay
    /// in front (CSS matching gives them every cluster they cover) and nothing is rescaled; a
    /// script font from Preferences replaces the stack.
    fn apply_choice(&self, style: &mut MtStyle, run: &TextStyle, choice: &super::fallback::Choice) {
        let Some(defs) = &self.font_defs else { return };
        let Some(names) = defs.families.get(&FontFamily::Name(choice.family.clone().into())) else {
            return;
        };
        let bold = run.role.is_bold();
        let chain = names.iter().map(|n| Family::named(&egui_alias(n, bold)));
        let keep = if is_script_choice(choice) {
            0
        } else {
            self.prefix_len(run.role)
        };
        let mut families: Vec<Family> = self.roles.roles[run.role.index()][..keep].to_vec();
        families.extend(chain);
        style.families = families;
        if keep == 0 {
            style.size *= choice.scale;
            style.line_height = (style.size > 0.0).then(|| run.line_height / style.size);
        }
    }

    /// Number of theme families in front of `role`'s epaint chain.
    fn prefix_len(&self, role: FontRole) -> usize {
        let theme = &self.prefix[role.index()];
        if theme.is_empty() {
            return 0;
        }
        self.roles.roles[role.index()]
            .iter()
            .take_while(|f| !matches!(f, Family::Named(n) if n.starts_with("mk-egui-")))
            .count()
    }

    fn layout(&mut self, text: &StyledText, width: Option<f32>) -> ParleyBlock {
        let (mt, paints) = self.convert(text);
        // justified rows are rebuilt one by one and never wrap: `break_on_newline` false only
        // occurs there (and their text holds no `\n`)
        let layout = self.engine.layout(&mt, width, self.scale);
        let mut block = ParleyBlock::new(layout, paints, text.halign);
        block.input_runs = text.runs.clone();
        block.decorations = block.measure_decorations();
        block
    }
}

impl TextShaper for ParleyShaper {
    fn shape(&mut self, text: &StyledText, width: Option<f32>) -> Arc<dyn TextBlock> {
        let mut b = self.layout(text, width);
        b.map = text.source_map.clone();
        Arc::new(b)
    }

    fn has_glyphs(&mut self, style: &TextStyle, s: &str) -> bool {
        let b = self.layout(&StyledText::single(s, style.clone()), None);
        !b.has_notdef()
    }

    fn lacks_glyphs(&mut self, block: &dyn TextBlock) -> bool {
        block
            .as_any()
            .downcast_ref::<ParleyBlock>()
            .is_some_and(ParleyBlock::has_notdef)
    }

    fn generation(&self) -> u64 {
        (self.epoch << 32) ^ self.engine.fonts.generation().wrapping_sub(self.base_gen)
    }
}

/// A run decoration painted with its block (points, relative to the block's anchor):
/// backgrounds before the glyphs, lines after them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decoration {
    /// A background behind the glyphs ([`TextStyle::background`], grown by `expand_bg`).
    Fill { rect: Rect, color: Color32 },
    /// An underline or a strikethrough from `x0` to `x1` at `y`.
    Line {
        x0: f32,
        x1: f32,
        y: f32,
        width: f32,
        color: Color32,
    },
}

impl Decoration {
    /// Whether this is a background (painted under the glyphs).
    pub fn is_fill(&self) -> bool {
        matches!(self, Decoration::Fill { .. })
    }
}

/// The decorations a run asks for (only runs that have any are kept).
#[derive(Clone, Debug, PartialEq)]
struct RunDeco {
    range: Range<usize>,
    background: Color32,
    expand: f32,
    underline: bool,
    strike: bool,
    color: Color32,
}

impl RunDeco {
    fn of(range: Range<usize>, s: &TextStyle) -> Option<Self> {
        let fill = s.background.a() > 0;
        (fill || s.underline || s.strike).then_some(RunDeco {
            range,
            background: s.background,
            expand: s.expand_bg,
            underline: s.underline,
            strike: s.strike,
            color: s.color,
        })
    }

    /// The shapes of this run on one row.
    fn push_shapes(&self, sp: &InkSpan, out: &mut Vec<Decoration>) {
        if self.background.a() > 0 {
            let rect = Rect::from_min_max(
                pos2(sp.x0, sp.baseline - sp.ascent),
                pos2(sp.x1, sp.baseline + sp.descent),
            );
            out.push(Decoration::Fill {
                rect: rect.expand(self.expand),
                color: self.background,
            });
        }
        let line = |y: f32| Decoration::Line {
            x0: sp.x0,
            x1: sp.x1,
            y,
            width: sp.stroke,
            color: self.color,
        };
        if self.underline {
            out.push(line(sp.baseline + sp.stroke.max(1.0)));
        }
        if self.strike {
            out.push(line(sp.baseline - sp.ascent * STRIKE_HEIGHT));
        }
    }
}

/// The index of the range of sorted, disjoint `ranges` that holds `byte`.
fn range_index(ranges: &[Range<usize>], byte: usize) -> Option<usize> {
    let i = ranges.partition_point(|r| r.end <= byte);
    ranges.get(i).filter(|r| r.contains(&byte)).map(|_| i)
}

/// The spaces that hang past a soft wrap (CSS `white-space: normal`): ordinary spaces and tabs.
const HANGING_SPACES: [char; 2] = [' ', '\t'];

/// Height of a strikethrough above the baseline as a share of the ascent (about half the
/// x-height of common faces).
const STRIKE_HEIGHT: f32 = 0.3;

/// How the glyphs of one style are painted: colour and baseline shift (points, up).
#[derive(Clone, Copy, Debug, PartialEq)]
struct RunPaint {
    color: Color32,
    shift: f32,
}

impl RunPaint {
    fn of(s: &TextStyle) -> Self {
        RunPaint {
            color: s.color,
            shift: s.baseline_shift,
        }
    }
}

/// A line box snapped to device pixels the way epaint places rows (ADR 0005 T3): the height
/// rounded to whole pixels, rows stacked on whole pixels, the baseline on a whole pixel inside
/// the row. Pixels; `raw_*` are parley's unsnapped values.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Row {
    raw_top: f32,
    raw_height: f32,
    top: f32,
    height: f32,
    baseline: f32,
}

impl Row {
    /// Snapped height per raw height (1 for an empty row).
    fn stretch(&self) -> f32 {
        if self.raw_height > 0.0 {
            self.height / self.raw_height
        } else {
            1.0
        }
    }

    /// A raw y inside this row on the snapped row.
    fn snapped_y(&self, y: f32) -> f32 {
        self.top + (y - self.raw_top) * self.stretch()
    }

    /// A snapped y inside this row back in parley's coordinates.
    fn raw_y(&self, y: f32) -> f32 {
        self.raw_top + (y - self.top) / self.stretch()
    }

    fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// Snapped rows of parley's lines (pixels), see [`Row`].
fn snap_rows(lines: &[markise_text::LineInfo]) -> Vec<Row> {
    let mut top = lines.first().map_or(0.0, |l| l.top.round());
    lines
        .iter()
        .map(|l| {
            let height = (l.bottom - l.top).round();
            let row = Row {
                raw_top: l.top,
                raw_height: l.bottom - l.top,
                top,
                height,
                baseline: top + (l.baseline - l.top).round(),
            };
            top += height;
            row
        })
        .collect()
}

/// A parley layout as a [`TextBlock`]. The layout is in pixels (scale = pixels per point); this
/// type converts to points. Rows are snapped to device pixels ([`Row`]): every answer (line
/// boxes, carets, selection, hits) and the painted glyphs use the snapped rows.
pub struct ParleyBlock {
    layout: TextLayout,
    /// Per style ([`GlyphRun::style`]).
    paints: Vec<RunPaint>,
    /// Per line: horizontal offset (points) applied for `halign` (epaint's anchor convention).
    dx: Vec<f32>,
    lines: Vec<markise_text::LineInfo>,
    rows: Vec<Row>,
    rect: Rect,
    runs: OnceLock<Vec<GlyphRun>>,
    map: Option<Arc<super::SourceMap>>,
    /// The style runs of the shaping input ([`ParleyBlock::styled_runs`]).
    input_runs: Vec<TextRun>,
    /// Run backgrounds and lines, measured once when the block is shaped.
    decorations: Vec<Decoration>,
}

impl std::fmt::Debug for ParleyBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParleyBlock")
            .field("layout", &self.layout)
            .field("rect", &self.rect)
            .finish()
    }
}

impl ParleyBlock {
    fn new(layout: TextLayout, paints: Vec<RunPaint>, halign: Align) -> Self {
        let s = layout.scale();
        let lines = layout.lines();
        let dx: Vec<f32> = lines
            .iter()
            .map(|l| match halign {
                Align::Min => 0.0,
                Align::Center => -0.5 * l.advance / s,
                Align::Max => -l.advance / s,
            })
            .collect();
        let (mut x0, mut x1) = (f32::INFINITY, f32::NEG_INFINITY);
        for (l, d) in lines.iter().zip(&dx) {
            x0 = x0.min(*d + l.x / s);
            x1 = x1.max(*d + (l.x + l.advance) / s);
        }
        if !x0.is_finite() {
            (x0, x1) = (0.0, 0.0);
        }
        let rows = snap_rows(&lines);
        let h = rows.last().map_or(layout.size().1.round(), Row::bottom) / s;
        ParleyBlock {
            rect: Rect::from_min_max(pos2(x0, 0.0), pos2(x1, h)),
            layout,
            paints,
            dx,
            lines,
            rows,
            runs: OnceLock::new(),
            map: None,
            input_runs: Vec::new(),
            decorations: Vec::new(),
        }
    }

    /// The parley layout (pixels).
    pub fn layout(&self) -> &TextLayout {
        &self.layout
    }

    /// Pixels per point the layout was made for.
    pub fn scale(&self) -> f32 {
        self.layout.scale()
    }

    /// Glyph runs (pixels, before the per-line alignment offset [`ParleyBlock::line_dx_px`]).
    pub fn glyph_runs(&self) -> &[GlyphRun] {
        self.runs.get_or_init(|| self.layout.glyph_runs())
    }

    /// Alignment offset of a line in pixels.
    pub fn line_dx_px(&self, line: usize) -> f32 {
        self.dx.get(line).copied().unwrap_or(0.0) * self.layout.scale()
    }

    /// Vertical offset of a line's glyphs from parley's baseline to the snapped one (pixels).
    pub fn line_dy_px(&self, line: usize) -> f32 {
        match (self.rows.get(line), self.lines.get(line)) {
            (Some(row), Some(l)) => row.baseline - l.baseline,
            _ => 0.0,
        }
    }

    /// Text colour of a style (glyph run `style`).
    pub fn color(&self, style: u16) -> Color32 {
        self.paints.get(style as usize).map_or(Color32::GRAY, |p| p.color)
    }

    /// Vertical offset of a glyph run from its glyphs' y to where they are painted (pixels):
    /// the line's snap ([`ParleyBlock::line_dy_px`]) and the style's baseline shift, rounded
    /// to whole pixels so shifted glyphs stay on the pixel grid.
    pub fn run_dy_px(&self, run: &GlyphRun) -> f32 {
        let shift = self.paints.get(run.style as usize).map_or(0.0, |p| p.shift);
        self.line_dy_px(run.line) - (shift * self.layout.scale()).round()
    }

    /// The run backgrounds, underlines and strikethroughs of the block, row by row (measured
    /// when the block was shaped).
    pub fn decorations(&self) -> &[Decoration] {
        &self.decorations
    }

    /// [`ParleyBlock::decorations`] of the decorated input runs, in one walk over the clusters.
    fn measure_decorations(&self) -> Vec<Decoration> {
        let decos: Vec<RunDeco> = self
            .input_runs
            .iter()
            .filter_map(|r| RunDeco::of(r.range.clone(), &r.style))
            .collect();
        let ranges: Vec<Range<usize>> = decos.iter().map(|d| d.range.clone()).collect();
        let mut out = Vec::new();
        for (k, sp) in self.spans_of_ranges(&ranges) {
            decos[k].push_shapes(&sp, &mut out);
        }
        out
    }

    /// The style runs this block was shaped from (byte ranges into [`TextBlock::text`]).
    pub fn styled_runs(&self) -> &[TextRun] {
        &self.input_runs
    }

    /// Whether a glyph run uses `.notdef` (a character no font could draw).
    pub fn has_notdef(&self) -> bool {
        self.glyph_runs().iter().any(|r| r.glyphs.iter().any(|g| g.id == 0))
    }

    /// Ink spans of several sorted, disjoint byte ranges in one walk over the clusters of the
    /// lines they touch: `(index into ranges, span)`, row by row. Whitespace hanging past a
    /// soft wrap and control characters have no ink.
    fn spans_of_ranges(&self, ranges: &[Range<usize>]) -> Vec<(usize, InkSpan)> {
        let (Some(first), Some(last)) = (ranges.first(), ranges.last()) else {
            return Vec::new();
        };
        let lines = self.lines_touching(&(first.start..last.end));
        let hang = self.hanging_starts(lines.clone());
        let mut out = Vec::new();
        let mut cur: Option<(usize, usize, InkSpan)> = None;
        for c in self.clusters_of(lines.clone()) {
            let hanging = hang.get(c.line - lines.start).is_some_and(|&h| c.byte >= h);
            let k = range_index(ranges, c.byte).filter(|_| !c.ch.is_control() && !hanging);
            if let Some((ck, line, sp)) = cur
                && (k != Some(ck) || line != c.line)
            {
                out.push((ck, sp));
                cur = None;
            }
            let Some(k) = k else { continue };
            cur = Some(match cur {
                Some((ck, line, sp)) => (
                    ck,
                    line,
                    InkSpan {
                        x1: c.x + c.advance,
                        ..sp
                    },
                ),
                None => (k, c.line, self.span_start(&c)),
            });
        }
        if let Some((ck, _, sp)) = cur {
            out.push((ck, sp));
        }
        out
    }

    /// A span of one cluster: its row's baseline and font extents, shifted and scaled for a
    /// run raised or lowered and set smaller than its line (sub/superscript, issue #286).
    fn span_start(&self, c: &Cluster) -> InkSpan {
        let s = self.layout.scale();
        let l = &self.lines[c.line];
        let (shift, ratio) = self.run_shift_and_ratio(c);
        let (ascent, descent) = (l.ascent / s * ratio, l.descent / s * ratio);
        InkSpan {
            x0: c.x,
            x1: c.x + c.advance,
            baseline: self.rows[c.line].baseline / s - shift,
            ascent,
            descent: descent * 0.8,
            stroke: ((ascent + descent) * 0.06).clamp(1.0, 2.5),
        }
    }

    /// The baseline shift (points, up) of the cluster's style and its font size per the
    /// largest font size on its line; `(0, 1)` for runs that are not shifted.
    fn run_shift_and_ratio(&self, c: &Cluster) -> (f32, f32) {
        let Some(style) = self.input_style_at(c.byte) else {
            return (0.0, 1.0);
        };
        if style.baseline_shift == 0.0 {
            return (0.0, 1.0);
        }
        let line_size = self.line_font_size(c.line).max(style.size);
        let ratio = if line_size > 0.0 { style.size / line_size } else { 1.0 };
        (style.baseline_shift, ratio)
    }

    /// The style of the input run holding `byte`.
    fn input_style_at(&self, byte: usize) -> Option<&TextStyle> {
        let runs = &self.input_runs;
        let i = runs.partition_point(|r| r.range.end <= byte);
        runs.get(i).filter(|r| r.range.contains(&byte)).map(|r| &r.style)
    }

    /// The largest font size of the unshifted input runs on line `line` (its line metrics
    /// come from them).
    fn line_font_size(&self, line: usize) -> f32 {
        let (start, end) = self.lines[line].text_range;
        let runs = &self.input_runs;
        let first = runs.partition_point(|r| r.range.end <= start);
        runs[first..]
            .iter()
            .take_while(|r| r.range.start < end.max(start + 1))
            .filter(|r| r.style.baseline_shift == 0.0)
            .map(|r| r.style.size)
            .fold(0.0, f32::max)
    }

    /// Clusters of the lines in `lines` (see [`TextBlock::clusters`]).
    fn clusters_of(&self, lines: Range<usize>) -> Vec<Cluster> {
        let s = self.layout.scale();
        let text = self.layout.text();
        self.layout
            .line_clusters(lines)
            .into_iter()
            .map(|c| Cluster {
                line: c.line,
                byte: c.text_range.start,
                ch: text[c.text_range.start..].chars().next().unwrap_or(' '),
                x: self.dx.get(c.line).copied().unwrap_or(0.0) + c.x / s,
                advance: c.advance / s,
            })
            .collect()
    }

    /// The lines whose text overlaps `range` (an empty range at the end of the block when none).
    fn lines_touching(&self, range: &Range<usize>) -> Range<usize> {
        let first = self.lines.iter().position(|l| l.text_range.1 > range.start);
        let Some(first) = first else {
            return self.lines.len()..self.lines.len();
        };
        let end = self.lines[first..]
            .iter()
            .position(|l| l.text_range.0 >= range.end)
            .map_or(self.lines.len(), |n| first + n);
        first..end.max(first + 1)
    }

    /// Per line of `lines`: where the whitespace that hangs past a soft wrap starts (CSS: it is not
    /// painted, so decorations stop at the last visible character); the line's end elsewhere.
    fn hanging_starts(&self, lines: Range<usize>) -> Vec<usize> {
        let text = self.layout.text();
        let last = self.lines.len().saturating_sub(1);
        self.lines[lines.clone()]
            .iter()
            .zip(lines)
            .map(|(l, i)| {
                let (a, b) = l.text_range;
                let row = &text[a..b];
                if i == last || row.ends_with('\n') {
                    b
                } else {
                    // only breakable spaces hang; a no-break space is content (an inline
                    // formula's placeholder ends with two)
                    a + row.trim_end_matches(HANGING_SPACES).len()
                }
            })
            .collect()
    }

    /// The line whose snapped row holds `y_pt` (points), the last one below the block.
    fn line_at_y(&self, y_pt: f32) -> usize {
        let y = y_pt * self.layout.scale();
        self.rows
            .iter()
            .position(|r| y < r.bottom())
            .unwrap_or(self.rows.len().saturating_sub(1))
    }

    /// The line whose unsnapped box holds `y` (pixels, parley's coordinates).
    fn line_at_raw_y(&self, y: f32) -> usize {
        self.lines
            .iter()
            .position(|l| y < l.bottom)
            .unwrap_or(self.lines.len().saturating_sub(1))
    }

    /// A rectangle of parley's layout (pixels, one line) in points on the snapped row.
    fn to_pt(&self, r: markise_text::Rect) -> Rect {
        let s = self.layout.scale();
        let line = self.line_at_raw_y((r.y0 + r.y1) * 0.5);
        let d = self.dx.get(line).copied().unwrap_or(0.0);
        let (y0, y1) = match self.rows.get(line) {
            Some(row) => (row.snapped_y(r.y0), row.snapped_y(r.y1)),
            None => (r.y0, r.y1),
        };
        Rect::from_min_max(pos2(r.x0 / s + d, y0 / s), pos2(r.x1 / s + d, y1 / s))
    }
}

impl TextBlock for ParleyBlock {
    fn text(&self) -> &str {
        self.layout.text()
    }

    fn size(&self) -> Vec2 {
        self.rect.size()
    }

    fn rect(&self) -> Rect {
        self.rect
    }

    fn line_count(&self) -> usize {
        self.lines.len()
    }

    fn lines(&self) -> Vec<LineInfo> {
        let s = self.layout.scale();
        let text = self.layout.text();
        self.lines
            .iter()
            .zip(&self.rows)
            .zip(&self.dx)
            .map(|((l, row), d)| {
                let (a, b) = l.text_range;
                let nl = text[a..b].ends_with('\n');
                LineInfo {
                    range: a..if nl { b - 1 } else { b },
                    origin: pos2(d + l.x / s, row.top / s),
                    size: vec2(l.advance / s, row.height / s),
                    baseline: row.baseline / s,
                    ends_with_newline: nl,
                }
            })
            .collect()
    }

    fn first_line_height(&self) -> Option<f32> {
        let s = self.layout.scale();
        self.rows.first().map(|r| r.height / s)
    }

    fn half_leading(&self) -> f32 {
        let s = self.layout.scale();
        match (self.lines.first(), self.rows.first()) {
            (Some(l), Some(r)) => 0.5 * (r.height - (l.ascent + l.descent)) / s,
            _ => 0.0,
        }
    }

    fn clusters(&self) -> Vec<Cluster> {
        self.clusters_of(0..self.lines.len())
    }

    fn ink_spans(&self, range: &Range<usize>) -> Vec<InkSpan> {
        self.spans_of_ranges(std::slice::from_ref(range))
            .into_iter()
            .map(|(_, sp)| sp)
            .collect()
    }

    fn hit(&self, pos: Pos2) -> LocalPos {
        let s = self.layout.scale();
        let line = self.line_at_y(pos.y);
        let d = self.dx.get(line).copied().unwrap_or(0.0);
        let y = self.rows.get(line).map_or(pos.y * s, |row| row.raw_y(pos.y * s));
        self.layout.hit((pos.x - d) * s, y)
    }

    fn char_at(&self, pos: Pos2) -> Option<usize> {
        if !self.rect.expand(2.0).contains(pos) {
            return None;
        }
        let line = self.line_at_y(pos.y);
        let cs: Vec<Cluster> = self.clusters().into_iter().filter(|c| c.line == line).collect();
        cs.iter()
            .find(|c| pos.x >= c.x && pos.x < c.x + c.advance)
            .or_else(|| {
                // beside the row: the nearest end cluster
                if cs.first().is_some_and(|c| pos.x < c.x) {
                    cs.first()
                } else {
                    cs.last()
                }
            })
            .map(|c| c.byte)
    }

    fn caret_rect(&self, p: LocalPos) -> Rect {
        self.to_pt(self.layout.caret_rect(p))
    }

    fn selection_rects(&self, a: LocalPos, b: LocalPos) -> Vec<Rect> {
        self.layout
            .selection_rects(a, b)
            .into_iter()
            .map(|r| self.to_pt(r))
            .filter(|r| r.width() > 0.0)
            .collect()
    }

    fn source_map(&self) -> Option<&super::SourceMap> {
        self.map.as_deref()
    }

    fn cost(&self) -> usize {
        // glyph runs are built on first paint; before that (cache insertion) count an estimate
        // of what they will hold: one glyph per character, two runs per line
        let estimate = self.layout.text().chars().count() * std::mem::size_of::<markise_text::Glyph>()
            + self.lines.len() * 2 * std::mem::size_of::<GlyphRun>();
        let runs = self.runs.get().map_or(estimate, |runs| {
            runs.iter()
                .map(|r| {
                    std::mem::size_of::<GlyphRun>()
                        + r.glyphs.capacity() * std::mem::size_of::<markise_text::Glyph>()
                        + r.coords.capacity() * std::mem::size_of::<i16>()
                })
                .sum::<usize>()
        });
        self.layout.cost()
            + runs
            + self.paints.len() * std::mem::size_of::<RunPaint>()
            + self.dx.len() * 4
            + self.lines.len() * std::mem::size_of::<markise_text::LineInfo>()
            + self.rows.len() * std::mem::size_of::<Row>()
            + self.input_runs.capacity() * std::mem::size_of::<TextRun>()
            + self.decorations.capacity() * std::mem::size_of::<Decoration>()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use markise_text::Affinity;

    fn heading(s: &str, halign: Align) -> StyledText {
        let mut t = StyledText::single(
            s.to_string(),
            TextStyle::new(32.0, 40.0, FontRole::Heading, Color32::BLACK),
        );
        t.halign = halign;
        t
    }

    fn caret_x(b: &dyn TextBlock, byte: usize, affinity: Affinity) -> f32 {
        b.caret_rect(LocalPos::new(byte, affinity)).min.x
    }

    #[test]
    fn trailing_spaces_of_a_right_aligned_row_move_the_caret() {
        // right alignment: the row ends at the anchor; each trailing space moves the caret right
        // of the previous position relative to the text start (the text shifts left by a space)
        let mut f = crate::testing::parley();
        let mut last: Option<(f32, f32)> = None;
        for n in 0..4 {
            let s = format!("Title{}", " ".repeat(n));
            let b = f.shape(&heading(&s, Align::Max), Some(600.0));
            let start = caret_x(&*b, 0, Affinity::Downstream);
            let end = caret_x(&*b, s.len(), Affinity::Upstream);
            assert!(end <= 0.5, "the row ends at the anchor: {end}");
            if let Some((ps, pe)) = last {
                assert!(end - start > pe - ps + 1.0, "space {n}: caret moves away from the text");
                assert!(start < ps, "space {n}: the text moves left");
            }
            last = Some((start, end));
        }
    }

    #[test]
    fn selection_over_trailing_spaces_of_a_centred_row() {
        // selecting the spaces after a centred heading's text highlights them: a rect of about
        // n space widths right after the text
        let mut f = crate::testing::parley();
        let one = {
            let b = f.shape(&heading("Title ", Align::Center), Some(600.0));
            let r = b.selection_rects(
                LocalPos::new(5, Affinity::Downstream),
                LocalPos::new(6, Affinity::Upstream),
            );
            assert_eq!(r.len(), 1, "{r:?}");
            r[0].width()
        };
        assert!(one > 2.0, "a space is visible when selected: {one}");
        let b = f.shape(&heading("Title   ", Align::Center), Some(600.0));
        let text_end = caret_x(&*b, 5, Affinity::Upstream);
        let r = b.selection_rects(
            LocalPos::new(5, Affinity::Downstream),
            LocalPos::new(8, Affinity::Upstream),
        );
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(
            (r[0].min.x - text_end).abs() < 0.5,
            "starts at the text end: {r:?} vs {text_end}"
        );
        assert!(
            (r[0].width() - 3.0 * one).abs() < 1.0,
            "three spaces wide: {r:?} vs {one}"
        );
    }

    #[test]
    fn trailing_spaces_of_a_centred_row_move_the_caret() {
        // a centred heading with spaces typed after its text (Classic H1): each space moves the
        // caret right
        let mut f = crate::testing::parley();
        let mut last = None;
        for n in 0..4 {
            let s = format!("Title{}", " ".repeat(n));
            let b = f.shape(&heading(&s, Align::Center), Some(600.0));
            let x = caret_x(&*b, s.len(), Affinity::Upstream);
            if let Some(prev) = last {
                assert!(x > prev, "space {n}: {prev} -> {x}");
            }
            last = Some(x);
        }
    }

    /// `plain` + `marked` + `plain`, the middle run styled by `deco`.
    fn decorated(deco: impl Fn(&mut TextStyle)) -> ParleyBlock {
        let base = TextStyle::new(16.0, 24.0, FontRole::Mono, Color32::BLACK);
        let mut marked = base.clone();
        deco(&mut marked);
        let mut t = StyledText::single("one ", base.clone());
        t.append("two", 0.0, marked);
        t.append(" three", 0.0, base);
        crate::testing::parley().layout(&t, None)
    }

    #[test]
    fn run_backgrounds_underlines_and_strikes_are_painted_with_the_block_t9() {
        // Source mode tokens and IME preedits decorate runs of the shaping input; with the
        // epaint galleys gone (ADR 0005 T9) the parley block paints them itself
        let plain = decorated(|_| {});
        assert!(plain.decorations().is_empty());
        let two = plain.ink_spans(&(4..7))[0];
        let bg = decorated(|s| {
            s.background = Color32::YELLOW;
            s.expand_bg = 1.0;
        });
        let [Decoration::Fill { rect, color }] = bg.decorations()[..] else {
            panic!("one fill: {:?}", bg.decorations());
        };
        assert_eq!(color, Color32::YELLOW);
        assert!((rect.min.x - (two.x0 - 1.0)).abs() < 0.01 && (rect.max.x - (two.x1 + 1.0)).abs() < 0.01);
        assert!(
            rect.min.y < two.baseline && rect.max.y > two.baseline,
            "{rect:?} around the baseline"
        );
        let lined = decorated(|s| {
            s.underline = true;
            s.strike = true;
        });
        let lines = lined.decorations();
        let ys: Vec<f32> = lines
            .iter()
            .map(|d| match d {
                Decoration::Line { y, x0, x1, .. } => {
                    assert!((x0 - two.x0).abs() < 0.01 && (x1 - two.x1).abs() < 0.01, "{d:?}");
                    *y
                }
                Decoration::Fill { .. } => panic!("no fill: {d:?}"),
            })
            .collect();
        assert_eq!(ys.len(), 2, "{lines:?}");
        assert!(ys[0] > two.baseline, "underline below the baseline: {ys:?}");
        assert!(
            ys[1] < two.baseline && ys[1] > two.baseline - two.ascent,
            "strike through the glyphs: {ys:?}"
        );
    }

    #[test]
    fn ink_spans_of_a_range_walk_only_its_lines_t9() {
        // a TOC chunk asks for one link's span per entry: the spans come from the lines the
        // range touches and equal what a walk over every cluster gives
        let style = TextStyle::new(16.0, 24.0, FontRole::Body, Color32::BLACK);
        let text = "alpha beta gamma delta epsilon zeta eta theta iota kappa ".repeat(6);
        let b = crate::testing::parley().layout(&StyledText::single(text.clone(), style), Some(160.0));
        assert!(b.line_count() > 4);
        for range in [0..5, 30..90, 120..121, 0..text.len(), text.len()..text.len()] {
            let all: Vec<Cluster> = b.clusters();
            let want: Vec<(usize, f32)> = all
                .iter()
                .filter(|c| range.contains(&c.byte))
                .map(|c| (c.line, c.x))
                .collect();
            let spans = b.ink_spans(&range);
            let rows: std::collections::BTreeSet<usize> = want.iter().map(|w| w.0).collect();
            assert_eq!(spans.len(), rows.len(), "{range:?}: {spans:?}");
            for sp in &spans {
                assert!(want.iter().any(|w| (w.1 - sp.x0).abs() < 0.01), "{range:?}: {sp:?}");
            }
        }
    }

    #[test]
    fn a_formula_strut_is_not_the_paragraphs_line_height_reference_t9_r2() {
        // a paragraph that starts with an inline formula: its 1 pt strut (line height = the
        // formula's room) must not become the factor inline code inherits
        let mut strut = TextStyle::new(1.0, 154.0, FontRole::Body, Color32::BLACK);
        strut.keep_together = true;
        let body = TextStyle::new(16.0, 25.6, FontRole::Body, Color32::BLACK);
        let code = TextStyle::new(14.0, 25.6, FontRole::Mono, Color32::BLACK);
        let mut t = StyledText::single("\u{a0}", strut);
        t.append(" words ", 0.0, body.clone());
        t.append("code", 0.0, code.clone());
        assert_eq!(strut_factor(&t), Some(1.6));
        assert_eq!(line_factor(&code, strut_factor(&t)), Some(1.6));
    }
}
