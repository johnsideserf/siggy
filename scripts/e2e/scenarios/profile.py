"""The user's own profile."""


def edit_profile(t):
    """Changing the given name keeps the rest of the profile."""
    t.account(profile={"familyName": "Example", "about": "Gone climbing", "aboutEmoji": "🧗"})
    t.start()
    t.submit("/profile")
    t.sees("Given name", "Save")
    t.press("Enter")
    t.type("Robin")
    t.press("Enter")
    t.press("j", "j", "j", "j")
    t.press("Enter")
    t.delivered("updateProfile", givenName="Robin")
    profile = t.account_state()["profile"]
    assert profile["givenName"] == "Robin"
    t.xfail(917)
    t.eventually(
        lambda: profile["familyName"] == "Example" and profile["about"] == "Gone climbing",
        "the family name and about text are kept",
        timeout=0,
    )
