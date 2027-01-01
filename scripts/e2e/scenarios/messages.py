"""1:1 messages: sending, receiving and everything done to a message."""

import os
import struct
import zlib

from records import (
    ALICE,
    BOB,
    CAROL,
    CLUB,
    ME,
    STRANGER,
    attachment,
    edit,
    message,
    payment,
    phone_read,
    phone_sent,
    pin,
    quote,
    reaction,
    receipt,
    remote_delete,
    shared_contact,
    sticker,
    story,
    story_context,
)

SENT, DELIVERED, READ = 3, 4, 5  # siggy's MessageStatus

ROWS = "SELECT sender, body FROM messages WHERE conversation_id = ? ORDER BY timestamp_ms"


def direct_chat(t):
    """A 1:1 chat works both ways."""
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "are you up?"))
    t.sees_line("<Alice>", "are you up?")
    t.submit("just woke up")
    t.delivered("send", recipient=[ALICE.number], message="just woke up")
    t.sees_line("○", "<you>", "just woke up")
    t.stored([("Alice", "are you up?"), ("you", "just woke up")], ROWS, ALICE.number)


def direct_chat_without_number(t):
    """A 1:1 chat works with a contact known only by uuid."""
    t.start()
    t.open_chat(CAROL)
    t.receive(message(CAROL, t.timestamp(), "new phone, who dis?"))
    t.sees_line("<Carol>", "new phone, who dis?")
    t.submit("it's me")
    t.delivered("send", recipient=[CAROL.uuid], message="it's me")
    t.sees_line("○", "<you>", "it's me")
    t.stored([("Carol", "new phone, who dis?"), ("you", "it's me")], ROWS, CAROL.uuid)


def read_receipt(t):
    """Opening a chat with a new message tells its sender it was read."""
    t.start()
    received = t.timestamp()
    t.receive(message(ALICE, received, "read me"))
    t.stored([(ALICE.number,)], "SELECT id FROM conversations WHERE NOT is_group")
    t.open_chat(ALICE)
    t.delivered("sendReceipt", type="read", targetTimestamp=[received])


def read_receipt_in_a_chat_read_before(t):
    """A new message in a chat that was all read before gets a receipt too."""
    t.start()
    first = t.timestamp()
    t.receive(message(ALICE, first, "first"))
    t.stored([("first",)], "SELECT body FROM messages")
    t.open_chat(ALICE)
    t.delivered("sendReceipt", type="read", targetTimestamp=[first])
    t.open_chat(BOB)
    second = t.timestamp()
    t.receive(message(ALICE, second, "second"))
    t.stored([("first",), ("second",)], "SELECT body FROM messages ORDER BY timestamp_ms")
    t.open_chat(ALICE)
    t.delivered("sendReceipt", type="read", targetTimestamp=[second])
    t.sees("new messages")


def read_receipt_after_a_forward(t):
    """A message is still unread after we forward one to its chat and restart."""
    t.start()
    received = t.timestamp()
    t.receive(message(BOB, received, "read me"))
    t.stored([("read me",)], "SELECT body FROM messages")
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "pass it on"))
    t.sees("pass it on")
    t.normal_mode()
    t.press("f")
    t.sees("Forward to")
    t.type("Bob")
    t.press("Enter")
    t.delivered("send", recipient=[BOB.number])
    t.restart()
    t.open_chat(BOB)
    t.delivered("sendReceipt", type="read", targetTimestamp=[received])


def read_receipt_without_number(t):
    """The same for a sender known only by uuid."""
    t.start()
    received = t.timestamp()
    t.receive(message(CAROL, received, "read me"))
    t.stored([(CAROL.uuid,)], "SELECT id FROM conversations WHERE NOT is_group")
    t.open_chat(CAROL)
    t.requested("sendReceipt", type="read", targetTimestamp=[received])
    t.delivered("sendReceipt", type="read", targetTimestamp=[received])


def receipts_update_status(t):
    """A sent message turns delivered, then read."""
    status = "SELECT status FROM messages WHERE body = 'ping'"
    t.start()
    t.open_chat(ALICE)
    t.submit("ping")
    sent = t.delivered("send")["timestamp"]
    t.stored([(SENT,)], status)
    t.receive(receipt(ALICE, t.timestamp(), "delivery", sent))
    t.stored([(DELIVERED,)], status)
    t.receive(receipt(ALICE, t.timestamp(), "read", sent))
    t.stored([(READ,)], status)


def receipts_for_older_and_phone_messages(t):
    """A receipt counts for a message that isn't loaded, and may come early (#928)."""
    status = "SELECT status FROM messages WHERE body = ?"
    t.start()
    old = t.timestamp()
    t.receive(phone_sent(ALICE, old, "long ago"))
    for number in range(120):
        t.receive(message(ALICE, t.timestamp(), f"note {number}"))
    t.stored([(121,)], "SELECT COUNT(*) FROM messages")
    t.restart()  # loads the newest 100
    t.receive(receipt(ALICE, t.timestamp(), "read", old))
    t.stored([(READ,)], status, "long ago")
    early = t.timestamp()
    t.receive(receipt(ALICE, t.timestamp(), "read", early))
    t.receive(phone_sent(ALICE, early, "from the phone"))
    t.stored([(READ,)], status, "from the phone")


