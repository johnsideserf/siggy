"""Group chats."""

from records import ALICE, CAROL, CLUB, edit, message, reaction, remote_delete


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
