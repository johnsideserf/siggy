"""When signal-cli says no, is slow, or dies."""

import json
import os

from records import ALICE, BOB, CAROL, CLUB, ME, message, phone_sent, reaction, receipt

from .messages import _edit_twice

FAILED, SENDING = 1, 2  # siggy's MessageStatus


def failed_sends(t):
    """A send that nobody got is marked failed, whatever the reason."""
    t.start()
    t.open_chat(ALICE)
    for reason, code, says in (
        ("network", -1, "Signal could not be reached for Alice"),
        ("untrusted", -4, "the safety number of Alice changed, check it in /verify"),
        ("rate-limit", -5, "Signal limits how much you can send, try later"),
    ):
        t.rules({"method": "send", "fail": reason})
        t.submit(f"lost to {reason}")
        error = t.requested("send", message=f"lost to {reason}")["error"]
        assert error["code"] == code and error["data"]["response"]["results"]
        t.sees_line("✗", "<you>", f"lost to {reason}")
        t.stored([(FAILED,)], "SELECT status FROM messages WHERE body = ?", f"lost to {reason}")
        t.sees(f"Message not sent: {says}")
    t.rules()
    t.submit("back online")
    t.delivered("send", message="back online")
    t.sees_line("○", "<you>", "back online")


def slow_send(t):
    """A slow send holds nothing up, and its late reply finds its message."""
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "send", "when": "snail", "delay": 2})
    t.submit("snail mail")
    t.submit("express mail")
    t.sees_line("○", "<you>", "express mail")
    t.sees_line("◌", "<you>", "snail mail")
    t.sees_line("○", "<you>", "snail mail")
    snail, express = (t.requested("send", message=f"{kind} mail")["result"] for kind in ("snail", "express"))
    t.stored(
        [("express mail", express["timestamp"]), ("snail mail", snail["timestamp"])],
        "SELECT body, timestamp_ms FROM messages ORDER BY body",
    )


def send_beside_a_message_of_its_millisecond(t):
    """A send gets its outcome, and its receipt, beside a message of the same millisecond."""
    t.start()
    t.rules({"method": "send", "when": "lost", "delay": 2, "fail": "network"}, {"method": "send", "delay": 2})
    local = "SELECT timestamp_ms FROM messages WHERE conversation_id = ? AND body = ? AND status = ?"
    for chat in (ALICE, CAROL):
        t.open_chat(chat)
        for text in ("sent", "lost"):
            t.submit(text)
            [(sending,)] = t.eventually(lambda: t.query(local, chat.id, text, SENDING), f"{text!r} on its way")
            t.receive(message(chat, sending, f"while {text}"))
            t.sees_line(f"<{chat.name}>", f"while {text}")
        t.sees_line("○", "<you>", "sent")
        t.sees_line("✗", "<you>", "lost")
        sent = t.delivered("send", recipient=[chat.id], message="sent")["timestamp"]
        t.receive(message(chat, sent, "at once"), receipt(chat, t.timestamp(), "read", sent))
        t.sees_line("●", "<you>", "sent")
    t.restart()
    for chat in (ALICE, CAROL):
        t.open_chat(chat)
        t.sees_line("●", "<you>", "sent")
        t.sees_line("✗", "<you>", "lost")


def sent_on_the_phone_while_sending(t):
    """A message from the phone isn't lost if ours of the same millisecond is
    on its way or has failed. Delivered again, it is still one message."""
    t.start()
    t.rules({"method": "send", "when": "lost", "delay": 2, "fail": "network"}, {"method": "send", "delay": 2})
    local = "SELECT timestamp_ms FROM messages WHERE conversation_id = ? AND body = ? AND status = ?"
    stored = "SELECT body FROM messages WHERE conversation_id = ? AND status <> 0 ORDER BY body"

    def all_there():
        for status, text in (("○", "sent"), ("○", "phone 1"), ("✗", "lost"), ("○", "phone 2")):
            t.sees_line(status, "<you>", text)
        t.stored([("lost",), ("phone 1",), ("phone 2",), ("sent",)], stored, chat.id)

    for chat in (ALICE, CAROL):
        t.open_chat(chat)
        t.submit("sent")
        [(sending,)] = t.eventually(lambda: t.query(local, chat.id, "sent", SENDING), "ours on its way")
        first = phone_sent(chat, sending, "phone 1")
        t.receive(first, first)
        t.sees_line("○", "<you>", "phone 1")
        t.sees_line("○", "<you>", "sent")
        t.submit("lost")
        t.sees_line("✗", "<you>", "lost")
        [(failed,)] = t.query(local, chat.id, "lost", FAILED)
        second = phone_sent(chat, failed, "phone 2")
        t.receive(second, first, second)
        t.catch_up(chat)
        all_there()
    t.restart()
    for chat in (ALICE, CAROL):
        t.open_chat(chat)
        all_there()