def messages_siggy_can_only_name(t):
    """A shared contact or a payment shows up, and nothing at all doesn't open
    a chat (#922)."""
    t.account(strangers=[STRANGER])
    t.start()
    t.receive(message(STRANGER, t.timestamp(), isProfileKeyUpdate=True))
    t.receive(message(ALICE, t.timestamp(), **shared_contact("Ada", "+12025550177")))
    t.receive(message(ALICE, t.timestamp(), **payment("for lunch")))
    t.receive(phone_sent(ALICE, t.timestamp(), **shared_contact("Bea", "+12025550178")))
    bodies = ["[Contact: Ada, +12025550177]", "[Payment: for lunch]", "[Contact: Bea, +12025550178]"]
    t.stored([(body,) for body in bodies], "SELECT body FROM messages ORDER BY timestamp_ms")
    t.stored([(ALICE.number,)], "SELECT id FROM conversations WHERE NOT is_group")
    t.open_chat(ALICE)
    t.sees_line("<Alice>", bodies[0])
    t.sees_line("<you>", bodies[2])


def answer_to_a_clock_ahead(t):
    """An answer to someone whose clock is ahead is still marked sent and read."""
    status = "SELECT status FROM messages WHERE body = 'at noon'"
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp() + 30_000, "lunch?"))
    t.receive(message(ALICE, t.timestamp() + 30_000, "or dinner?"))
    t.sees("lunch?", "or dinner?")
    t.submit("at noon")
    sent = t.delivered("send", message="at noon")["timestamp"]
    t.sees_line("○", "<you>", "at noon")
    t.receive(receipt(ALICE, t.timestamp(), "read", sent))
    t.stored([(READ,)], status)
    t.no_longer_sees("○")


def reactions_go_with_their_message(t):
    """A deleted message has no reactions, also after a restart (#942)."""
    t.start()
    t.open_chat(ALICE)
    sent = t.timestamp()
    t.receive(message(ALICE, sent, "oops"), message(ALICE, t.timestamp(), **reaction("👍", ALICE, sent)))
    t.sees_line("👍", "1")
    t.receive(message(ALICE, t.timestamp(), **remote_delete(sent)))
    t.sees_line("<Alice>", "[deleted]")
    t.receive(message(ALICE, t.timestamp(), **reaction("🎉", ALICE, sent)))
    t.catch_up(ALICE)
    t.stored([], "SELECT emoji FROM reactions")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<Alice>", "[deleted]")
    assert "👍" not in t.pane() and "🎉" not in t.pane()


def caption_changes(t):
    """A caption added to a file later, and one taken away (#880)."""
    t.start()
    t.open_chat(ALICE)
    bare, captioned = t.timestamp(), t.timestamp()
    part = attachment("fictional-id.txt", "text/plain", "shopping.txt", 10)
    t.receive(message(ALICE, bare, **part), message(ALICE, captioned, "wrong list", **part))
    t.sees("wrong list")
    t.receive(edit(ALICE, t.timestamp(), bare, "for tonight"), edit(ALICE, t.timestamp(), captioned, None))
    t.sees_line("(edited)", "for tonight")
    t.no_longer_sees("wrong list")
    texts = "SELECT body, is_edited FROM messages WHERE NOT is_attachment ORDER BY timestamp_ms"
    t.stored([("for tonight", 1), ("", 1)], texts)


def late_caption_is_not_unread(t):
    """A caption added to a file later is no message of its own (#993)."""
    t.start()
    t.open_chat(ALICE)
    photo, news, last = t.timestamp(), t.timestamp(), t.timestamp()
    t.receive(message(ALICE, photo, **attachment("fictional-id.txt", "text/plain", "shopping.txt", 10)))
    t.sees("shopping.txt")
    t.open_chat(BOB)
    t.receive(message(ALICE, news, "one"), message(ALICE, last, "two"))
    t.sees("Alice (2)")
    t.receive(edit(ALICE, t.timestamp(), photo, "for tonight"))
    t.stored([(1,)], "SELECT COUNT(*) FROM messages WHERE body = 'for tonight'")
    t.sees("Alice (2)")
    # Read up to the first of the two.
    t.receive(phone_read(t.timestamp(), (ALICE, news)))
    t.sees("Alice (1)")
    t.restart()
    t.sees("Alice (1)")
    t.receive(phone_read(t.timestamp(), (ALICE, last)))
    t.no_longer_sees("Alice (")


def pin_runs_out(t):
    """A pin with an end goes without a word from anyone (#932)."""
    pins = "SELECT body, pinned FROM messages WHERE NOT is_system ORDER BY timestamp_ms"
    t.start()
    t.open_chat(ALICE)
    short, good = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, short, "until tea"), message(ALICE, good, "for good"))
    t.receive(message(ALICE, t.timestamp(), **pin(ALICE, short, 3)))
    t.receive(message(ALICE, t.timestamp(), **pin(ALICE, good)))
    t.stored([("until tea", 1), ("for good", 1)], pins)
    t.eventually(lambda: t.query(pins) == [("until tea", 0), ("for good", 1)], "the end of the first pin", timeout=20)


