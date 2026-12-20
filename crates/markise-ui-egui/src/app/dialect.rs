//! Inline dialect extensions switched in Preferences → Markdown: `==highlight==` (issue #246),
//! `~subscript~` and `^superscript^` (issue #283), `#tags` (ADR 0027). Switching one re-parses
//! the open document in the background; the text and the file are never changed.

use markise_md::ParseOptions;

use super::MarkiseApp;
use crate::themes::ThemeManager;

/// An inline extension with its own setting in `markdown.*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineExtension {
    Highlight,
    Subscript,
    Superscript,
    Tags,
}

impl InlineExtension {
    pub const ALL: [InlineExtension; 4] = [Self::Highlight, Self::Subscript, Self::Superscript, Self::Tags];

    /// What switched (the view's label for the re-parsed document's install).
    fn label(self) -> &'static str {
        match self {
            Self::Highlight => "Highlight",
            Self::Subscript => "Subscript",
            Self::Superscript => "Superscript",
            Self::Tags => "Tags",
        }
    }

    /// Whether `o` parses the extension.
    pub fn parsed_by(self, o: &ParseOptions) -> bool {
        match self {
            Self::Highlight => o.highlight,
            Self::Subscript => o.subscript,
            Self::Superscript => o.superscript,
            Self::Tags => o.tags,
        }
    }

    fn flag(self, o: &mut ParseOptions) -> &mut bool {
        match self {
            Self::Highlight => &mut o.highlight,
            Self::Subscript => &mut o.subscript,
            Self::Superscript => &mut o.superscript,
            Self::Tags => &mut o.tags,
        }
    }

    /// The persisted setting.
    fn setting(self, t: &ThemeManager) -> bool {
        match self {
            Self::Highlight => t.highlight(),
            Self::Subscript => t.subscript(),
            Self::Superscript => t.superscript(),
            Self::Tags => t.tags(),
        }
    }

    fn set_setting(self, t: &mut ThemeManager, on: bool) {
        match self {
            Self::Highlight => t.set_highlight(on),
            Self::Subscript => t.set_subscript(on),
            Self::Superscript => t.set_superscript(on),
            Self::Tags => t.set_tags(on),
        }
    }
}

/// A fingerprint of the inline extensions `o` parses, for the view's layout cache keys
/// ([`markise_layout::View::set_dialect`]): one bit per extension.
pub(super) fn dialect_fingerprint(o: &ParseOptions) -> u64 {
    let bits = InlineExtension::ALL.iter().enumerate();
    bits.fold(0, |acc, (i, e)| acc | ((e.parsed_by(o) as u64) << i))
}

/// Startup: the parse options follow the settings. An extension the startup options leave off
/// stays off whatever its setting says.
pub(super) fn apply_settings(opts: &mut ParseOptions, themes: &ThemeManager) {
    for e in InlineExtension::ALL {
        *e.flag(opts) &= e.setting(themes);
    }
}

impl MarkiseApp {
    /// Whether the inline extension `e` is parsed.
    pub fn inline_extension(&self, e: InlineExtension) -> bool {
        e.parsed_by(&self.parse)
    }

    /// Preferences → Markdown: switches `e` (persisted) and re-parses the open document in the
    /// background; the text is not changed.
    pub fn set_inline_extension(&mut self, e: InlineExtension, on: bool) {
        e.set_setting(&mut self.themes, on);
        self.follow_inline_setting(e);
    }

    /// Per frame: the parse options follow the settings (a settings file changed on disk).
    pub(super) fn follow_inline_settings(&mut self) {
        for e in InlineExtension::ALL {
            self.follow_inline_setting(e);
        }
    }

    /// Brings the parse option of `e` in line with its setting; re-parses when it changed.
    fn follow_inline_setting(&mut self, e: InlineExtension) {
        let allowed = e.parsed_by(&self.vault.inline_allowed);
        let want = allowed && e.setting(&self.themes);
        let flag = e.flag(&mut self.parse);
        if *flag != want {
            *flag = want;
            self.reparse_document(e.label());
        }
    }

    /// Whether `==highlight==` is parsed (setting `markdown.highlight`).
    pub fn highlight(&self) -> bool {
        self.inline_extension(InlineExtension::Highlight)
    }

    /// Preferences → Markdown → Highlight.
    pub fn set_highlight(&mut self, on: bool) {
        self.set_inline_extension(InlineExtension::Highlight, on);
    }

    /// Whether `~subscript~` is parsed (setting `markdown.subscript`).
    pub fn subscript(&self) -> bool {
        self.inline_extension(InlineExtension::Subscript)
    }

    /// Preferences → Markdown → Subscript.
    pub fn set_subscript(&mut self, on: bool) {
        self.set_inline_extension(InlineExtension::Subscript, on);
    }

    /// Whether `^superscript^` is parsed (setting `markdown.superscript`).
    pub fn superscript(&self) -> bool {
        self.inline_extension(InlineExtension::Superscript)
    }

    /// Preferences → Markdown → Superscript.
    pub fn set_superscript(&mut self, on: bool) {
        self.set_inline_extension(InlineExtension::Superscript, on);
    }

    /// Whether `#tags` are parsed (setting `markdown.tags`).
    pub fn tags(&self) -> bool {
        self.inline_extension(InlineExtension::Tags)
    }

    /// Preferences → Markdown → Tags.
    pub fn set_tags(&mut self, on: bool) {
        self.set_inline_extension(InlineExtension::Tags, on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fingerprint_has_one_bit_per_extension() {
        let all = ParseOptions::default();
        assert_eq!(dialect_fingerprint(&all), 0b1111);
        let no_sub = ParseOptions {
            subscript: false,
            ..all.clone()
        };
        assert_eq!(dialect_fingerprint(&no_sub), 0b1101);
        let no_tags = ParseOptions {
            tags: false,
            ..all.clone()
        };
        assert_eq!(dialect_fingerprint(&no_tags), 0b0111);
        let none = ParseOptions {
            highlight: false,
            superscript: false,
            tags: false,
            ..no_sub
        };
        assert_eq!(dialect_fingerprint(&none), 0);
    }
}