def _send_and_focus(t, chat, text):
    """Send a message and select it. Returns its timestamp."""
    t.start()
    t.open_chat(chat)
    t.submit(text)
    sent = t.delivered("send", message=text)["timestamp"]
    t.stored([(sent,)], "SELECT timestamp_ms FROM messages")
    t.normal_mode()
    return sent


def _delete_for_everyone(t):
    """Delete the selected message."""
    t.press("d", "d")
    t.sees("for everyone")
    t.press("y")


def failed_delete(t):
    """A failed delete for everyone leaves the message in place."""
    sent = _send_and_focus(t, ALICE, "too late")
    t.rules({"method": "remoteDelete", "fail": "network"})
    _delete_for_everyone(t)
    t.requested("remoteDelete", targetTimestamp=sent)
    t.sees("Message not deleted: Failed to send message")
    t.catch_up(ALICE)
    t.sees_line("<you>", "too late")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)


def failed_delete_of_edited_message(t):
    """A failed delete keeps an edited message, and the next one deletes it."""
    query = "SELECT body, is_edited, is_deleted FROM messages"
    t.start()
    latest = _edit_twice(t)
    t.rules({"method": "remoteDelete", "fail": "network"})
    t.normal_mode()
    _delete_for_everyone(t)
    t.requested("remoteDelete", targetTimestamp=latest)
    t.sees("Message not deleted: Failed to send message")
    t.sees_line("<you>", "(edited)", "count: 1 2 3")
    t.stored([("count: 1 2 3", 1, 0)], query)
    t.rules()
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<you>", "(edited)", "count: 1 2 3")

    t.normal_mode()
    _delete_for_everyone(t)
    t.sees("Message deleted for everyone", "[deleted]")
    named = [request["params"]["targetTimestamp"] for request in t.rpc("request", "remoteDelete")]
    assert named == [latest, latest], named
    t.stored([("[deleted]", 1, 1)], query)
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("[deleted]")
    t.no_longer_sees("count: 1")


def failed_delete_with_attachment(t):
    """A failed delete keeps every part of the message, also after a restart."""
    path = os.path.join(t.home, "ticket.txt")
    with open(path, "w", encoding="utf-8") as file:
        file.write("seat 12")
    t.start()
    t.open_chat(ALICE)
    question = t.timestamp()
    t.receive(message(ALICE, question, "got the ticket?"))
    t.sees("got the ticket?")
    t.normal_mode()
    t.press("q")
    t.no_longer_sees("Press i to type")
    t.submit("/attach")
    t.sees("ticket.txt")
    t.press("Enter")
    t.sees("[doc: ticket.txt] >")
    t.submit("here it is")
    sent = t.delivered("send", message="here it is", attachment=[path], quoteTimestamp=question)["timestamp"]
    t.receive(message(ALICE, t.timestamp(), **reaction("👍", ME, sent)))
    t.sees_line("👍", "1")
    rows = "SELECT * FROM messages WHERE conversation_id = ? ORDER BY rowid"
    t.stored([(sent,)], "SELECT DISTINCT timestamp_ms FROM messages WHERE sender = 'you'")
    before = t.query(rows, ALICE.id)

    t.rules({"method": "remoteDelete", "fail": "network"})
    t.normal_mode()
    _delete_for_everyone(t)
    t.requested("remoteDelete", targetTimestamp=sent)
    t.sees("Message not deleted: Failed to send message")

    def intact():
        t.sees_line("<you>", "here it is")
        t.sees("got the ticket?", "ticket.txt")
        t.sees_line("👍", "1")
        t.stored(before, rows, ALICE.id)
        t.stored([("👍",)], "SELECT emoji FROM reactions")

    intact()
    t.restart()
    t.open_chat(ALICE)
    intact()
    assert os.path.exists(path)