def edit_own_message(t):
    """Editing a sent message replaces it here and for the recipient."""
    t.start()
    t.open_chat(ALICE)
    t.submit("see you at 7")
    sent = t.delivered("send")["timestamp"]
    t.sees_line("○", "see you at 7")
    t.normal_mode()
    t.press("e")
    t.no_longer_sees("Press i to type")
    t.type("pm")
    t.press("Enter")
    t.delivered("send", recipient=[ALICE.number], message="see you at 7pm", editTimestamp=sent)
    t.sees_line("<you>", "(edited)", "see you at 7pm")
    t.stored([("see you at 7pm", 1)], "SELECT body, is_edited FROM messages")


def _edit_twice(t):
    """Send a message and edit it twice. Returns the last edit's timestamp."""
    t.open_chat(ALICE)
    t.submit("count: 1")
    revision = t.delivered("send", message="count: 1")["timestamp"]
    t.sees_line("○", "count: 1")
    text = "count: 1"
    for more in (" 2", " 3"):
        t.normal_mode()
        t.press("e")
        t.no_longer_sees("Press i to type")
        t.type(more)
        t.press("Enter")
        text += more
        # An edit names the revision it replaces, not the first message.
        revision = t.delivered("send", message=text, editTimestamp=revision)["timestamp"]
        t.sees_line("<you>", "(edited)", text)
    return revision


def edit_own_message_twice(t):
    """A second edit names the first one, and both apply."""
    t.start()
    _edit_twice(t)
    t.stored([("count: 1 2 3", 1)], "SELECT body, is_edited FROM messages")


def delete_edited_message(t):
    """Deleting an edited message names its latest revision."""
    t.start()
    latest = _edit_twice(t)
    t.normal_mode()
    t.press("d", "d")
    t.sees("for everyone")
    t.press("y")
    t.delivered("remoteDelete", recipient=[ALICE.number], targetTimestamp=latest)
    t.sees_line("[deleted]")
    t.stored([(1,)], "SELECT is_deleted FROM messages")


def receipts_for_edited_message(t):
    """Receipts name the edit that was delivered and read, not the original."""
    status = "SELECT status FROM messages"
    t.start()
    latest = _edit_twice(t)
    t.stored([(SENT,)], status)
    t.receive(receipt(ALICE, t.timestamp(), "delivery", latest))
    t.stored([(DELIVERED,)], status)
    t.receive(receipt(ALICE, t.timestamp(), "read", latest))
    t.stored([(READ,)], status)


def delete_received_for_edited_message(t):
    """So does the other side's delete, also after a restart."""
    t.start()
    t.open_chat(ALICE)
    original, latest = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, original, "meet at the pier"), edit(ALICE, latest, original, "meet at the park"))
    t.sees_line("<Alice>", "(edited)", "meet at the park")
    t.restart()
    t.open_chat(ALICE)
    t.sees("meet at the park")
    t.receive(message(ALICE, t.timestamp(), **remote_delete(latest)))
    t.sees_line("[deleted]")
    t.stored([(1,)], "SELECT is_deleted FROM messages")


def edit_received(t):
    """An edit from the other side replaces the message."""
    t.start()
    t.open_chat(ALICE)
    original = t.timestamp()
    t.receive(message(ALICE, original, "lunch at noom"))
    t.sees("lunch at noom")
    t.receive(edit(ALICE, t.timestamp(), original, "lunch at noon"))
    t.sees_line("<Alice>", "(edited)", "lunch at noon")
    t.stored([("lunch at noon", 1)], "SELECT body, is_edited FROM messages")


def second_edit_received(t):
    """A second edit applies too. It targets the first edit's timestamp."""
    t.start()
    t.open_chat(ALICE)
    original, first = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, original, "draft one"), edit(ALICE, first, original, "draft two"))
    t.sees_line("<Alice>", "(edited)", "draft two")
    t.receive(edit(ALICE, t.timestamp(), first, "draft three"))
    t.sees_line("<Alice>", "(edited)", "draft three")
    t.stored([("draft three",)], "SELECT body FROM messages")


def delete_own_message(t):
    """Delete for everyone removes the message here and for the recipient."""
    t.start()
    t.open_chat(ALICE)
    t.submit("wrong window")
    sent = t.delivered("send")["timestamp"]
    t.sees_line("○", "wrong window")
    t.normal_mode()
    t.press("d", "d")
    t.sees("for everyone")
    t.press("y")
    t.delivered("remoteDelete", recipient=[ALICE.number], targetTimestamp=sent)
    t.sees_line("[deleted]")
    t.no_longer_sees("wrong window")
    t.stored([(1,)], "SELECT is_deleted FROM messages")


