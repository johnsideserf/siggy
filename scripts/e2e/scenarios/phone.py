"""What the user does on their phone reaches siggy as sync messages."""

from dataclasses import replace

from records import (
    ALICE,
    BOB,
    CAROL,
    CLUB,
    ME,
    STRANGER,
    call,
    contacts_sync,
    message,
    phone_edited,
    phone_read,
    phone_sent,
    reaction,
)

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


def blocked_on_phone(t):
    """Whoever is blocked on the phone shows as blocked here too: a contact,
    one without a number, a stranger and a group (#895)."""
    chats = {ALICE: "Alice x", CAROL: "Carol x", STRANGER: "Sam (1) x", CLUB: "#Climbing Club x"}
    stored = "SELECT DISTINCT blocked FROM conversations"
    t.account(strangers=[STRANGER])
    t.start()
    t.receive(message(STRANGER, t.timestamp(), "you won a prize"))
    for person in (ALICE, CAROL, BOB):
        t.open_chat(person)
    t.catch_up(BOB)
    assert not any(marked in t.pane() for marked in chats.values())
    t.phone_blocks(*chats)
    t.sees(*chats.values())
    t.stored([(0,)], stored)  # signal-cli keeps this list, not siggy
    t.restart()
    t.sees(*chats.values())

    # Here it can be undone for every device.
    t.open_chat(ALICE)
    t.submit("/unblock")
    t.delivered("unblock", recipient=[ALICE.id])
    t.sees("unblocked Alice")
    t.no_longer_sees("Alice x")
    assert not t.account_state()["contacts"][ALICE.uuid]["blocked"]
    t.phone_unblocks(CAROL, STRANGER, CLUB)
    t.restart()
    t.open_chat(BOB)
    t.catch_up(BOB)
    assert not any(marked in t.pane() for marked in chats.values())


def read_before_the_block_list(t):
    """Chats that were blocked on the phone while siggy was closed, opened
    before signal-cli has listed them: no receipt and no typing. Everyone
    else's receipt goes out with the lists (#1020)."""
    t.start()
    chats = {ALICE: ALICE, CLUB: BOB, CAROL: CAROL, BOB: BOB}
    sent = {}
    for chat, sender in chats.items():
        sent[chat] = t.timestamp()
        t.receive(message(sender, sent[chat], "are you there?", chat if chat == CLUB else None))
    t.stored([(4,)], "SELECT COUNT(*) FROM messages")
    t.stop()
    t.phone_blocks(ALICE, CLUB)
    t.rules({"method": "listContacts", "delay": 5}, {"method": "listGroups", "delay": 5})
    answered = len(t.rpc("reply", "listContacts"))
    t.start(wait=False)
    t.sees("Alice (1)", "Carol (1)", "Bob (1)")
    t.eventually(lambda: len(t.rpc("reply", "listIdentities")) == 2, "siggy is connected")
    for chat in chats:
        t.open_chat(chat)
        t.sees("are you there?")
        t.type("typing")
        t.press("C-w")
    t.catch_up(BOB)
    early = t.rpc("request", "sendReceipt") + t.rpc("request", "sendTyping")
    assert not early, "nobody hears of it yet"
    assert len(t.rpc("reply", "listContacts")) == answered, "the list is still on its way"

    t.sees("Alice x", "#Climbing Club x")
    for friend in (CAROL, BOB):
        t.delivered("sendReceipt", type="read", targetTimestamp=[sent[friend]])
    t.type("typing")
    t.delivered("sendTyping", recipient=[BOB.id])
    for chat in (ALICE, CLUB):
        t.press("C-w")
        t.open_chat(chat)
        t.type("typing")
    t.press("C-w")
    t.open_chat(BOB)
    t.catch_up(BOB)
    read = [ts for request in t.rpc("request", "sendReceipt") for ts in request["params"]["targetTimestamp"]]
    assert not {sent[ALICE], sent[CLUB]} & set(read), "a receipt for a blocked chat"
    typing = [request["params"] for request in t.rpc("request", "sendTyping")]
    assert all(params.get("recipient") == [BOB.id] for params in typing), "typing in a blocked chat"