def slow_delete(t):
    """The message stays until signal-cli has confirmed its delete."""
    sent = _send_and_focus(t, ALICE, "wrong chat")
    t.rules({"method": "remoteDelete", "delay": 2})
    _delete_for_everyone(t)
    t.sees("Deleting message for everyone...")
    t.sees_line("<you>", "wrong chat")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)
    t.sees("Message deleted for everyone", "[deleted]")
    t.no_longer_sees("wrong chat")
    t.stored([(1,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)


def _unanswered_delete(t, text):
    """A delete that signal-cli got and has not answered."""
    sent = _send_and_focus(t, ALICE, text)
    t.rules({"method": "remoteDelete", "silent": True})
    _delete_for_everyone(t)
    t.eventually(lambda: t.rpc("request", "remoteDelete"), "a remoteDelete request")
    t.sees("Deleting message for everyone...")
    return sent


def delete_interrupted_by_signal_cli(t):
    """signal-cli dies before it answers a delete: the message is kept."""
    sent = _unanswered_delete(t, "still here")
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.eventually(lambda: len(t.rpc("start")) == 2, "a second signal-cli process")
    t.sees("Message not deleted: signal-cli stopped")
    t.sees_line("<you>", "still here")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<you>", "still here")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)


def delete_interrupted_by_quitting(t):
    """siggy ends before a delete is answered: the message is kept."""
    sent = _unanswered_delete(t, "closed too early")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<you>", "closed too early")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)


def failed_reaction(t):
    """A failed reaction is taken back."""
    sent = _send_and_focus(t, ALICE, "nice weather")
    t.rules({"method": "sendReaction", "fail": "network"})
    t.press("r")
    t.sees("React")
    t.press("1")
    t.requested("sendReaction", targetTimestamp=sent)
    t.sees("Reaction not sent: Failed to send message")
    t.stored([], "SELECT emoji FROM reactions")
    t.no_longer_sees("👍")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<you>", "nice weather")
    t.no_longer_sees("👍")


def failed_reaction_change(t):
    """A reaction that can't be changed or removed is still there."""
    sent = _send_and_focus(t, ALICE, "new bike")
    t.press("r")
    t.sees("React")
    t.press("1")
    t.delivered("sendReaction", targetTimestamp=sent, emoji="👍")
    t.sees_line("👍", "1")
    t.rules({"method": "sendReaction", "fail": "network"})
    for key, params in (("2", {"emoji": "👎"}), ("1", {"emoji": "👍", "remove": True})):
        t.press("r")
        t.sees("React")
        t.press(key)
        t.requested("sendReaction", targetTimestamp=sent, **params)
        t.sees("Reaction not sent: Failed to send message")
        t.stored([("👍",)], "SELECT emoji FROM reactions")
        t.sees_line("👍", "1")
        t.no_longer_sees("👎")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("👍", "1")


def failed_pin(t):
    """A failed pin is taken back, and the chat never says it was pinned."""
    sent = _send_and_focus(t, ALICE, "door code")
    t.rules({"method": "sendPinMessage", "fail": "network"})
    t.press("p")
    t.sees("Forever")
    t.press("Enter")
    t.requested("sendPinMessage", targetTimestamp=sent)
    t.sees("Message not pinned: Failed to send message")
    t.stored([("door code", 0)], "SELECT body, pinned FROM messages")
    t.no_longer_sees("(pinned)")
    t.restart()
    t.open_chat(ALICE)
    t.sees_line("<you>", "door code")
    t.no_longer_sees("pinned")


def failed_group_timer(t):
    """A failed timer change leaves the old timer, also on new messages."""
    t.start()
    t.open_chat(CLUB)
    t.rules({"method": "updateGroup", "fail": "network", "delay": 2})
    t.submit("/disappearing 5m")
    t.submit("sent meanwhile")
    t.delivered("send", groupId=CLUB.id, message="sent meanwhile")
    t.requested("updateGroup", groupId=CLUB.id, expiration=300)
    t.sees("Disappearing messages not changed: Failed to send message")
    timer = "SELECT expiration_timer FROM conversations WHERE id = ?"
    t.stored([(0,)], timer, CLUB.id)
    t.stored([("sent meanwhile", 0)], "SELECT body, expires_in_seconds FROM messages")
    t.restart()
    t.open_chat(CLUB)
    t.sees_line("<you>", "sent meanwhile")
    t.stored([(0,)], timer, CLUB.id)


def failed_group_changes(t):
    """A group that can't be renamed or left stays as it was."""
    t.start()
    t.open_chat(CLUB)
    t.rules({"method": "updateGroup", "fail": "network"}, {"method": "quitGroup", "fail": "network"})
    t.submit("/group")
    t.sees("Rename")
    t.press("n")
    t.sees("Climbing Club")
    t.type(" 2")
    t.press("Enter")
    t.requested("updateGroup", groupId=CLUB.id, name="Climbing Club 2")
    t.sees("Group not renamed: Failed to send message", "╭ #Climbing Club")
    t.no_longer_sees("Club 2")
    t.submit("/group")
    t.sees("Leave")
    t.press("l")
    t.sees("Leave #Climbing Club?")
    t.press("y")
    t.requested("quitGroup", groupId=CLUB.id)
    t.sees("Group not left: Failed to send message", "╭ #Climbing Club")
    t.stored([("Climbing Club",)], "SELECT name FROM conversations WHERE id = ?", CLUB.id)


def failed_block(t):
    """siggy shows a contact as blocked exactly when signal-cli blocks them."""

    def check(expected):
        t.stored([(expected,)], "SELECT blocked FROM conversations WHERE id = ?", ALICE.id)
        assert t.account_state()["contacts"][ALICE.uuid]["blocked"] == bool(expected)

    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "block", "fail": "internal"})
    t.submit("/block")
    t.sees("Not blocked: scripted failure")
    check(0)
    # signal-cli stores a block before it uses the network.
    t.rules({"method": "block", "fail": "network"}, {"method": "unblock", "fail": "network"})
    t.submit("/block")
    t.sees("Blocked, but your other devices were not told: Failed to sync block")
    check(1)
    t.submit("/unblock")
    t.sees("Unblocked, but your other devices were not told: Failed to sync unblock")
    check(0)