def delete_received(t):
    """A message its sender deletes disappears."""
    t.start()
    t.open_chat(ALICE)
    original = t.timestamp()
    t.receive(message(ALICE, original, "forget this"))
    t.sees("forget this")
    t.receive(message(ALICE, t.timestamp(), **remote_delete(original)))
    t.sees_line("[deleted]")
    t.no_longer_sees("forget this")
    t.stored([(1,)], "SELECT is_deleted FROM messages")


def reactions(t):
    """Reactions work both ways."""
    t.start()
    t.open_chat(ALICE)
    received = t.timestamp()
    t.receive(message(ALICE, received, "I got the job"))
    t.sees("I got the job")
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.press("1")
    t.delivered("sendReaction", emoji="👍", targetAuthor=ALICE.number, targetTimestamp=received)
    t.sees_line("👍", "1")
    t.receive(message(ALICE, t.timestamp(), **reaction("🔥", ALICE, received)))
    t.sees_line("👍", "🔥")
    t.stored([("👍",), ("🔥",)], "SELECT emoji FROM reactions WHERE target_ts_ms = ? ORDER BY emoji", received)


def delete_box_stays_on_its_message(t):
    """What arrives while the delete box is open is never what `y` deletes."""
    t.start()
    t.open_chat(ALICE)
    spam, important = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, spam, "you won a prize"))
    t.sees_line("<Alice>", "you won a prize")
    t.normal_mode()
    t.press("d", "d")
    t.sees("Delete locally?", "“you won a prize”")
    t.receive(phone_sent(ALICE, important, "call me back"))
    t.sees_line("<you>", "call me back")
    t.press("y")
    t.sees_line("<Alice>", "[deleted]")
    t.catch_up(ALICE)
    t.sees_line("<you>", "call me back")
    deleted = "SELECT is_deleted FROM messages WHERE timestamp_ms IN (?, ?) ORDER BY timestamp_ms"
    t.stored([(1,), (0,)], deleted, spam, important)
    assert not t.rpc("request", "remoteDelete")


def delete_box_outlives_its_message(t):
    """Once the message has expired, `y` deletes nothing and says so."""
    t.start()
    t.open_chat(ALICE)
    kept, secret = t.timestamp(), t.timestamp()
    t.receive(
        phone_sent(ALICE, kept, "see you there"),
        # Long enough to open the box first.
        phone_sent(ALICE, secret, "burn after reading", expiresInSeconds=8),
    )
    t.sees_line("<you>", "burn after reading")
    t.normal_mode()
    t.press("d", "d")
    t.sees("for everyone")
    # siggy looks for expired messages every 10 s.
    t.eventually(
        lambda: t.query("SELECT timestamp_ms FROM messages") == [(kept,)], "the message expires", timeout=30
    )
    t.press("y")
    t.sees("is gone")
    t.catch_up(ALICE)
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", kept)
    assert not t.rpc("request", "remoteDelete")


def actions_after_scrolling(t):
    """After scrolling up, actions apply to the highlighted message on screen."""
    t.start()
    t.open_chat(ALICE)
    sent = {}
    for number in range(100, 160):
        sent[f"note {number}"] = t.timestamp()
        t.receive(message(ALICE, sent[f"note {number}"], f"note {number}"))
    t.sees("note 159")
    t.normal_mode()
    for keys in (["PPage"] * 3, ["C-u"], ["g", "g"]):
        t.press(*keys)
        t.no_longer_sees("note 159")
        on_screen = [body for body in sent if body in t.pane()]
        t.press("q")
        t.sees(f"replying: {on_screen[-1]}")
        t.press("Escape")
        t.no_longer_sees("replying:")
        t.press("G")
        t.sees("note 159")

    t.press(*["PPage"] * 3)
    t.no_longer_sees("note 159")
    newest, before = [body for body in sent if body in t.pane()][:-3:-1]
    t.press("r")
    t.sees("React")
    t.press("1")
    t.delivered("sendReaction", emoji="👍", targetTimestamp=sent[newest])
    t.sees_line(newest)
    # `k` goes on from there, not from the end of the chat.
    t.press("k")
    t.press("q")
    t.sees(f"replying: {before}")


def action_right_after_scrolling(t):
    """Keys that come faster than the screen is drawn act on the right message."""
    t.start()
    t.open_chat(ALICE)
    for number in range(100, 160):
        t.receive(message(ALICE, t.timestamp(), f"note {number}"))
    t.sees("note 159")
    t.normal_mode()
    t.press("PPage", "PPage", "PPage", "PPage", "q")
    t.sees("replying:")
    replying = next(line for line in t.pane().splitlines() if "replying:" in line)
    newest = [f"note {number}" for number in range(100, 160) if f"<Alice> note {number}" in t.pane()][-1]
    assert newest in replying, f"{newest} is the newest on screen, but: {replying}"


def reaction_picker_stays_on_its_message(t):
    """A reaction goes to the message the picker was opened on."""
    t.start()
    t.open_chat(ALICE)
    good, bad = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, good, "good news"))
    t.sees_line("<Alice>", "good news")
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.receive(message(ALICE, bad, "bad news"))
    t.sees_line("<Alice>", "bad news")
    t.press("Enter")
    t.delivered("sendReaction", emoji="👍", targetAuthor=ALICE.number, targetTimestamp=good)
    t.stored([(good,)], "SELECT target_ts_ms FROM reactions")
    t.catch_up(ALICE)
    assert len(t.rpc("request", "sendReaction")) == 1


