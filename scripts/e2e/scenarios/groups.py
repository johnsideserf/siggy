"""Group chats."""

from records import ALICE, BOB, CAROL, CLUB, ME, admin_delete, edit, message, reaction, remote_delete


def group_chat(t):
    """A group works both ways, with and without a known number."""
    t.allow_errors("sendReceipt")  # read_receipt_without_number, #920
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
    t.allow_errors("sendReceipt")  # read_receipt_without_number, #920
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