def _blocked(t, chat):
    """Whether signal-cli blocks the chat."""
    account = t.account_state()
    state = account["groups"][chat.id] if chat == CLUB else account["contacts"][chat.uuid]
    return state["blocked"]


def block_and_unblock_in_a_row(t):
    """signal-cli runs requests side by side, and here the first one takes
    longer than the second. The last command counts, there and here (#1020)."""
    marked = {ALICE: "Alice x", CAROL: "Carol x", CLUB: "#Climbing Club x"}
    t.start()
    t.rules({"method": "block", "when": BOB.id}, {"method": "block", "delay": 2})
    for chat, mark in marked.items():
        t.open_chat(chat)
        t.submit("/block")
        t.sees(mark)
        t.submit("/unblock")
        t.no_longer_sees(mark)
    # Another chat doesn't wait for them.
    t.open_chat(BOB)
    t.submit("/block")
    t.delivered("block", recipient=[BOB.id])

    def answered(**counts):
        for method, count in counts.items():
            t.eventually(lambda: len(t.rpc("reply", method)) == count, f"{count} answers to {method}")

    answered(block=4, unblock=3)
    t.restart()
    t.sees("Bob x")
    pane = t.pane()
    assert not any(mark in pane for mark in marked.values()), "blocked, but unblocked last"
    assert not any(_blocked(t, chat) for chat in marked) and _blocked(t, BOB)

    # The other way round.
    t.rules({"method": "unblock", "delay": 2})
    t.open_chat(BOB)
    t.submit("/unblock")
    t.no_longer_sees("Bob x")
    t.submit("/block")
    t.sees("Bob x")
    answered(block=6, unblock=4)
    t.restart()
    t.sees("Bob x")
    assert _blocked(t, BOB)


def block_beside_a_slow_unblock(t):
    """A block isn't lost if siggy or signal-cli ends before an unblock is
    answered: it goes out at once."""
    endings = {
        ALICE: lambda: (t.submit("/quit"), t.ends(within=8)),
        CAROL: lambda: (t.kill_signal_cli(stderr="Connection closed unexpectedly"), t.press("C-c"), t.ends(within=8)),
        CLUB: lambda: t.stop(),
    }
    for chat, end in endings.items():
        t.rules()
        t.start()
        t.open_chat(chat)
        t.submit("/block")
        t.eventually(lambda: _blocked(t, chat), f"signal-cli blocks {chat.name}")
        # Done at once, but answered too late.
        t.rules({"method": "unblock", "hold": 30})
        t.submit("/unblock")
        t.eventually(lambda: not _blocked(t, chat), "signal-cli has unblocked the chat")
        t.submit("/block")
        t.eventually(lambda: _blocked(t, chat), f"signal-cli blocks {chat.name} without waiting")
        end()
        t.start()
        t.sees(f"{chat.name} x")
        assert _blocked(t, chat), f"{chat.name} is not blocked"
        t.stop()


