//! ADR 0005 T4: theme fonts on the parley path. The theme importer's `@font-face` rules reach
//! the `markise-text` font store ([`theme_fonts`]) and the parley shaper uses them per CSS face
//! matching; the built-in themes render with their `@font-face` files when the files are present.
//!
//! The font files are synthetic (`markise_text::testing`), written into a temporary theme folder,
//! so the tests run the same on every platform.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use markise_layout::block::{NoImages, Prim};
use markise_layout::testing;
use markise_layout::text::theme_fonts::{load_theme_faces, same_family};
use markise_layout::text::{ParleyBlock, ParleyFontPlan, PlanEntry, StyledText, TextShaper, TextStyle};
use markise_layout::{FontRole, ParleyShaper};
use markise_text::testing::TestFont;
use markise_theme::builtin::BUILTIN_THEMES;
use markise_theme::{FontSource, ImportOptions, Theme, import_theme_file};

/// A face covering printable ASCII with a recognisable advance.
fn ascii_font(name: &str, weight: u16, advance: u16) -> Vec<u8> {
    TestFont::new(name)
        .style(weight, false)
        .with_range(' ', '~', advance)
        .build()
}

/// The `@font-face` families of `stack` that have a loaded face, in CSS order (the part of a
/// plan the theme worker adds installed families to; none are installed here).
fn theme_entries(stack: &[String], plan: &ParleyFontPlan) -> Vec<PlanEntry> {
    stack
        .iter()
        .filter(|name| plan.has_theme_family(name))
        .map(|name| PlanEntry::Theme(name.trim().to_owned()))
        .collect()
}

/// The parley font plan of an imported theme: its faces loaded, its stacks as theme entries.
fn plan_of(theme: &Theme) -> (ParleyFontPlan, Vec<String>) {
    let (faces, errors) = load_theme_faces(&theme.fonts.faces, None);
    let mut plan = ParleyFontPlan {
        faces,
        ..ParleyFontPlan::default()
    };
    plan.body = theme_entries(&theme.fonts.body, &plan);
    if !theme.fonts.heading.is_empty() {
        plan.heading = Some(theme_entries(&theme.fonts.heading, &plan));
    }
    plan.mono = theme_entries(&theme.fonts.mono, &plan);
    (plan, errors)
}

fn shaper(plan: &ParleyFontPlan) -> ParleyShaper {
    ParleyShaper::with_fonts(&testing::font_definitions(), plan)
}

/// Blob ids of the glyph runs of `text` shaped in `role`.
fn run_fonts(shaper: &mut ParleyShaper, role: FontRole, text: &str) -> Vec<(u64, bool)> {
    let style = TextStyle::new(16.0, 24.0, role, epaint::Color32::BLACK);
    let block = shaper.shape(&StyledText::single(text, style), None);
    let block = block.as_any().downcast_ref::<ParleyBlock>().expect("parley block");
    block.glyph_runs().iter().map(|r| (r.font.id(), r.embolden)).collect()
}

/// Blob ids of the loaded faces of `family`.
fn family_blobs(plan: &ParleyFontPlan, family: &str) -> HashSet<u64> {
    plan.faces
        .iter()
        .filter(|f| same_family(&f.rule().family, family))
        .map(|f| f.blob_id())
        .collect()
}

fn write_theme(dir: &Path, css: &str) -> Theme {
    let path = dir.join("t.css");
    std::fs::write(&path, css).unwrap();
    let r = import_theme_file(&path, &ImportOptions::default()).expect("imports");
    r.variant(false).clone()
}

#[test]
fn imported_font_faces_drive_body_bold_and_mono_runs_t4() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("fonts")).unwrap();
    std::fs::write(dir.path().join("fonts/r.ttf"), ascii_font("R", 400, 500)).unwrap();
    std::fs::write(dir.path().join("fonts/b.ttf"), ascii_font("B", 700, 600)).unwrap();
    std::fs::write(dir.path().join("fonts/m.ttf"), ascii_font("M", 400, 600)).unwrap();
    let theme = write_theme(
        dir.path(),
        "@font-face { font-family: Prose; src: url(fonts/r.ttf); }\n\
         @font-face { font-family: Prose; src: url(fonts/b.ttf); font-weight: bold; }\n\
         @font-face { font-family: 'Code Face'; src: local('No Such Face'), url(fonts/m.ttf); }\n\
         body { font-family: Prose, serif; }\n\
         code { font-family: 'Code Face', monospace; }\n",
    );
    let (plan, errors) = plan_of(&theme);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(plan.faces.len(), 3);
    assert_eq!(plan.body, vec![PlanEntry::Theme("Prose".into())]);
    let mut s = shaper(&plan);
    let (regular, bold) = (plan.faces[0].blob_id(), plan.faces[1].blob_id());
    assert_eq!(run_fonts(&mut s, FontRole::Body, "Keeper 42"), vec![(regular, false)]);
    // a real bold face: chosen by CSS matching, no synthesis
    assert_eq!(run_fonts(&mut s, FontRole::Bold, "Keeper 42"), vec![(bold, false)]);
    let mono = family_blobs(&plan, "Code Face");
    let runs = run_fonts(&mut s, FontRole::Mono, "let x = 1;");
    assert!(runs.iter().all(|(id, _)| mono.contains(id)), "{runs:?}");
    // a bold request on a family with only a regular face is synthesised (CSS), not ignored
    let runs = run_fonts(&mut s, FontRole::MonoBold, "let x = 1;");
    assert!(runs.iter().all(|(id, bold)| mono.contains(id) && *bold), "{runs:?}");
}