def reply(t):
    """A reply quotes the message, both ways."""
    t.start()
    t.open_chat(ALICE)
    question = t.timestamp()
    t.receive(message(ALICE, question, "tea or coffee?"))
    t.sees("tea or coffee?")
    t.normal_mode()
    t.press("q")
    t.no_longer_sees("Press i to type")
    t.submit("tea please")
    sent = t.delivered(
        "send",
        message="tea please",
        quoteTimestamp=question,
        quoteAuthor=ALICE.number,
        quoteMessage="tea or coffee?",
    )
    t.stored([("tea or coffee?",)], "SELECT quote_body FROM messages WHERE body = 'tea please'")
    answer = message(ALICE, t.timestamp(), "coming up", **quote(ME, sent["timestamp"], "tea please"))
    t.receive(answer)
    t.sees_line("<Alice>", "coming up")
    t.stored([("tea please",)], "SELECT quote_body FROM messages WHERE body = 'coming up'")


def attachment_received(t):
    """A received file lands in the download folder."""
    folder = os.path.join(t.root, "data", "signal-cli", "attachments")
    os.makedirs(folder)
    with open(os.path.join(folder, "fictional-id.txt"), "w", encoding="utf-8") as file:
        file.write("eggs, milk")
    t.start()
    t.open_chat(ALICE)
    part = attachment("fictional-id.txt", "text/plain", "shopping.txt", 10)
    t.receive(message(ALICE, t.timestamp(), "the list", **part))
    t.sees("[attachment: shopping.txt]", "the list")
    t.eventually(lambda: "shopping.txt" in os.listdir(t.downloads), "shopping.txt in the download folder")


def attachment_sent(t):
    """A file picked with /attach is sent with the next message."""
    path = os.path.join(t.home, "ticket.txt")
    with open(path, "w", encoding="utf-8") as file:
        file.write("seat 12")
    t.start()
    t.open_chat(ALICE)
    t.submit("/attach")
    t.sees("ticket.txt")
    t.press("Enter")
    t.sees("[doc: ticket.txt] >")
    t.submit("your ticket")
    # The fake checks that the file exists.
    t.delivered("send", recipient=[ALICE.number], message="your ticket", attachment=[path])
    t.sees("ticket.txt", "your ticket")


def _signal_cli_attachment(t, name):
    """Where signal-cli keeps the attachment it saved as `name`."""
    folder = os.path.join(t.root, "data", "signal-cli", "attachments")
    os.makedirs(folder, exist_ok=True)
    return os.path.join(folder, name)


def _save_png(path, width=16, height=16):
    """A red picture."""

    def chunk(kind, data):
        checksum = struct.pack(">I", zlib.crc32(kind + data))
        return struct.pack(">I", len(data)) + kind + data + checksum

    pixels = (b"\0" + b"\xc8\x1e\x1e" * width) * height
    with open(path, "wb") as file:
        file.write(b"\x89PNG\r\n\x1a\n")
        file.write(chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)))
        file.write(chunk(b"IDAT", zlib.compress(pixels)))
        file.write(chunk(b"IEND", b""))


def stories_and_long_texts(t):
    """What siggy doesn't show stays quiet, and no text shows twice (#933)."""
    t.start()
    t.open_chat(ALICE)
    t.receive(story(ALICE, t.timestamp()))
    t.receive(message(ALICE, t.timestamp(), "nice one", **story_context(ME, t.timestamp())))
    t.sees("Story", "nice one")
    assert "unhandled" not in t.pane()
    whole = attachment("fictional-long.txt", "text/x-signal-plain", None, 3000)
    t.receive(message(ALICE, t.timestamp(), "a very long text", **whole))
    voice = attachment("fictional-vn1.m4a", "audio/aac", None, 3000)
    t.receive(message(ALICE, t.timestamp(), None, **voice))
    t.sees("a very long text", "vn1.m4a")
    assert "[attachment" not in t.pane() and "m4a.aac" not in t.pane()


def quiet_start(t):
    """siggy redraws less while it starts, but shows the last answer without
    waiting for another event (#933)."""
    t.rules({"method": "listContacts", "delay": 0.06})
    t.start(wait=False)
    t.eventually(lambda: "Loading" in t.pane(), "the start")
    t.eventually(lambda: "Loading" not in t.pane(), "the end of it", timeout=4)


def sticker_of_a_new_pack(t):
    """signal-cli downloads a pack after its first sticker arrives (#931)."""
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), **sticker("ab12", 3, "🐟")))
    t.sees_line("<Alice>", "[Sticker: 🐟")
    pack = os.path.join(t.root, "data", "signal-cli", "stickers", "ab12")
    os.makedirs(pack)
    _save_png(os.path.join(pack, "3"))
    t.sees("[image: sticker 🐟")
    t.eventually(lambda: _picture_rows(t), "the picture")
    t.restart()
    t.open_chat(ALICE)
    t.eventually(lambda: _picture_rows(t), "the picture after a restart")


