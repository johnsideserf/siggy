"""Group chats."""

from records import ALICE, BOB, CAROL, CLUB, ME, Group, Person, admin_delete, edit, message, quote, reaction, remote_delete


def group_chat(t):
    """A group works both ways, with and without a known number."""
    t.start()
    t.open_chat(CLUB)
    t.receive(message(ALICE, t.timestamp(), "who's in?", CLUB), message(CAROL, t.timestamp(), "me!", CLUB))
    t.sees_line("<Alice>", "who's in?")
    t.sees_line("<Carol>", "me!")
    t.submit("me too")
    result = t.delivered("send", groupId=CLUB.id, message="me too")
    assert len(result["results"]) == 3, "one result per other member"
    t.sees_line("○", "<you>", "me too")
    rows = [("Alice", "who's in?"), ("Carol", "me!"), ("you", "me too")]
    t.stored(rows, "SELECT sender, body FROM messages WHERE conversation_id = ? ORDER BY timestamp_ms", CLUB.id)


def group_message_changes(t):
    """Edits, reactions and deletes in a group apply to the right message."""
    t.start()
    t.open_chat(CLUB)
    first, second = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, first, "meet at six", CLUB), message(ALICE, second, "oops", CLUB))
    t.sees("meet at six", "oops")
    t.receive(
        edit(ALICE, t.timestamp(), first, "meet at seven", CLUB),
        message(CAROL, t.timestamp(), group=CLUB, **reaction("👍", ALICE, first)),
        message(ALICE, t.timestamp(), group=CLUB, **remote_delete(second)),
    )
    t.sees_line("<Alice>", "(edited)", "meet at seven")
    t.sees_line("👍", "1")
    t.sees_line("[deleted]")
    t.no_longer_sees("oops")


def admin_deletes(t):
    """A message a group admin removes disappears, whoever wrote it."""
    t.start()
    t.open_chat(CLUB)
    t.submit("my bad joke")
    mine = t.delivered("send", groupId=CLUB.id, message="my bad joke")["timestamp"]
    t.sees_line("○", "my bad joke")
    bobs, carols, kept, early = (t.timestamp() for _ in range(4))
    t.receive(
        message(BOB, bobs, "bob's advert", CLUB),
        message(CAROL, carols, "carol's advert", CLUB),
        message(BOB, kept, "see you at six", CLUB),
    )
    t.sees("bob's advert", "carol's advert", "see you at six")
    t.receive(
        message(ALICE, t.timestamp(), group=CLUB, **admin_delete(ME, mine)),
        message(ALICE, t.timestamp(), group=CLUB, **admin_delete(BOB, bobs)),
        message(ALICE, t.timestamp(), group=CLUB, **admin_delete(CAROL, carols)),
        # Names the wrong author, so nothing goes.
        message(ALICE, t.timestamp(), group=CLUB, **admin_delete(CAROL, kept)),
        # Overtakes the message it removes.
        message(ALICE, t.timestamp(), group=CLUB, **admin_delete(BOB, early)),
        message(BOB, early, "one more advert", CLUB),
    )
    deleted = "SELECT is_deleted FROM messages WHERE timestamp_ms = ?"
    for timestamp in (mine, bobs, carols, early):
        t.stored([(1,)], deleted, timestamp)
    t.stored([(0,)], deleted, kept)
    for text in ("my bad joke", "bob's advert", "carol's advert", "one more advert"):
        t.no_longer_sees(text)
    t.restart()
    t.open_chat(CLUB)
    t.sees("see you at six", "[deleted]")
    t.no_longer_sees("bob's advert")


def react_in_group(t):
    """A reaction in a group goes to the group and names the author."""
    t.start()
    t.open_chat(CLUB)
    received = t.timestamp()
    t.receive(message(ALICE, received, "photo day", CLUB))
    t.sees("photo day")
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.press("1")
    t.delivered("sendReaction", groupId=CLUB.id, targetAuthor=ALICE.number, targetTimestamp=received)
    t.sees_line("👍", "1")


def group_timer_from_the_group(t):
    """A group's timer is the group's, whatever a member's message has."""
    timer = "SELECT expiration_timer FROM conversations WHERE id = ?"
    t.start()
    t.open_chat(CLUB)
    t.group_changes(CLUB, by=ALICE, expiration=3600)
    t.sees("Group updated")
    t.stored([(3600,)], timer, CLUB.id)
    t.receive(message(CAROL, t.timestamp(), "short", CLUB, expiresInSeconds=600))
    t.receive(message(ALICE, t.timestamp(), "forever", CLUB))
    t.catch_up(CLUB)
    expires = "SELECT body, expires_in_seconds FROM messages WHERE body IN ('short', 'forever') ORDER BY timestamp_ms"
    t.stored([("short", 600), ("forever", 0)], expires)
    t.stored([(3600,)], timer, CLUB.id)
    t.submit("from me")
    t.delivered("send", message="from me")
    t.stored([(3600,)], "SELECT expires_in_seconds FROM messages WHERE body = 'from me'")
    t.restart()
    t.stored([(3600,)], timer, CLUB.id)


