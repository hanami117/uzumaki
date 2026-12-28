//! The text fields' caret and selection: a coral caret and a soft coral selection, in both
//! themes (Rune's own caret follows the text's colour). Rune blinks the caret itself, at the
//! system's rate, without running the view; it holds still under Reduce Motion.

use rune::{Color, El};

use crate::theme::{PAL, is_light};

/// The selection highlight's base colour: the coral accent of the dark palette, in both themes.
fn selection_base() -> Color {
    rune::color::hex("#ff7a8a").expect("hex")
}

/// The caret and selection colours of the current palette.
pub fn colors() -> (Color, Color) {
    (PAL.accent, selection_base().alpha(if is_light() { 0.32 } else { 0.38 }))
}

/// `field` (a `text_input`) with our caret and selection.
pub fn ink(field: El) -> El {
    let (caret, selection) = colors();
    field.caret(caret, selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Route, State};

    #[test]
    fn the_colours_are_coral() {
        let (caret, sel) = colors();
        assert_eq!(caret, PAL.accent);
        assert!(sel.a > 0.2 && sel.a < 0.5);
        assert_eq!((sel.r, sel.g, sel.b), { let b = selection_base(); (b.r, b.g, b.b) });
    }

    /// Rune wakes the window for the next blink while a field has the keyboard, and not after.
    #[test]
    fn it_blinks_only_while_a_field_has_the_keyboard() {
        let mut s = State::offline();
        s.navigate(Route::Search);
        super::super::search::focus(&mut s);
        let mut rt = crate::ui::test_runtime(s, crate::ui::view, (1360.0, 860.0), rune::Env { system_dark: true, scale: 1.0 });
        rt.window_focus(true);
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.has_focus(), "the search field has the keyboard");
        assert!(rt.wake_deadline().is_some(), "a blink is due");
        rt.update(|_, tx| tx.blur());
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.wake_deadline(), None, "nothing runs without a focused field");
    }
}