def early_reaction_and_unread_count(t):
    """The same before and after a restart (#931)."""
    t.start()
    t.open_chat(ALICE)
    sent = t.timestamp()
    score = attachment("fictional-id.txt", "text/plain", "score.txt", 10)
    t.receive(message(BOB, t.timestamp(), None, CLUB, **reaction("🎉", ALICE, sent)))
    t.receive(message(ALICE, sent, "we won", CLUB, **score))
    t.sees_line("Climbing Club", "(1")  # the sidebar cuts it off here
    t.restart()
    t.sees_line("Climbing Club", "(1")  # the sidebar cuts it off here


def _picture_rows(t):
    """How many lines of the screen show a part of a picture."""
    return sum("▀" in line for line in t.pane().splitlines())


def image_received(t):
    """A received picture is still shown after a restart."""
    _save_png(_signal_cli_attachment(t, "fictional-id.png"))
    t.start()
    t.open_chat(ALICE)
    part = attachment("fictional-id.png", "image/png", "sunset at sea.png", 100)
    t.receive(message(ALICE, t.timestamp(), "from the boat", **part))
    t.sees("[image: sunset at sea.png]", "from the boat")
    rows = t.eventually(lambda: _picture_rows(t), "the picture")
    t.restart()
    t.open_chat(ALICE)
    t.sees("[image: sunset at sea.png]", "from the boat")
    t.eventually(lambda: _picture_rows(t) == rows, "the picture after a restart")


def two_images_received(t):
    """Every picture of a message is shown, also after a restart."""
    parts = []
    for name in ("sunrise", "sunset"):
        _save_png(_signal_cli_attachment(t, f"fictional-{name}.png"), 64, 16)
        parts += attachment(f"fictional-{name}.png", "image/png", f"{name}.png", 100)["attachments"]
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "one", attachments=parts[:1]))
    rows = t.eventually(lambda: _picture_rows(t), "one picture")
    t.receive(message(ALICE, t.timestamp(), "two", attachments=parts))
    t.sees("two", "[image: sunset.png]")
    t.eventually(lambda: _picture_rows(t) == 3 * rows, "all pictures")
    t.restart()
    t.open_chat(ALICE)
    t.eventually(lambda: _picture_rows(t) == 3 * rows, "all pictures after a restart")


def image_sent(t):
    """Pictures we send, here or from the phone, stay in the chat."""
    _save_png(_signal_cli_attachment(t, "fictional-id.png"))
    _save_png(os.path.join(t.home, "sunset.png"))
    t.start()
    t.open_chat(ALICE)
    t.submit("/attach")
    t.sees("sunset.png")
    t.press("Enter")
    t.sees("sunset.png] >")
    t.submit("from here")
    t.delivered("send", message="from here", attachment=[os.path.join(t.home, "sunset.png")])
    t.sees("[image: sunset.png] from here")
    rows = t.eventually(lambda: _picture_rows(t), "the picture sent here")
    part = attachment("fictional-id.png", "image/png", "harbour.png", 100)
    t.receive(phone_sent(ALICE, t.timestamp(), "from the phone", **part))
    t.sees("[image: harbour.png]", "from the phone")
    t.eventually(lambda: _picture_rows(t) == 2 * rows, "both pictures")
    t.restart()
    t.open_chat(ALICE)
    t.sees("[image: sunset.png] from here", "[image: harbour.png]", "from the phone")
    # Where a file sent from here was is not stored, so only its name is left.
    t.eventually(lambda: _picture_rows(t) == rows, "the picture sent from the phone")


def direct_timer(t):
    """A 1:1 chat's timer comes with its messages, not with other updates."""
    timer = "SELECT expiration_timer FROM conversations WHERE id = ?"
    t.start()
    t.open_chat(ALICE)
    received = t.timestamp()
    t.receive(message(ALICE, received, "see you there", expiresInSeconds=3600))
    t.stored([(3600,)], timer, ALICE.number)
    t.receive(message(ALICE, t.timestamp(), **reaction("👍", ALICE, received)))
    t.receive(message(ALICE, t.timestamp(), isProfileKeyUpdate=True))
    t.sees_line("👍", "1")
    t.submit("on my way")
    t.delivered("send", message="on my way")
    t.stored([(3600,)], "SELECT expires_in_seconds FROM messages WHERE body = 'on my way'")
    t.stored([(3600,)], timer, ALICE.number)
    t.receive(message(ALICE, t.timestamp(), "timer off"))
    t.stored([(0,)], timer, ALICE.number)


def timer_from_the_contact_list(t):
    """A new chat has the timer that signal-cli knows, also for polls (#929)."""
    t.account(timers={ALICE: 3600, CAROL: 600})
    t.start()
    for chat, seconds in ((ALICE, 3600), (CAROL, 600), (BOB, 0)):
        t.open_chat(chat)
        t.submit(f"for {chat.name}")
        t.delivered("send", message=f"for {chat.name}")
        t.stored([(seconds,)], "SELECT expires_in_seconds FROM messages WHERE body = ?", f"for {chat.name}")
        t.stored([(seconds,)], "SELECT expiration_timer FROM conversations WHERE id = ?", chat.id)