def block_again_before_the_answer(t):
    """Block, unblock and block again: the first request is enough."""
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "block", "delay": 3})
    t.submit("/block")
    t.sees("Alice x")
    t.submit("/unblock")
    t.no_longer_sees("Alice x")
    t.submit("/block")
    t.sees("Alice x")
    t.delivered("block", recipient=[ALICE.id])
    t.catch_up(ALICE)
    requests = len(t.rpc("request", "block")), len(t.rpc("request", "unblock"))
    assert requests == (1, 0), f"blocks and unblocks sent: {requests}"
    assert _blocked(t, ALICE)
    t.sees("Alice x")
    t.stored([(1,)], "SELECT blocked FROM conversations WHERE id = ?", ALICE.id)


def unblock_outlasts_signal_cli(t):
    """signal-cli has blocked a chat and dies before it says so. The unblock
    that waits for the answer goes to the next signal-cli, once."""
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "block", "hold": 30}, {"method": "unblock", "delay": 2})
    t.submit("/block")
    t.eventually(lambda: t.rpc("held", "block"), "signal-cli has blocked Alice")
    t.submit("/unblock")
    t.no_longer_sees("Alice x")
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.eventually(lambda: len(t.rpc("start")) == 2, "a new signal-cli")
    t.delivered("unblock", recipient=[ALICE.id])
    t.catch_up(ALICE)
    assert "Alice x" not in t.pane() and not _blocked(t, ALICE)
    assert len(t.rpc("request", "block")) == 1 and len(t.rpc("request", "unblock")) == 1
    t.stored([(0,)], "SELECT blocked FROM conversations WHERE id = ?", ALICE.id)


def error_during_startup_sync(t):
    """An error shows beside the sync's progress, and stays after it."""
    t.start()
    t.open_chat(ALICE)
    sent = t.timestamp()
    t.receive(message(ALICE, sent, "good morning"))
    t.sees("Syncing... (1 messages received)", "good morning")
    t.rules({"method": "sendReaction", "fail": "network"})
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.press("1")
    t.requested("sendReaction", targetTimestamp=sent)
    error = "Reaction not sent: Failed to send message"
    t.sees_line("Syncing...", error)
    t.catch_up(ALICE)
    t.sees_line("Syncing...", error)
    # The sync lasts 10 s, or longer while messages keep coming.
    t.eventually(lambda: "● connected" in t.pane(), "the end of the startup sync", timeout=30)
    t.sees_line("● connected", error)


def group_timer(t):
    """A timer change reaches the group."""
    t.start()
    t.open_chat(CLUB)
    t.submit("/disappearing 5m")
    t.delivered("updateGroup", groupId=CLUB.id, expiration=300)
    assert t.account_state()["groups"][CLUB.id]["expiration"] == 300
    t.stored([(300,)], "SELECT expiration_timer FROM conversations WHERE id = ?", CLUB.id)


def read_receipts_while_down(t):
    """What was read while signal-cli was down gets its receipt afterwards (#946)."""
    t.start()
    unanswered, unsent = t.timestamp(), t.timestamp()
    t.receive(message(ALICE, unanswered, "read me"), message(BOB, unsent, "me too"))
    t.stored([(2,)], "SELECT COUNT(*) FROM messages")
    t.rules({"method": "sendReceipt", "silent": True})
    t.open_chat(ALICE)
    t.eventually(lambda: t.rpc("silent", "sendReceipt"), "a read receipt without an answer")
    t.rules()
    t.signal_cli_exits_on_start(after=1, stderr=ACCOUNT_CHECK, times=1)
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.sees("retrying in")
    t.open_chat(BOB)
    t.sees("● connected")
    t.delivered("sendReceipt", type="read", targetTimestamp=[unanswered])
    t.delivered("sendReceipt", type="read", targetTimestamp=[unsent])


def reconnect(t):
    """siggy starts signal-cli again after a crash and carries on."""
    t.start()
    t.open_chat(ALICE)
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.eventually(lambda: len(t.rpc("start")) == 2, "a second signal-cli process")
    t.receive(message(ALICE, t.timestamp(), "you're back"))
    t.sees_line("<Alice>", "you're back")
    t.submit("I am")
    t.delivered("send", message="I am")
    t.sees_line("○", "<you>", "I am")