def our_own_group_timer(t):
    """A timer set here stays, and a member can change it again."""
    timer = "SELECT expiration_timer FROM conversations WHERE id = ?"
    t.start()
    t.open_chat(CLUB)
    t.submit("/disappearing 5m")
    t.delivered("updateGroup", groupId=CLUB.id, expiration=300)
    t.stored([(300,)], timer, CLUB.id)
    t.catch_up(CLUB)
    t.stored([(300,)], timer, CLUB.id)
    t.group_changes(CLUB, by=ALICE, expiration=0)
    t.stored([(0,)], timer, CLUB.id)


def a_member_called_you(t):
    """Someone called "You" is shown with their number, and is not us."""
    yu = Person("You", "+12025550110", "00000000-0000-4000-8000-000000000110")
    club = Group(CLUB.id, "Book Club", (ME, ALICE, yu))
    shown = "You (+1***0110)"
    rows = "SELECT sender, sender_id, status FROM messages WHERE body = ?"
    t.account(contacts=(ALICE, yu), groups=(club,))
    t.start()
    t.open_chat(ALICE)
    received = t.timestamp()
    t.receive(message(yu, received, "chapter two", club))
    t.stored([(shown, yu.number, 0)], rows, "chapter two")
    t.sees_line("Book Club", "1")  # unread, in the sidebar
    t.open_chat(club)
    t.sees_line(f"<{shown}>", "chapter two")
    t.receive(message(yu, t.timestamp(), group=club, **reaction("🎉", yu, received)))
    t.sees_line("🎉", "1")
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.press("1")
    t.delivered("sendReaction", groupId=club.id, targetAuthor=yu.number, targetTimestamp=received)
    reactions = "SELECT sender, emoji FROM reactions ORDER BY sender"
    t.stored([(yu.number, "🎉"), ("you", "👍")], reactions)
    t.sees_line("🎉", "1", "👍", "1")
    t.press("q")
    t.no_longer_sees("Press i to type")
    t.submit("nearly done")
    t.delivered("send", message="nearly done", quoteAuthor=yu.number, quoteMessage="chapter two")
    t.sees_line(f"<{shown}>", "chapter two")
    t.sees_line("○", "<you>", "nearly done")
    # The same message again, as after a lost connection.
    t.receive(message(yu, received, "chapter two", club))
    t.catch_up(club)
    t.stored([(shown, yu.number, 0)], rows, "chapter two")
    t.restart()
    t.open_chat(club)
    t.sees_line(f"<{shown}>", "chapter two")
    t.sees_line("○", "<you>", "nearly done")


def create_and_rename_a_group(t):
    """A new group shows up with its name, and so does a new name."""
    name = "SELECT name FROM conversations WHERE is_group = 1 ORDER BY name"
    t.start()
    t.open_chat(ALICE)
    t.submit("/group")
    t.sees("Create group")
    t.press("c")
    t.type("Book Club")
    t.press("Enter")
    t.delivered("updateGroup", name="Book Club")
    t.sees("#Book Club")
    t.open_chat(CLUB)
    t.submit("/group")
    t.sees("Rename")
    t.press("n")
    t.sees("Climbing Club")
    t.type(" 2")
    t.press("Enter")
    t.delivered("updateGroup", groupId=CLUB.id, name="Climbing Club 2")
    t.sees("╭ #Climbing Club 2")
    t.stored([("Book Club",), ("Climbing Club 2",)], name)
    # siggy asks for the group list after each change.
    t.eventually(lambda: len(t.rpc("reply", "listGroups")) >= 3, "a group list after the rename")
    t.catch_up(Group(CLUB.id, "Climbing Club 2", CLUB.members))
    t.stored([("Book Club",), ("Climbing Club 2",)], name)


def leave_group(t):
    """Leaving a group from its menu leaves it on the server."""
    t.start()
    t.open_chat(CLUB)
    t.submit("/group")
    t.sees("Leave")
    t.press("l")
    t.sees("Leave #Climbing Club?")
    t.press("y")
    t.delivered("quitGroup", groupId=CLUB.id)
    assert not t.account_state()["groups"][CLUB.id]["is_member"]
    t.no_longer_sees("#Climbing Club")
    # signal-cli still lists it. That doesn't bring the chat back.
    lists = len(t.rpc("reply", "listGroups"))
    t.open_chat(ALICE)
    t.submit("/group")
    t.sees("Create group")
    t.press("c")
    t.type("Book Club")
    t.press("Enter")
    t.eventually(lambda: len(t.rpc("reply", "listGroups")) > lists, "a new group list")
    t.sees("#Book Club")
    t.catch_up(ALICE)
    assert "#Climbing Club" not in t.pane(), "the chat we left stays closed"
    t.restart()
    t.sees("Alice")
    assert "#Climbing Club" not in t.pane(), "also after a restart (#924)"


