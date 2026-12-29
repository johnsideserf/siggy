"""What the user does on their phone reaches siggy as sync messages."""

from records import ALICE, BOB, CAROL, CLUB, ME, call, message, phone_edited, phone_read, phone_sent, reaction

# Messages a chat has beyond its read marker.
UNREAD = """
    SELECT count(*) FROM messages WHERE conversation_id = ? AND rowid >
        coalesce((SELECT last_read_rowid FROM read_markers WHERE conversation_id = ?), 0)
"""


def sent_from_phone(t):
    """Messages sent from the phone appear in the right chat."""
    t.start()
    t.receive(phone_sent(ALICE, t.timestamp(), "on my way"), phone_sent(CLUB, t.timestamp(), "running late"))
    t.open_chat(ALICE)
    t.sees_line("<you>", "on my way")
    t.open_chat(CLUB)
    t.sees_line("<you>", "running late")


def changed_on_phone(t):
    """An edit and a reaction made on the phone apply."""
    _change_on_phone(t, ALICE)


def changed_on_phone_without_number(t):
    """The same for a contact known only by uuid."""
    _change_on_phone(t, CAROL)


def _change_on_phone(t, friend):
    t.start()
    t.open_chat(friend)
    sent = t.timestamp()
    t.receive(phone_sent(friend, sent, "bring snaks"))
    t.sees_line("<you>", "bring snaks")
    t.receive(
        phone_edited(friend, t.timestamp(), sent, "bring snacks"),
        phone_sent(friend, t.timestamp(), **reaction("👍", ME, sent)),
    )
    t.sees_line("<you>", "(edited)", "bring snacks")
    t.sees_line("👍", "1")
    t.stored([(friend.id,)], "SELECT DISTINCT conversation_id FROM messages")


def call_answered_on_phone(t):
    """Only a call that nobody took is a missed one (#923)."""
    answered, missed = 2**63 + 7, 8
    t.start()
    t.open_chat(ALICE)
    t.receive(call(ALICE, t.timestamp(), answered))
    t.catch_up(ALICE)
    assert "call" not in t.pane(), "it still rings"
    t.receive(call(ALICE, t.timestamp(), answered, hangup="ACCEPTED"))
    t.sees("Incoming voice call, answered on another device")
    assert "Missed" not in t.pane()
    t.receive(call(ALICE, t.timestamp(), missed), call(ALICE, t.timestamp(), missed, hangup="NORMAL"))
    t.sees("Missed voice call")


def call_ends_while_closed(t):
    """How a call ended counts also if siggy was closed while it rang (#994)."""
    missed, answered = 7, 8
    t.start()
    t.open_chat(ALICE)
    t.receive(call(ALICE, t.timestamp(), missed), call(ALICE, t.timestamp(), answered))
    t.catch_up(ALICE)
    t.stop()
    t.receive(
        call(ALICE, t.timestamp(), missed, hangup="NORMAL"),
        call(ALICE, t.timestamp(), answered, hangup="ACCEPTED"),
    )
    t.start()
    t.open_chat(ALICE)
    t.sees("Missed voice call", "Incoming voice call, answered on another device")
    assert t.pane().count("Missed voice call") == 1
    lines = "SELECT COUNT(*) FROM messages WHERE body LIKE '%voice call%'"
    t.stored([(2,)], lines)
    t.restart()
    t.stored([(2,)], lines)
    t.stored([(0,)], "SELECT COUNT(*) FROM ringing_calls")


def read_on_phone(t):
    """A 1:1 message read on the phone is read here too."""
    t.start()
    received = t.timestamp()
    t.receive(message(ALICE, received, "psst"))
    t.stored([(1,)], UNREAD, ALICE.id, ALICE.id)
    t.receive(phone_read(t.timestamp(), (ALICE, received)))
    t.stored([(0,)], UNREAD, ALICE.id, ALICE.id)


def group_read_on_phone(t):
    """Reading a group on the phone leaves its sender's 1:1 chat unread."""
    t.start()
    t.open_chat(BOB)
    in_group = t.timestamp()
    t.receive(message(ALICE, in_group, "for all", CLUB), message(ALICE, t.timestamp(), "just for you"))
    t.stored([(1,)], UNREAD, CLUB.id, CLUB.id)
    t.stored([(1,)], UNREAD, ALICE.id, ALICE.id)
    t.receive(phone_read(t.timestamp(), (ALICE, in_group)))
    t.catch_up(BOB)
    t.stored([(0,)], UNREAD, CLUB.id, CLUB.id)
    t.stored([(1,)], UNREAD, ALICE.id, ALICE.id)


def contacts_arrive_after_linking(t):
    """The phone sends its contacts after siggy has asked signal-cli for them
    (#925)."""
    t.account(contacts=(ALICE,), groups=(), unsynced=(BOB,))
    t.rules({"method": "sendSyncRequest", "delay": 1})
    t.start()
    t.eventually(lambda: len(t.rpc("reply", "listContacts")) >= 2, "a second contact list")
    t.submit("/contacts")
    t.sees("Alice", "Bob")