def _sent_with(t, text):
    """The params of the one send request with this text."""
    [params] = [r["params"] for r in t.rpc("request", "send") if r["params"].get("message") == text]
    return params


def forward_a_file(t):
    """Forwarding a file sends the file, and no text says where it was."""
    _save_png(_signal_cli_attachment(t, "fictional-id.png"))
    t.start()
    t.open_chat(BOB)
    t.open_chat(ALICE)
    part = attachment("fictional-id.png", "image/png", "sunset.png", 100)
    t.receive(message(ALICE, t.timestamp(), **part))
    t.sees("[image: sunset.png]")
    saved = os.path.join(t.downloads, "sunset.png")
    t.normal_mode()
    t.press("f")
    t.sees("Forward")
    t.type("Bob")
    t.press("Enter")
    t.sees("Forwarded to Bob")
    # The fake checks that the file exists.
    t.delivered("send", message="[Forwarded]")
    assert _sent_with(t, "[Forwarded]") == {
        "account": ME.number,
        "recipient": [BOB.number],
        "message": "[Forwarded]",
        "attachment": [saved],
    }
    t.stored([("[image: sunset.png] [Forwarded]",)], "SELECT body FROM messages WHERE sender = 'you'")
    # The file goes while the picker is open.
    t.press("f")
    t.sees("Forward to")
    os.remove(saved)
    t.type("Bob")
    t.press("Enter")
    t.sees("Can't forward sunset.png: the file isn't available here")
    t.no_longer_sees("Forward to")
    # And now the picker doesn't open.
    t.press("f")
    t.press("d", "d")
    t.sees("Delete locally?", "“sunset.png”")
    t.press("n")
    t.catch_up(ALICE)
    assert len(t.rpc("request", "send")) == 1


def forward_shows_up(t):
    """A forward shows in the chat it went to. If it failed, it can be resent."""
    t.start()
    t.open_chat(BOB)
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "the code is 4711"))
    t.sees("the code is 4711")
    t.normal_mode()
    t.rules({"method": "send", "fail": "network"})
    t.press("f")
    t.sees("Forward to")
    t.type("Bob")
    t.press("Enter")
    assert "error" in t.requested("send", recipient=[BOB.number])
    t.press("i")
    t.no_longer_sees("Press i to type")
    t.open_chat(BOB)
    t.sees_line("✗", "<you>", "[Forwarded]")
    t.sees("the code is 4711")

    t.rules()
    t.restart()
    t.open_chat(BOB)
    t.normal_mode()
    t.press("Enter")
    t.sees("Actions", "Resend")
    t.press("s")
    t.sees_line("○", "<you>", "[Forwarded]")
    first, again = (request["params"] for request in t.rpc("request", "send"))
    assert first == again and first["message"] == "[Forwarded]\nthe code is 4711", again
    t.stored([(1,)], "SELECT COUNT(*) FROM messages WHERE conversation_id = ?", BOB.number)


def reply_to_a_file(t):
    """A reply quotes a file by its name."""
    _save_png(_signal_cli_attachment(t, "fictional-id.png"))
    t.start()
    t.open_chat(ALICE)
    received = t.timestamp()
    t.receive(message(ALICE, received, **attachment("fictional-id.png", "image/png", "sunset.png", 100)))
    t.sees("[image: sunset.png]")
    t.normal_mode()
    t.press("q")
    t.no_longer_sees("Press i to type")
    t.submit("beautiful")
    t.delivered("send", message="beautiful")
    assert _sent_with(t, "beautiful") == {
        "account": ME.number,
        "recipient": [ALICE.number],
        "message": "beautiful",
        "quoteTimestamp": received,
        "quoteAuthor": ALICE.number,
        "quoteMessage": "sunset.png",
    }
    t.sees_line("<Alice>", "sunset.png")
    t.stored([("sunset.png",)], "SELECT quote_body FROM messages WHERE body = 'beautiful'")


def text_like_an_attachment(t):
    """A text that looks like an attachment stays the text it is."""
    picture = os.path.join(t.home, "look.png")
    _save_png(picture)
    _save_png(_signal_cli_attachment(t, "fictional-id.png"))
    text = f"[image: look.png](file://{picture})"
    # The long line wraps at its only space.
    shown = "look.png](file:///"
    t.start()
    t.open_chat(ALICE)
    part = attachment("fictional-id.png", "image/png", "sunset.png", 100)
    t.receive(message(ALICE, t.timestamp(), **part))
    rows = t.eventually(lambda: _picture_rows(t), "the picture")
    t.receive(message(ALICE, t.timestamp(), text))
    t.stored([(text, 0)], "SELECT body, is_attachment FROM messages WHERE body LIKE '%look.png%'")
    t.sees(shown)
    t.catch_up(ALICE)
    assert _picture_rows(t) == rows
    t.restart()
    t.open_chat(ALICE)
    t.sees(shown, "[image: sunset.png]")
    # The newest pictures are drawn first, so this one would come last.
    t.eventually(lambda: _picture_rows(t) >= rows, "the picture after a restart")
    t.catch_up(ALICE)
    assert _picture_rows(t) == rows