def rejoin_a_group(t):
    """A group left in siggy is back for good once we are in it again."""
    archived = "SELECT archived FROM conversations WHERE id = ?"
    t.start()
    t.receive(message(ALICE, t.timestamp(), "see you up there", CLUB))
    t.open_chat(CLUB)
    t.submit("/group")
    t.sees("Leave")
    t.press("l")
    t.sees("Leave #Climbing Club?")
    t.press("y")
    t.delivered("quitGroup", groupId=CLUB.id)
    t.no_longer_sees("#Climbing Club")
    t.stored([(1,)], archived, CLUB.id)
    t.group_changes(CLUB, by=ALICE, is_member=True)
    t.receive(message(ALICE, t.timestamp(), "welcome back", CLUB))
    t.sees("#Climbing Club")
    t.stored([(0,)], archived, CLUB.id)
    t.restart()
    t.sees("#Climbing Club")
    t.open_chat(CLUB)
    t.sees("see you up there", "welcome back")


def leave_group_on_the_phone(t):
    """A group left elsewhere goes to the archive, with its messages (#924)."""
    archived = "SELECT archived FROM conversations WHERE id = ?"
    t.start()
    t.receive(message(ALICE, t.timestamp(), "see you up there", CLUB))
    t.stored([("see you up there",)], "SELECT body FROM messages")
    t.sees("#Climbing Club")
    t.group_changes(CLUB, by=ALICE, is_member=False)
    t.stored([(1,)], archived, CLUB.id)
    t.stored([(1,)], "SELECT COUNT(*) FROM messages WHERE body = 'see you up there'")
    t.restart()
    t.stored([(1,)], archived, CLUB.id)


def member_without_number(t):
    """Someone known only by uuid is a group member like any other (#920)."""
    t.start()
    t.open_chat(CLUB)
    t.submit("/group")
    t.sees("Members")
    t.press("Enter")
    t.sees("Alice", "Bob", "Carol")
    t.close("Bob")
    t.close("Members")

    # A mention names her.
    t.type("ask @Car")
    t.sees("Carol")
    t.press("Tab")
    t.press("Enter")
    t.requested("send", groupId=CLUB.id)
    [mention] = t.rpc("request", "send")[-1]["params"]["mention"]
    assert mention.endswith(CAROL.uuid), mention

    # What is typed isn't looked for in her uuid, which nobody sees.
    t.submit("/group")
    t.sees("Members")
    t.press("r")
    t.sees("Remove")
    t.type("0")
    t.sees("Alice")
    t.no_longer_sees("  Carol")
    t.close("Remove Member")
    t.close("Members")

    # So does a quote of her message.
    asked = t.timestamp()
    t.receive(message(CAROL, asked, "who has the rope?", CLUB))
    t.receive(message(ALICE, t.timestamp(), "I do", CLUB, **quote(CAROL, asked, "who has the rope?")))
    t.sees_line("Carol", "who has the rope?")
    t.stored([(CAROL.uuid,)], "SELECT quote_author FROM messages WHERE body = 'I do'")


def remove_a_member(t):
    """Nobody is removed before the question is answered."""
    t.start()
    t.open_chat(CLUB)
    t.submit("/group")
    t.sees("Members")
    t.press("r")
    t.sees("Remove Member", "Carol", "Bob")
    t.type("Car")
    t.no_longer_sees(f"  {BOB.name}  ")
    t.press("Enter")
    t.sees("Remove Carol?", "(y)es / (n)o")
    t.press("n")
    t.no_longer_sees("Remove Carol?")
    t.sees("Remove Member [Car]")
    assert not t.rpc("request", "updateGroup")

    t.press("Enter")
    t.sees("Remove Carol?")
    t.press("y")
    t.delivered("updateGroup", groupId=CLUB.id, removeMembers=[CAROL.uuid])
    t.sees("Removed Carol")


def verify_without_number(t):
    """The safety number of someone known only by uuid can be verified."""
    t.start()
    t.open_chat(CAROL)
    t.submit("/verify")
    t.sees("Carol", "Unverified", "10300")
    t.press("v")
    t.sees("press v to confirm")
    t.press("v")
    t.delivered("trust", recipient=CAROL.uuid)
    t.close("10300")
    t.submit("/verify")
    t.sees("Verified")
    t.no_longer_sees("Unverified")
