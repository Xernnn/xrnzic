//! The xrn apps' own look for text: words in MiSans, and a figure that stands alone (a time, a
//! count) in the handwritten numbers' font. The default theme names MiSans (`theme.css`); a preset
//! or a font picked in Settings is drawn as it always was, figures too.
//!
//! MiSans is Xiaomi's, and its licence allows no changed copy: the files are as they come, never
//! subset, renamed or merged by `native/fonts.py`. Its Bold is left out because it draws "@" as
//! "&"; Semibold stands for every heavier weight.

use std::borrow::Cow;

use gpui::SharedString;

/// MiSans by the name its files carry.
pub const WORDS: &str = "MiSans Latin";
/// The numbers' font: 0 to 9 and the marks that go with them, no letters.
pub const FIGURES: &str = "xrn Hand";

pub const STRONG: &[u8] = include_bytes!("../assets/fonts/MiSansLatin-Semibold.ttf");
const REGULAR: &[u8] = include_bytes!("../assets/fonts/MiSansLatin-Regular.ttf");
const MEDIUM: &[u8] = include_bytes!("../assets/fonts/MiSansLatin-Medium.ttf");
const HAND: &[u8] = include_bytes!("../assets/fonts/xrnHand.ttf");

/// The faces `theme::load_fonts` adds beside `STRONG`.
pub fn faces() -> impl Iterator<Item = Cow<'static, [u8]>> {
    [REGULAR, MEDIUM, HAND].into_iter().map(Cow::Borrowed)
}

/// The family for a figure that stands alone in text drawn in `family`. Digits inside a title stay
/// with the title's words.
pub fn figures(family: SharedString) -> SharedString {
    if family == WORDS {
        FIGURES.into()
    } else {
        family
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draws(face: &[u8], text: &str) -> bool {
        let face = ttf_parser::Face::parse(face, 0).unwrap();
        text.chars().all(|c| face.glyph_index(c).is_some())
    }

    #[test]
    fn figures_are_handwritten_beside_misans_only() {
        assert_eq!(figures(WORDS.into()), FIGURES);
        assert_eq!(figures("Outfit".into()), "Outfit");
    }

    #[test]
    fn the_files_draw_what_they_are_for() {
        assert!(draws(HAND, "0123456789:.,-"));
        assert!(!draws(HAND, "m"));
        for face in [REGULAR, MEDIUM, STRONG] {
            assert!(draws(face, "Đừng Làm Trái Tim Anh Đau, Песня, 12:30"));
            let face = ttf_parser::Face::parse(face, 0).unwrap();
            assert_ne!(face.glyph_index('@'), face.glyph_index('&'));
        }
    }

    /// The presets' own faces are untouched, and the default's is one Settings can list.
    #[test]
    fn the_default_theme_is_drawn_in_misans() {
        assert_eq!(crate::theme::preset_faces("default"), (Some(WORDS), Some(WORDS)));
        assert_eq!(crate::theme::preset_faces("neon"), (Some("Outfit"), Some("Outfit")));
        assert!(crate::theme::bundled_faces().any(|f| f == WORDS));
    }

    /// Through the text layer the app draws with.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_text_layer_picks_the_right_file() {
        use gpui::{font, px, Font, FontRun, FontWeight};
        let text = gpui_platform::current_platform(true).text_system();
        text.add_fonts(faces().chain([Cow::Borrowed(STRONG)]).collect()).unwrap();

        // Each weight its own file: Regular came out as Medium by the numbers in the files.
        let width = |weight| {
            let font_id = text.font_id(&Font { weight, ..font(WORDS) }).unwrap();
            let title = "Đừng Làm Trái Tim Anh Đau";
            let line = text.layout_line(title, px(40.), &[FontRun { len: title.len(), font_id }]);
            assert_eq!(line.runs.len(), 1, "a letter of a Vietnamese title fell back");
            assert!(line.runs[0].glyphs.iter().all(|g| g.id.0 != 0));
            line.width
        };
        let normal = width(FontWeight::NORMAL);
        let medium = width(FontWeight::MEDIUM);
        assert!(normal != medium && medium != width(FontWeight::SEMIBOLD));
        assert_eq!(width(FontWeight::SEMIBOLD), width(FontWeight::BOLD));

        let hand = text.font_id(&font(FIGURES)).unwrap();
        let line = text.layout_line("1:23:45", px(12.), &[FontRun { len: 7, font_id: hand }]);
        assert_eq!(line.runs.len(), 1);
        assert_eq!(line.runs[0].font_id, hand);
    }
}
