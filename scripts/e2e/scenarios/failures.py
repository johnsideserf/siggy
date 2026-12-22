"""When signal-cli says no, is slow, or dies."""

from records import ALICE, CLUB, message

FAILED = 1  # siggy's MessageStatus


def failed_sends(t):
    """A send that nobody got is marked failed, whatever the reason."""
    t.start()
    t.open_chat(ALICE)
    for reason, code in (("network", -1), ("untrusted", -4), ("rate-limit", -5)):
        t.rules({"method": "send", "fail": reason})
        t.submit(f"lost to {reason}")
        error = t.requested("send", message=f"lost to {reason}")["error"]
        assert error["code"] == code and error["data"]["response"]["results"]
        t.sees_line("✗", "<you>", f"lost to {reason}")
        t.stored([(FAILED,)], "SELECT status FROM messages WHERE body = ?", f"lost to {reason}")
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


def _send_and_focus(t, chat, text):
    """Send a message and select it. Returns its timestamp."""
    t.start()
    t.open_chat(chat)
    t.submit(text)
    sent = t.delivered("send", message=text)["timestamp"]
    t.stored([(sent,)], "SELECT timestamp_ms FROM messages")
    t.normal_mode()
    return sent


def failed_delete(t):
    """A failed delete for everyone leaves the message in place."""
    sent = _send_and_focus(t, ALICE, "too late")
    t.rules({"method": "remoteDelete", "fail": "network"})
    t.press("d", "d")
    t.sees("for everyone")
    t.press("y")
    t.requested("remoteDelete", targetTimestamp=sent)
    t.catch_up(ALICE)
    t.xfail(916)
    t.sees_line("<you>", "too late")
    t.stored([(0,)], "SELECT is_deleted FROM messages WHERE timestamp_ms = ?", sent)


def failed_reaction(t):
    """A failed reaction is taken back."""
    sent = _send_and_focus(t, ALICE, "nice weather")
    t.rules({"method": "sendReaction", "fail": "network"})
    t.press("r")
    t.sees("React")
    t.press("1")
    t.requested("sendReaction", targetTimestamp=sent)
    t.catch_up(ALICE)
    t.xfail(916)
    t.stored([], "SELECT emoji FROM reactions")
    t.no_longer_sees("👍")


def failed_pin(t):
    """A failed pin is taken back."""
    sent = _send_and_focus(t, ALICE, "door code")
    t.rules({"method": "sendPinMessage", "fail": "network"})
    t.press("p")
    t.sees("Forever")
    t.press("Enter")
    t.requested("sendPinMessage", targetTimestamp=sent)
    t.catch_up(ALICE)
    t.xfail(916)
    t.stored([(0,)], "SELECT pinned FROM messages WHERE timestamp_ms = ?", sent)
    t.no_longer_sees("(pinned)")


def failed_group_timer(t):
    """A failed timer change leaves the old timer."""
    t.start()
    t.open_chat(CLUB)
    t.rules({"method": "updateGroup", "fail": "network"})
    t.submit("/disappearing 5m")
    t.requested("updateGroup", groupId=CLUB.id, expiration=300)
    t.open_chat(ALICE)
    t.catch_up(ALICE)
    t.xfail(916)
    t.stored([(0,)], "SELECT expiration_timer FROM conversations WHERE id = ?", CLUB.id)


def group_timer(t):
    """A timer change reaches the group."""
    t.start()
    t.open_chat(CLUB)
    t.submit("/disappearing 5m")
    t.delivered("updateGroup", groupId=CLUB.id, expiration=300)
    assert t.account_state()["groups"][CLUB.id]["expiration"] == 300
    t.stored([(300,)], "SELECT expiration_timer FROM conversations WHERE id = ?", CLUB.id)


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


def signal_cli_keeps_exiting(t):
    """siggy backs off and says why when signal-cli can't stay up."""
    reason = "Error while checking account: Connection closed!"
    # Longer than siggy's own check for a process that dies at once.
    t.signal_cli_exits_on_start(after=0.8, stderr=reason)
    t.start(wait=False)
    t.eventually(lambda: len(t.rpc("start")) >= 2, "a second signal-cli process")
    t.xfail(918)
    t.never(lambda: len(t.rpc("start")) >= 7, "7 starts of signal-cli in 12 s", seconds=12)
    t.sees("Connection closed!")
    t.no_longer_sees("● connected")
