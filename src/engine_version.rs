//! Whether the installed signal-cli is recent enough.
//!
//! signal-cli has to keep up with changes on Signal's servers, so an old one
//! still starts and shows as connected while messages, votes or edits go
//! missing without an error.

/// The oldest signal-cli that isn't warned about. 0.14.5 adapted receiving to
/// a change on Signal's servers. Raise it when a later release does the same,
/// or when siggy starts to rely on something newer.
const OLDEST_GOOD: (u32, u32, u32) = (0, 14, 5);

/// The version in `text`, such as "0.14.10", "signal-cli 0.14.10" or
/// "0.14.6-SNAPSHOT".
fn parse(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .find_map(|word| {
            let number = |part: &str| {
                let end = part.find(|c: char| !c.is_ascii_digit());
                part[..end.unwrap_or(part.len())].parse().ok()
            };
            let mut parts = word.split('.');
            let major = number(parts.next()?)?;
            let minor = number(parts.next()?)?;
            Some((major, minor, parts.next().and_then(number).unwrap_or(0)))
        })
}

/// What to tell the user if `version` is too old. A version that can't be
/// read isn't warned about.
pub(crate) fn warning(version: &str) -> Option<String> {
    let found = parse(version)?;
    let text = |(major, minor, patch)| format!("{major}.{minor}.{patch}");
    (found < OLDEST_GOOD).then(|| {
        format!(
            "signal-cli {} is outdated: update it to {} or newer",
            text(found),
            text(OLDEST_GOOD)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("0.14.0", true)]
    #[case("0.14.4.1", true)]
    #[case("signal-cli 0.13.24", true)]
    #[case("/opt/signal-cli-0.14.10/bin/signal-cli (signal-cli 0.14.0)", true)]
    #[case("0.14.5", false)]
    #[case("0.14.10", false)]
    #[case("0.14.5-SNAPSHOT", false)]
    #[case("0.15", false)]
    #[case("1.0.0", false)]
    #[case("", false)]
    #[case("signal-cli", false)]
    #[case("unknown build", false)]
    fn only_old_versions_are_warned_about(#[case] version: &str, #[case] old: bool) {
        assert_eq!(warning(version).is_some(), old);
    }

    #[test]
    fn the_warning_names_both_versions() {
        let text = warning("0.14.0").unwrap();
        assert!(text.contains("0.14.0") && text.contains("0.14.5"), "{text}");
    }
}
