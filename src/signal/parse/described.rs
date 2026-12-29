//! The text siggy shows for content it can only name: shared contacts,
//! payments, what may be seen only once (#922). Both engines use it.

/// Shown instead of anything a view-once message holds.
pub(crate) const VIEW_ONCE: &str = "[View-once message]";

/// What siggy shows of a contact that someone shared. The sender chose it
/// all, and [`contacts`] cleans it.
pub(crate) struct SharedContact<'a> {
    /// Prefix, given, middle and family name and suffix, those it has.
    pub name: Vec<&'a str>,
    pub nickname: Option<&'a str>,
    pub organization: Option<&'a str>,
    /// Phone numbers, then email addresses.
    pub addresses: Vec<&'a str>,
}

impl SharedContact<'_> {
    fn text(&self) -> String {
        let full = self.name.join(" ");
        let name = [
            full.as_str(),
            self.nickname.unwrap_or_default(),
            self.organization.unwrap_or_default(),
        ]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
        let parts = std::iter::once(name).chain(self.addresses.iter().copied());
        let parts: Vec<String> = parts.map(clean).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            "[Contact]".to_string()
        } else {
            format!("[Contact: {}]", parts.join(", "))
        }
    }
}

/// `text` from a sender, on one line and without the brackets that siggy
/// puts around it.
pub(crate) fn clean(text: &str) -> String {
    let text = text.replace(['[', ']'], " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The body of a message that shares `contacts`, `None` if there are none.
pub(crate) fn contacts(contacts: &[SharedContact]) -> Option<String> {
    let described: Vec<String> = contacts.iter().map(SharedContact::text).collect();
    (!described.is_empty()).then(|| described.join("\n"))
}

/// The body of a message that says that a payment was made.
pub(crate) fn payment(note: &str) -> String {
    let note = clean(note);
    if note.is_empty() {
        "[Payment]".to_string()
    } else {
        format!("[Payment: {note}]")
    }
}
