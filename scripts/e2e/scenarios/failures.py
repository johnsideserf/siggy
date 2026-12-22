"""When signal-cli says no, is slow, or dies."""

from records import ALICE, CLUB, ME, message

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