#[test]
fn missing_or_escaping_font_files_are_reported_and_fall_back_t4() {
    let outer = tempfile::tempdir().unwrap();
    std::fs::write(outer.path().join("out.ttf"), ascii_font("Out", 400, 500)).unwrap();
    let dir = outer.path().join("theme");
    std::fs::create_dir(&dir).unwrap();
    let theme = write_theme(
        &dir,
        "@font-face { font-family: Gone; src: url(gone.woff2); }\n\
         @font-face { font-family: Out; src: url(../out.ttf); }\n\
         body { font-family: Gone, Out, sans-serif; }\n",
    );
    let (plan, errors) = plan_of(&theme);
    assert!(plan.faces.is_empty(), "{:?}", plan.faces);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(errors[1].contains("OutsideRoot"), "TI-9: {errors:?}");
    // the epaint chain's faces draw the text: no theme face, no missing glyphs
    let mut s = shaper(&plan);
    let block = s.shape(
        &StyledText::single(
            "Keeper",
            TextStyle::new(16.0, 24.0, FontRole::Body, epaint::Color32::BLACK),
        ),
        None,
    );
    assert!(!s.lacks_glyphs(&*block));
}

/// Writes a synthetic face at every `@font-face` file source of `theme` that is missing.
fn supply_missing_font_files(theme: &Theme) -> usize {
    let mut n = 0;
    for face in &theme.fonts.faces {
        for src in &face.sources {
            if let FontSource::File {
                path, exists: false, ..
            } = src
            {
                let weight = face.weight.0;
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, ascii_font(&face.family, weight, 500 + n as u16)).unwrap();
                n += 1;
            }
        }
    }
    n
}

/// Copies the embedded files of a built-in theme into `dir`.
fn write_builtin(dir: &Path, files: &[markise_theme::builtin::BuiltinFile]) {
    for f in files {
        let p = dir.join(f.path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, f.bytes).unwrap();
    }
}

/// The first `@font-face` family of a stack, if the stack has one.
fn first_theme_family(stack: &[PlanEntry]) -> Option<&str> {
    stack.iter().find_map(|e| match e {
        PlanEntry::Theme(name) => Some(name.as_str()),
        PlanEntry::Installed(_) => None,
    })
}

/// The gate of T4 (ADR 0005 §5): every built-in theme, light and dark, renders with its
/// `@font-face` files when they are present.
#[test]
fn builtin_themes_render_with_their_font_face_files_when_present_t4() {
    for t in BUILTIN_THEMES {
        let dir = tempfile::tempdir().unwrap();
        write_builtin(dir.path(), t.files);
        for css in [t.light, t.dark] {
            let path = dir.path().join(css);
            let theme = import_theme_file(&path, &ImportOptions::default())
                .unwrap()
                .variant(false)
                .clone();
            supply_missing_font_files(&theme);
            let theme = import_theme_file(&path, &ImportOptions::default())
                .unwrap()
                .variant(false)
                .clone();
            let (plan, errors) = plan_of(&theme);
            assert!(errors.is_empty(), "{} {css}: {errors:?}", t.id);
            assert!(!plan.faces.is_empty(), "{} {css}: no @font-face face loaded", t.id);
            check_roles(t.id, &plan);
            check_document(t.id, &theme, &plan);
        }
    }
}

/// Text of each role whose stack names a loaded `@font-face` family is drawn with that family.
fn check_roles(id: &str, plan: &ParleyFontPlan) {
    let mut s = shaper(plan);
    let heading = plan.heading.as_deref().unwrap_or(&plan.body);
    let mut checked = Vec::new();
    for (role, stack) in [
        (FontRole::Body, &plan.body[..]),
        (FontRole::Bold, &plan.body[..]),
        (FontRole::Heading, heading),
        (FontRole::Mono, &plan.mono[..]),
    ] {
        let Some(family) = first_theme_family(stack) else {
            continue;
        };
        let blobs = family_blobs(plan, family);
        let runs = run_fonts(&mut s, role, "Lighthouse 1890");
        assert!(
            runs.iter().all(|(blob, _)| blobs.contains(blob)),
            "{id}: {role:?} text not drawn with {family}: {runs:?}"
        );
        checked.push((role, family.to_owned()));
    }
    eprintln!("{id}: {checked:?}");
    assert!(!checked.is_empty(), "{id}: no stack names a loaded @font-face family");
}

