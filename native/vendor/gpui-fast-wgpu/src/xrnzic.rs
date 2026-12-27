//! What xrnzic's own fonts need of this layer. The rest of the change is a call or a name in
//! `cosmic_text_system.rs`, marked `XRNZIC`.

use std::borrow::Cow;

use gpui::{Font, FontWeight};

/// The numbers' font. It draws figures and nothing else, so it has no `m`, which a font needs here
/// to be asked for by name.
pub(crate) const HAND: &str = "xrnHand-Regular";

/// `font` with the weight MiSans files the asked one under. Its files say 330 for Regular, 380 for
/// Medium and 520 for Semibold, so 400 came out as Medium.
pub(crate) fn weighed(font: &Font) -> Cow<'_, Font> {
    if font.family != "MiSans Latin" {
        return Cow::Borrowed(font);
    }
    let weight = match font.weight.0 {
        w if w < 450. => 330.,
        w if w < 550. => 380.,
        _ => 520.,
    };
    Cow::Owned(Font { weight: FontWeight(weight), ..font.clone() })
}