ACCOUNT_CHECK = f"Error while checking account {ME.number}: Connection closed!"


def _start_gaps(t):
    """Seconds between the starts of signal-cli so far."""
    starts = [entry["at"] for entry in t.rpc("start")]
    return [later - earlier for earlier, later in zip(starts, starts[1:])]


# The backoff goes up to 30 s, and after that siggy tries every minute. The
# unit tests in src/backend/reconnect.rs cover that with a fake clock.


def start_offline(t):
    """Without a network signal-cli exits at once. siggy starts anyway, instead
    of asking to link again, and connects when the network is back."""
    offline = f"Error while checking account {ME.number}: chat.signal.org"
    t.signal_cli_exits_on_start(stderr=offline, times=2)
    t.start(wait=False)
    t.sees("chat.signal.org", "retrying in 2s (2/6)")
    t.sees("retrying in 4s (3/6)")
    t.sees("● connected")
    t.open_chat(ALICE)
    t.receive(message(ALICE, t.timestamp(), "online again?"))
    t.sees_line("<Alice>", "online again?")


def _old_data(t, stderr):
    """signal-cli has data for the account, and exits like this at every start."""
    directory = os.path.join(t.root, "data", "signal-cli", "data")
    os.makedirs(directory)
    with open(os.path.join(directory, "accounts.json"), "w", encoding="utf-8") as file:
        json.dump({"accounts": [{"path": "123456", "number": ME.number, "uuid": ME.uuid}], "version": 2}, file)
    with open(os.path.join(directory, "123456"), "w", encoding="utf-8") as file:
        file.write("{}")
    t.signal_cli_exits_on_start(stderr=stderr)
    return directory


def _unlinked_with_old_data(t):
    """The phone has removed this device, but signal-cli still has its data."""
    directory = _old_data(t, f"Error while checking account {ME.number}: Authorization failed!")
    t.start(wait=False)
    return directory


def working_link_is_not_reset(t):
    """If signal-cli fails for another reason, the link may still work. Then
    siggy says why and never offers to delete its data."""
    directory = _old_data(t, "WARN  App - first\nConfig file was created by a more recent version")
    t.start(wait=False)
    t.sees("Could not check whether", "Config file was created by a more recent version", "r try again")
    assert "reset" not in t.pane()
    t.press("y")
    t.never(lambda: t.rpc("reset") or t.rpc("link"), "y does something", seconds=1)
    probes = len(t.rpc("probe"))
    t.press("r")
    t.eventually(lambda: len(t.rpc("probe")) > probes, "a second check")
    t.sees("Could not check whether")
    # The problem is solved: no linking needed.
    t.signal_cli_works_again()
    t.press("r")
    t.sees("● connected")
    assert not t.rpc("link") and not t.rpc("reset")
    assert os.path.exists(os.path.join(directory, "123456"))


def relink_resets_old_data(t):
    """Linking again offers to clear the data of the earlier link first, so that
    signal-cli can't send old account details back to the phone."""
    _unlinked_with_old_data(t)
    t.sees("data of an earlier link", ME.number, "y reset")
    t.press("Enter")
    t.never(lambda: t.rpc("link") or t.rpc("reset"), "Enter decides something", seconds=1)
    t.press("y")
    t.sees("● connected")
    assert [entry["reused"] for entry in t.rpc("link")] == [False]
    t.open_chat(ALICE)


def relink_keeps_old_data(t):
    """Whoever wants to keep the old data can."""
    _unlinked_with_old_data(t)
    t.sees("data of an earlier link")
    t.press("n")
    t.sees("● connected")
    assert not t.rpc("reset")
    assert [entry["reused"] for entry in t.rpc("link")] == [True]


def relink_reset_fails(t):
    """If the old data can't be cleared, siggy says why and doesn't link on top
    of it by itself."""
    directory = _unlinked_with_old_data(t)
    t.sees("data of an earlier link")
    os.chmod(directory, 0o555)
    try:
        t.press("y")
        t.sees("Could not reset it: Deletion error: Permission denied", "y reset")
        t.never(lambda: t.rpc("link"), "siggy links anyway", seconds=1)
    finally:
        os.chmod(directory, 0o755)
    t.press("y")
    t.sees("● connected")
    assert [entry["reused"] for entry in t.rpc("link")] == [False]