def restart(t):
    """After a restart, chats, messages and states are still there."""
    t.start()
    t.open_chat(ALICE)
    received = t.timestamp()
    t.receive(message(ALICE, received, "keep this"))
    t.receive(message(ALICE, t.timestamp(), **reaction("❤️", ALICE, received)))
    t.sees("keep this", "❤️")
    t.submit("kept")
    sent = t.delivered("send")["timestamp"]
    t.stored([(SENT, sent)], "SELECT status, timestamp_ms FROM messages WHERE body = 'kept'")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<Alice>", "keep this")
    t.sees_line("❤️")
    t.sees_line("○", "<you>", "kept")
    t.receive(message(ALICE, t.timestamp(), "still works"))
    t.sees_line("<Alice>", "still works")


def message_while_offline(t):
    """A message that arrived while siggy was closed shows up."""
    t.start()
    t.stop()
    t.receive(message(ALICE, t.timestamp(), "missed you"))
    t.start()
    t.open_chat(ALICE)
    t.sees_line("<Alice>", "missed you")


def message_request(t):
    """A stranger's message waits for approval, then the chat is normal."""
    accepted = "SELECT accepted FROM conversations WHERE id = ?"
    t.account(strangers=[STRANGER])
    t.start()
    first = t.timestamp()
    t.receive(message(STRANGER, first, "we met at the gym"))
    t.stored([(0,)], accepted, STRANGER.number)
    t.submit(f"/join {STRANGER.number}")
    t.sees("Message Request")
    assert not t.rpc("request", "sendReceipt"), "a read receipt went out before accepting"
    t.press("a")
    t.requested("sendMessageRequestResponse", type="accept")
    t.stored([(1,)], accepted, STRANGER.number)
    t.no_longer_sees("Message Request")
    t.sees_line("<Sam>", "we met at the gym")
    t.submit("hi Sam")
    t.delivered("send", recipient=[STRANGER.number], message="hi Sam")


def triggers_wait_for_acceptance(t):
    """An automatic answer goes to a stranger only once they are accepted."""
    t.account(strangers=[STRANGER])
    folder = os.path.join(t.root, "config", "siggy")
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, "triggers.toml"), "w", encoding="utf-8") as file:
        file.write('[[trigger]]\nmatch = "ping"\nreply = "pong"\nrate_limit_secs = 0\n')
    t.start()
    t.receive(message(STRANGER, t.timestamp(), "ping"), message(ALICE, t.timestamp(), "ping"))
    t.delivered("send", recipient=[ALICE.number], message="pong")
    assert len(t.rpc("request", "send")) == 1
    t.submit(f"/join {STRANGER.number}")
    t.sees("Message Request")
    t.press("a")
    t.requested("sendMessageRequestResponse", type="accept")
    t.no_longer_sees("Message Request")
    t.receive(message(STRANGER, t.timestamp(), "ping"))
    t.delivered("send", recipient=[STRANGER.number], message="pong")
    assert len(t.rpc("request", "send")) == 2


def half_width_katakana_has_no_gaps(t):
    """A voiced mark takes one column, in the chat and in the composer."""
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "ｶﾞｷﾞｸﾞ ok"))
    t.sees_line("<Alice>", "ｶﾞｷﾞｸﾞ ok")
    t.type("ﾊﾟｿｺﾝ ﾃﾞｰﾀ ok")


def wide_text_stays_in_the_chat(t):
    """Wide and zero-width characters at the right edge: siggy stays up, also
    with the message in the history, and the border is whole."""
    columns = 106  # of the chat's text, in the harness's window
    letters = "a" * (columns - 1)
    emoji = "👍" * (columns // 2 - 1)
    t.start()
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), f"first\n{letters}\u200b{emoji}👍\uff9ea\nlast"))
    # Behind the time and the name, 16 columns, this is one too wide.
    t.receive(message(ALICE, t.timestamp(), "b" * (columns - 17) + "日"))

    def is_whole():
        t.sees_line("│", "first", "│")
        t.sees_line("│", "👍", "│")
        t.sees_line("│", "last", "│")
        t.sees_line("│", "bbb日", "│")

    is_whole()
    t.restart()
    t.open_chat(ALICE)
    is_whole()


def closed_emoji_picker_leaves_nothing_behind(t):
    t.start()
    t.open_chat(ALICE)
    for number in range(20):
        t.receive(message(ALICE, t.timestamp(), f"{number} " + "word " * 12))
    t.sees("19 word")
    before = t.pane()
    for search in ("heart", "joystick", ""):
        t.submit(f"/emoji {search}".strip())
        t.sees("Emoji")
        t.press("Escape")
        t.eventually(lambda: t.pane() == before, f"the chat as before /emoji {search}")
