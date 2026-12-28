//! How other people's names are shown.
//!
//! People choose their own names, and siggy has words of its own in the same
//! places: "you" for this account and "Unknown sender". A name that reads
//! like one of them is shown with the person's number or short id, and so is
//! a name with nothing to see in it.
//!
//! This is about what the user reads. Whether a message is ours is never
//! decided from a name: see `DisplayMessage::is_outgoing`.

use crate::conversation_store::{OUTGOING_SENDER, UNKNOWN_SENDER, short_name};

/// The name to show for the person `id`, who is called `name`. `None` if
/// there is nothing to see in it.
pub(crate) fn shown_name(name: &str, id: &str) -> Option<String> {
    let visible: String = name.chars().filter(|&c| !is_invisible(c)).collect();
    let visible = visible.trim();
    if visible.is_empty() {
        return None;
    }
    let reads_as = letters(visible);
    if [OUTGOING_SENDER, UNKNOWN_SENDER]
        .iter()
        .any(|word| letters(word) == reads_as)
    {
        return Some(format!("{visible} ({})", short_name(id)));
    }
    Some(name.to_string())
}

/// `name` without what a reader overlooks: case, spaces and punctuation.
fn letters(name: &str) -> String {
    let letters = name.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Characters that take no space or show as blank, though they are no
/// white space: Unicode's Default_Ignorable_Code_Point, the controls and
/// interlinear marks, and the blank braille pattern.
fn is_invisible(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    const ID: &str = "+15551234567";
    const UUID: &str = "abcdef12-3456-7890-abcd-ef1234567890";

    #[rstest]
    #[case("you", ID, Some("you (+1***4567)"))]
    #[case("you", UUID, Some("you (ab***7890)"))]
    #[case("<YOU>", ID, Some("<YOU> (+1***4567)"))]
    #[case("\u{202e}y o u\u{e0020}", ID, Some("y o u (+1***4567)"))]
    #[case("you \u{1f600}", ID, Some("you \u{1f600} (+1***4567)"))]
    #[case("you\u{301}", ID, Some("you\u{301} (+1***4567)"))]
    #[case("unknown sender", ID, Some("unknown sender (+1***4567)"))]
    #[case("", ID, None)]
    #[case(" \u{2800}\u{feff}\n", ID, None)]
    // Any other name stays exactly as it is.
    #[case("you2", ID, Some("you2"))]
    #[case("Young", ID, Some("Young"))]
    #[case("unknown", ID, Some("unknown"))]
    #[case("...", ID, Some("..."))]
    #[case(
        "\u{200f}\u{5e2}\u{5d3}\u{5d9}",
        ID,
        Some("\u{200f}\u{5e2}\u{5d3}\u{5d9}")
    )]
    fn names(#[case] name: &str, #[case] id: &str, #[case] shown: Option<&str>) {
        let once = shown_name(name, id);
        assert_eq!(once.as_deref(), shown);
        // A name that was already treated isn't changed again.
        if let Some(name) = once {
            assert_eq!(shown_name(&name, id), Some(name));
        }
    }
}