/// A whole document laid out with the theme: theme faces draw it, no glyph is missing.
fn check_document(id: &str, theme: &Theme, plan: &ParleyFontPlan) {
    let doc = "# Lighthouse\n\nA keeper with **strong** words and `inline code`.\n";
    let shown = testing::Shown::full(Arc::new(markise_md::parse(doc)));
    let mut view = shown.view(theme.clone(), 420.0, 1.0);
    let mut s = shaper(plan);
    let theme_blobs: HashSet<u64> = plan.faces.iter().map(|f| f.blob_id()).collect();
    let mut used = 0;
    for i in 0..view.len() {
        let layout = view.layout(i, &mut s, &NoImages);
        for prim in &layout.prims {
            let Prim::Text { text, .. } = prim else { continue };
            assert!(!s.lacks_glyphs(&**text), "{id}: missing glyphs in {:?}", text.text());
            let block = text.as_any().downcast_ref::<ParleyBlock>().expect("parley block");
            used += block
                .glyph_runs()
                .iter()
                .filter(|r| theme_blobs.contains(&r.font.id()))
                .count();
        }
    }
    assert!(used > 0, "{id}: no text drawn with a theme face");
}

/// A paragraph with inline code (body 16 pt, line height 1.6, code 14 pt).
fn mixed_paragraph() -> (StyledText, StyledText) {
    let color = epaint::Color32::BLACK;
    let body = TextStyle::new(16.0, 25.6, FontRole::Body, color);
    let code = TextStyle::new(14.0, 25.6, FontRole::Mono, color);
    let mut mixed = StyledText::single("A keeper with ", body.clone());
    mixed.append("inline code", 0.0, code);
    mixed.append(" in a row.", 0.0, body.clone());
    (mixed, StyledText::single("A keeper with a plain row.", body))
}

/// ADR 0005 T4 row-height decision: CSS inherits a unitless `line-height` as a number, so
/// inline code gets the paragraph's factor times its own size and its line box fits inside the
/// paragraph's row. A row with inline code is as tall as a plain row, on both backends and at
/// 1× and 2× (T3 measured up to a point more on parley).
#[test]
fn inline_code_does_not_grow_the_row_t4() {
    let (mixed, plain) = mixed_paragraph();
    for ppp in [1.0, 2.0] {
        let mut p = testing::parley();
        p.set_scale(ppp);
        let mut fonts = testing::fonts();
        let mut e = fonts.with_pixels_per_point(ppp);
        for (name, s) in [("parley", &mut p as &mut dyn TextShaper), ("epaint", &mut e)] {
            let mixed_h = s.shape(&mixed, None).first_line_height().unwrap();
            let plain_h = s.shape(&plain, None).first_line_height().unwrap();
            assert_eq!(mixed_h, plain_h, "{name} at {ppp}×");
        }
        let parley_h = p.shape(&mixed, None).first_line_height().unwrap();
        let epaint_h = e.shape(&mixed, None).first_line_height().unwrap();
        assert!(
            (parley_h - epaint_h).abs() <= 1.0 / ppp,
            "{parley_h} vs {epaint_h} at {ppp}×"
        );
    }
}

/// Codex P2 on #276: non-ASCII text stays in the theme's `@font-face` font. The epaint
/// fallback resolver used to replace the whole stack for any non-ASCII paragraph (`é`, a curly
/// quote); now it only serves characters the theme's stack cannot draw.
#[test]
fn non_ascii_text_keeps_the_theme_font_t4() {
    let dir = tempfile::tempdir().unwrap();
    let latin1 = TestFont::new("L1")
        .with_range(' ', '\u{FF}', 500)
        .with_chars("‘’“”–—", 500)
        .build();
    std::fs::write(dir.path().join("l1.ttf"), latin1).unwrap();
    let theme = write_theme(
        dir.path(),
        "@font-face { font-family: Prose; src: url(l1.ttf); }\n\
         body { font-family: Prose, serif; }\n",
    );
    let (plan, errors) = plan_of(&theme);
    assert!(errors.is_empty(), "{errors:?}");
    let prose = plan.faces[0].blob_id();
    let mut s = shaper(&plan);
    for role in [FontRole::Body, FontRole::Bold] {
        let runs = run_fonts(&mut s, role, "Café “naïve” — déjà vu");
        assert!(runs.iter().all(|(id, _)| *id == prose), "{role:?}: {runs:?}");
    }
    // a character the theme font lacks falls back for that cluster only
    let style = TextStyle::new(16.0, 24.0, FontRole::Body, epaint::Color32::BLACK);
    let block = s.shape(&StyledText::single("Café Жук", style), None);
    let block = block.as_any().downcast_ref::<ParleyBlock>().unwrap();
    let text = block.layout().text().to_owned();
    for run in block.glyph_runs() {
        let s = &text[run.text_range.clone()];
        let theme = run.font.id() == prose;
        assert_eq!(theme, !s.contains('Ж'), "run {s:?} theme face {theme}");
    }
    assert!(!block.has_notdef());
}
