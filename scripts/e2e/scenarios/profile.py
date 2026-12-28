"""The user's own profile."""

STORED = {"givenName": "Ann", "familyName": "Example", "about": "Gone climbing", "aboutEmoji": "🧗"}


def _open(t):
    t.submit("/profile")
    t.sees("Edit Profile", "Save")


def _save(t):
    t.press("j", "j", "j", "j")
    t.press("Enter")


def _saved(t, **changed):
    """siggy sent `changed` and nothing else, and says so once it is done."""
    t.sees("Profile updated")
    params = t.rpc("request", "updateProfile")[-1]["params"]
    sent = {key: value for key, value in params.items() if key != "account"}
    assert sent == changed, f"updateProfile was sent with {sent}"
    assert t.account_state()["profile"] == {**STORED, **changed}


def edit_profile(t):
    """Changing the given name keeps the rest of the profile."""
    t.account(profile=STORED)
    t.start()
    _open(t)
    t.sees("Ann", "Example", "Gone climbing")
    t.press("Enter")
    t.press("BSpace", "BSpace", "BSpace")
    t.type("Robin")
    t.press("Enter")
    _save(t)
    _saved(t, givenName="Robin")


def clear_profile_field(t):
    """A field emptied on purpose is cleared, and only that one."""
    t.account(profile=STORED)
    t.start()
    _open(t)
    t.sees("Gone climbing")
    t.press("j", "j")
    t.press("x")
    t.sees("(will be cleared)")
    _save(t)
    _saved(t, about="")
    _open(t)
    t.sees("Example", "(empty)")


def edit_profile_before_it_loads(t):
    """The profile arrives while the user types, or not at all."""
    t.account(profile=STORED)
    t.start()
    t.rules({"method": "listContacts", "delay": 2})
    _open(t)
    t.sees("(unchanged)")
    t.press("Enter")
    t.type("Robin")
    t.sees("Gone climbing")
    t.press("Enter")
    t.sees("Robin", "Example")
    _save(t)
    _saved(t, givenName="Robin")

    t.rules({"method": "listContacts", "fail": "internal"})
    _open(t)
    t.sees("own profile")
    t.sees("(unchanged)")
    t.no_longer_sees("(empty)")
    t.press("j", "j")
    t.press("x")
    _save(t)
    t.delivered("updateProfile", about="")
    t.eventually(
        lambda: t.account_state()["profile"] == {**STORED, "givenName": "Robin", "about": ""},
        "only the about text is cleared",
    )


def failed_profile_update(t):
    """A failed update says so and keeps the text for another try."""
    t.account(profile=STORED)
    t.start()
    t.rules({"method": "updateProfile", "fail": "network"})
    _open(t)
    t.sees("Example")
    t.press("j")
    t.press("Enter")
    t.type("son")
    t.press("Enter")
    _save(t)
    t.sees("Profile update failed", "Edit Profile", "Exampleson")
    assert t.account_state()["profile"] == STORED

    t.rules()
    t.press("Enter")
    _saved(t, familyName="Exampleson")


def unsaved_profile_changes(t):
    """Leaving the editor with unsaved changes asks first."""
    t.account(profile=STORED)
    t.start()
    _open(t)
    t.sees("Example")
    t.no_longer_sees("not saved yet")
    t.press("j")
    t.press("Enter")
    t.type("son")
    t.press("Enter")
    t.sees("Exampleson", "not saved yet")
    t.press("Escape")
    t.sees("Save changes?", "Exampleson")
    t.press("j")
    t.no_longer_sees("Save changes?")
    t.sees("Edit Profile", "Exampleson")
    t.press("Escape")
    t.sees("Save changes?")
    t.press("Escape")
    t.no_longer_sees("Edit Profile")
    t.sees("Profile changes discarded")
    assert not t.rpc("request", "updateProfile")

    _open(t)
    t.sees("Example")
    t.no_longer_sees("Exampleson")
    t.press("j")
    t.press("Enter")
    t.type("s")
    t.press("Enter")
    t.press("Escape")
    t.sees("Save changes?")
    t.press("Enter")
    _saved(t, familyName="Examples")
    t.no_longer_sees("Edit Profile")