def signal_cli_keeps_exiting(t):
    """siggy backs off, says why, and never calls itself connected."""
    # 0.8 s: longer than siggy's own check for a process that dies at once.
    t.signal_cli_exits_on_start(after=0.8, stderr=f"{ACCOUNT_CHECK}\n")
    t.start(wait=False)
    t.sees("● connecting")
    for delay, attempt in ((2, 2), (4, 3)):
        # The number of the account is masked.
        t.sees("Connection closed!", "account +1***...100", f"retrying in {delay}s ({attempt}/6)")
        t.sees(f"● reconnecting ({attempt}/6)")
    t.sees("retrying in 8s (4/6)")
    t.no_longer_sees("● connected")
    first, second = _start_gaps(t)
    assert 2.8 <= first < 4.5 and 4.8 <= second < 6.5, (first, second)


def signal_cli_recovers(t):
    """After a few failed starts everything works again, and nothing typed
    meanwhile is lost silently."""
    t.start()
    t.open_chat(ALICE)
    t.signal_cli_exits_on_start(after=1.5, stderr=ACCOUNT_CHECK, times=2)
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.sees("● reconnecting (1/6)")
    t.submit("while it starts")
    t.sees_line("◌", "<you>", "while it starts")
    t.sees("retrying in 2s (2/6)")
    t.sees_line("✗", "<you>", "while it starts")
    t.sees("retrying in 4s (3/6)")
    t.submit("while it is down")
    t.sees_line("✗", "<you>", "while it is down")

    t.sees("● connected")
    started = t.rpc("start")[-1]["at"]
    for method in ("listContacts", "listGroups", "listIdentities"):
        # The first reply already means connected; the others follow.
        t.eventually(
            lambda: any(entry["at"] > started for entry in t.rpc("reply", method)), f"a new {method} reply"
        )
    t.receive(message(ALICE, t.timestamp(), "you're back"))
    t.sees_line("<Alice>", "you're back")
    t.submit("I am")
    t.delivered("send", message="I am")
    t.sees_line("○", "<you>", "I am")
    # The failed ones were not sent behind the user's back.
    assert len(t.rpc("request", "send")) == 1


def actions_while_signal_cli_is_down(t):
    """What fails because signal-cli is down is undone at once, and siggy
    still says so when it is back."""
    sent = _send_and_focus(t, ALICE, "are you there?")
    t.signal_cli_exits_on_start(after=2.5, stderr=ACCOUNT_CHECK, times=2)
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.sees("● reconnecting (1/6)")
    # signal-cli never gets to this one.
    t.press("r")
    t.sees("React")
    t.press("1")
    t.stored([("👍",)], "SELECT emoji FROM reactions")
    t.sees("retrying in 2s (2/6)")
    t.stored([], "SELECT emoji FROM reactions")
    t.sees_line("● reconnecting (2/6)", "Reaction not sent: signal-cli stopped")
    t.sees("retrying in 4s (3/6)")
    _delete_for_everyone(t)
    t.sees("Message not deleted: signal-cli is not running")
    t.sees_line("● connected", "Message not deleted: signal-cli is not running")
    t.sees_line("<you>", "are you there?")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)
    # Neither was sent behind the user's back, and both work again.
    assert not t.rpc("request", "sendReaction") and not t.rpc("request", "remoteDelete")
    _delete_for_everyone(t)
    t.delivered("remoteDelete", targetTimestamp=sent)
    t.sees("Message deleted for everyone", "[deleted]")


def signal_cli_keeps_dying(t):
    """A signal-cli that answers and dies, again and again, is restarted at
    once only the first time."""
    t.start()
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    for delay, attempt in ((2, 2), (4, 3)):
        t.eventually(lambda: len(t.rpc("start")) == attempt, f"start {attempt} of signal-cli")
        t.sees("● connected")
        t.kill_signal_cli(stderr="Connection closed unexpectedly")
        t.sees("Connection closed unexpectedly", f"retrying in {delay}s ({attempt}/6)")
    t.eventually(lambda: len(t.rpc("start")) == 4, "another start of signal-cli")
    t.sees("● connected")
    first, second, third = _start_gaps(t)
    assert first < 2 <= second < 4 <= third, (first, second, third)