def unblocked_on_phone(t):
    """Unblocking on the phone also ends a block that was made in siggy."""
    stored = "SELECT id FROM conversations WHERE blocked = 1"
    t.start()
    for chat in (ALICE, CLUB):
        t.open_chat(chat)
        t.submit("/block")
        t.sees(f"blocked {chat.name}")
    t.delivered("block", recipient=[ALICE.id])
    t.delivered("block", groupId=[CLUB.id])
    t.restart()
    t.sees("Alice x", "#Climbing Club x")
    t.phone_unblocks(ALICE)
    t.restart()
    t.stored([(CLUB.id,)], stored)
    t.no_longer_sees("Alice x")
    t.sees("#Climbing Club x")


def block_outlasts_an_older_list(t):
    """signal-cli read its contacts before the block and answers after it."""
    t.start()
    t.open_chat(BOB)
    t.open_chat(ALICE)
    t.rules({"method": "listContacts", "hold": 3})
    t.receive(contacts_sync(t.timestamp()))
    held = t.eventually(lambda: t.rpc("held", "listContacts"), "signal-cli has read its contacts")[0]["id"]
    t.rules()
    t.submit("/block")
    t.delivered("block", recipient=[ALICE.id])

    def older_list():
        return any(entry["reply"]["id"] == held for entry in t.rpc("reply", "listContacts"))

    assert not older_list(), "it is still on its way"
    t.eventually(older_list, "the older list")
    t.open_chat(BOB)
    t.catch_up(BOB)
    t.sees("Alice x")
    t.stored([(ALICE.id,)], "SELECT id FROM conversations WHERE blocked = 1")
    t.restart()
    t.sees("Alice x")


def read_on_phone(t):
    """A 1:1 message read on the phone is read here too."""
    t.start()
    received = t.timestamp()
    t.receive(message(ALICE, received, "psst"))
    t.stored([(1,)], UNREAD, ALICE.id, ALICE.id)
    t.receive(phone_read(t.timestamp(), (ALICE, received)))
    t.stored([(0,)], UNREAD, ALICE.id, ALICE.id)


def own_messages_read_on_phone(t):
    """Phones also report our own messages as read. However many those are, a
    message that was read on the phone before it got here is read here too."""
    t.start()
    t.open_chat(BOB)
    received = t.timestamp()
    own = [(ME, received - age) for age in range(1, 501)]
    t.receive(phone_read(t.timestamp(), (ALICE, received), *own))
    t.receive(message(ALICE, received, "psst"), message(CAROL, t.timestamp(), "hello?"))
    t.catch_up(BOB)
    t.sees("Carol (1)")
    assert "Alice (1)" not in t.pane(), "it was read on the phone"
    t.stored([(1,)], UNREAD, CAROL.id, CAROL.id)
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


def number_becomes_known(t):
    """A chat keeps its mute and its place when signal-cli learns the person's
    number."""
    muted = "SELECT muted FROM conversations WHERE id = ?"
    alice = replace(ALICE, number=None)
    t.account(contacts=(alice, BOB), groups=())
    t.start()
    t.receive(message(BOB, t.timestamp(), "lunch?"), message(alice, t.timestamp(), "the number is hidden"))
    t.open_chat(alice)
    t.sees_line("<Alice>", "the number is hidden")
    t.submit("/mute")
    t.stored([(1,)], muted, alice.id)
    t.stored([(0,)], UNREAD, alice.id, alice.id)
    t.stop()

    t.number_known(ALICE)
    t.start()
    for _ in range(2):
        t.stored([(1,)], muted, ALICE.id)
        t.stored([], muted, alice.id)
        t.stored([(0,)], UNREAD, ALICE.id, ALICE.id)
        t.sees("Alice ~")
        pane = t.pane()
        assert pane.index("Alice ~") < pane.index("Bob"), "the newest chat is not on top"
        t.restart()


def contacts_arrive_after_linking(t):
    """The phone sends its contacts after siggy has asked signal-cli for them
    (#925)."""
    t.account(contacts=(ALICE,), groups=(), unsynced=(BOB,))
    t.rules({"method": "sendSyncRequest", "delay": 1})
    t.start()
    t.eventually(lambda: len(t.rpc("reply", "listContacts")) >= 2, "a second contact list")
    t.submit("/contacts")
    t.sees("Alice", "Bob")