def outdated_signal_cli(t):
    """An old signal-cli connects as usual, so siggy says that it is outdated."""
    t.account(version="0.14.0")
    t.start()
    t.sees_line("● connected", "signal-cli 0.14.0 is outdated: update it to 0.14.5 or newer")


def current_signal_cli(t):
    """A recent signal-cli isn't warned about."""
    t.start()
    t.eventually(lambda: t.rpc("reply", "version"), "siggy asks for the version")
    t.open_chat(CLUB)
    assert "outdated" not in t.pane()


def resend_failed_message(t):
    """A failed message is sent again as it was, once, also after a restart."""
    path = os.path.join(t.home, "ticket.txt")
    with open(path, "w", encoding="utf-8") as file:
        file.write("seat 12")
    recorded = "SELECT path FROM outgoing_attachments"
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "send", "fail": "network"})
    t.submit("/attach")
    t.sees("ticket.txt")
    t.press("Enter")
    t.sees("[doc: ticket.txt] >")
    t.submit("the *last* one")
    first = t.requested("send", message="the last one")
    assert "error" in first
    t.sees_line("✗", "<you>", "the last one")
    t.stored([(path,)], recorded)

    t.restart()
    t.open_chat(ALICE)
    t.sees_line("✗", "<you>", "the last one")
    _resend(t)
    t.eventually(lambda: len(t.rpc("reply", "send")) == 2, "the resend is answered")
    t.sees_line("✗", "<you>", "the last one")
    t.stored([(path,)], recorded)

    t.rules()
    _resend(t)
    t.sees_line("○", "<you>", "the last one")
    sent = [request["params"] for request in t.rpc("request", "send")]
    assert len(sent) == 3 and sent[0] == sent[1] == sent[2], sent
    assert sent[0]["attachment"] == [path] and sent[0]["textStyle"], sent[0]
    t.stored([], recorded)
    t.stored([(1,)], "SELECT COUNT(*) FROM messages")
    t.press("Enter")
    t.sees("Actions", "Forward")
    assert "Resend" not in t.pane()


def resend_without_the_file(t):
    """Without its file only a caption is sent again, and siggy says so."""
    path = os.path.join(t.home, "ticket.txt")
    with open(path, "w", encoding="utf-8") as file:
        file.write("seat 12")
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "send", "fail": "network"})
    t.submit("/attach")
    t.sees("ticket.txt")
    t.press("Enter")
    t.sees("[doc: ticket.txt] >")
    t.submit("look")
    t.sees_line("✗", "<you>", "look")
    os.remove(path)
    t.rules()
    _resend(t)
    t.sees("resent without [attachment: ticket.txt]: the file is gone")
    t.sees_line("○", "<you>", "look")
    first, again = (request["params"] for request in t.rpc("request", "send"))
    assert first["attachment"] == [path] and again["message"] == "look", again
    assert "attachment" not in again, again


def _resend(t):
    """Send the selected message again."""
    t.normal_mode()
    t.press("Enter")
    t.sees("Actions", "Resend")
    t.press("s")
    t.no_longer_sees("Actions")


def partly_failed_send(t):
    """A group message that missed someone says whom, and why."""
    t.start()
    t.open_chat(CLUB)
    t.rules({"method": "send", "fail": "untrusted", "to": BOB.uuid})
    t.submit("climbing at 6")
    t.delivered("send", message="climbing at 6")
    t.sees_line("○", "<you>", "climbing at 6")
    t.sees("Not delivered to 1 of ", "the safety number of Bob changed, check it in /verify")


def failed_edit(t):
    """A failed edit is undone here, and what was typed is kept."""
    query = "SELECT body, is_edited FROM messages"
    t.start()
    t.open_chat(ALICE)
    t.submit("see you at 5")
    t.delivered("send", message="see you at 5")
    t.normal_mode()
    t.rules({"method": "send", "fail": "network"})
    t.press("e")
    t.no_longer_sees("Press i to type")
    t.press("BSpace")
    t.type("7")
    t.press("Enter")
    assert "error" in t.requested("send", message="see you at 7")
    t.sees("Edit not sent: Signal could not be reached for Alice")
    t.sees_line("<you>", "see you at 5")
    t.stored([("see you at 5", 0)], query)
    # It is back in the composer, so Enter tries again.
    t.sees("see you at 7")
    t.rules()
    t.press("Enter")
    t.sees_line("<you>", "(edited)", "see you at 7")
    t.stored([("see you at 7", 1)], query)
