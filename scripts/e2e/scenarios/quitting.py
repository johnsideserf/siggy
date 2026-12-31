"""What siggy finishes before it quits (#1042)."""

from records import ALICE, BOB, CAROL, CLUB, message

from .failures import FAILED, _blocked, _delete_for_everyone

NOTICE = "Finishing what was sent. Quit again to stop now."
# Longer than an end at once takes on a slow machine, shorter than the wait.
AT_ONCE = 3
STATUS = "SELECT status FROM messages WHERE body = ?"


def quit_right_after_a_message(t):
    """A message sent right before /quit is sent, once, and shows as sent."""
    t.rules({"method": "send", "delay": 1.5})
    for chat in (ALICE, CAROL, CLUB):
        t.start()
        t.open_chat(chat)
        t.submit(f"last words to {chat.name}")
        t.submit("/quit")
        t.ends(within=8)
        t.start()
        t.open_chat(chat)
        t.sees_line("○", "<you>", f"last words to {chat.name}")
        t.stop()
    sent = [request["params"]["message"] for request in t.rpc("request", "send")]
    assert sent == [f"last words to {chat.name}" for chat in (ALICE, CAROL, CLUB)], sent


def quit_right_after_an_edit_and_a_delete(t):
    """An edit and a delete right before /quit happen, there and here."""
    t.start()
    t.open_chat(ALICE)
    for text in ("wrong chat", "lunch at noon"):
        t.submit(text)
        t.delivered("send", message=text)
        t.sees_line("○", "<you>", text)
    t.rules({"method": "send", "delay": 1.5}, {"method": "remoteDelete", "delay": 2.5})
    t.normal_mode()
    t.press("e")
    t.no_longer_sees("Press i to type")
    t.submit(" sharp")
    t.sees_line("<you>", "(edited)", "lunch at noon sharp")
    t.normal_mode()
    # The first one focuses the newest message.
    t.press("k", "k")
    _delete_for_everyone(t)
    t.sees("Deleting message for everyone...")
    t.press("C-c")
    t.ends(within=8)
    t.start()
    t.open_chat(ALICE)
    t.sees_line("[deleted]")
    t.no_longer_sees("wrong chat")
    t.sees_line("○", "<you>", "(edited)", "lunch at noon sharp")
    assert len(t.rpc("reply", "remoteDelete")) == 1
    assert len(t.rpc("reply", "send")) == 3


def quit_right_after_a_block(t):
    """A block right before /quit happens."""
    t.start()
    t.rules({"method": "block", "delay": 1.5})
    for chat in (ALICE, CAROL, CLUB):
        t.open_chat(chat)
        t.submit("/block")
        t.sees(f"{chat.name} x")
    t.submit("/quit")
    t.ends(within=8)
    lost = [chat.name for chat in (ALICE, CAROL, CLUB) if not _blocked(t, chat)]
    assert not lost, f"not blocked: {lost}"
    t.start()
    t.sees("Alice x", "Carol x", "Climbing Club x")
    t.stored([(3,)], "SELECT count(*) FROM conversations WHERE blocked = 1")


def quit_with_an_unblock_that_waits(t):
    """/block, /unblock, /quit: the unblock waits for the block, and siggy
    for both."""
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "block", "hold": 1.5}, {"method": "unblock", "delay": 1})
    t.submit("/block")
    t.sees("Alice x")
    t.eventually(lambda: t.rpc("held", "block"), "signal-cli has blocked Alice")
    t.submit("/unblock")
    t.no_longer_sees("Alice x")
    t.submit("/quit")
    t.ends(within=8)
    assert not _blocked(t, ALICE), "still blocked"
    assert len(t.rpc("reply", "unblock")) == 1
    t.start()
    t.open_chat(ALICE)
    t.no_longer_sees("Alice x")
    t.stored([(0,)], "SELECT blocked FROM conversations WHERE id = ?", ALICE.id)


def quit_beside_an_automatic_reply(t):
    """A message that comes in while siggy finishes is kept, and gets its reply."""
    t.config_file("triggers.toml", '[[trigger]]\nmatch = "ping"\nreply = "pong"\nrate_limit_secs = 0\n')
    t.start()
    t.open_chat(BOB)
    t.rules({"method": "send", "when": "pong", "delay": 2}, {"method": "send", "delay": 1})
    t.submit("bye")
    t.submit("/quit")
    t.receive(message(ALICE, t.timestamp(), "ping"))
    t.ends(within=8)
    sent = [reply["reply"]["result"]["timestamp"] for reply in t.rpc("reply", "send")]
    assert len(sent) == 2, "no automatic reply"
    t.start()
    t.open_chat(ALICE)
    t.sees_line("<Alice>", "ping")
    t.sees_line("○", "<you>", "pong")


def quit_without_an_answer(t):
    """siggy gives up after 5 seconds. What nobody confirmed shows as failed,
    or as it was before."""
    t.start()
    t.open_chat(ALICE)
    t.submit("draft one")
    t.sees_line("○", "<you>", "draft one")
    t.rules({"method": "send", "silent": True}, {"method": "sendReaction", "silent": True})
    t.normal_mode()
    t.press("r")
    t.sees("React")
    t.press("1")
    t.sees_line("👍", "1")
    t.press("e")
    t.no_longer_sees("Press i to type")
    t.submit(" and two")
    t.sees_line("<you>", "(edited)", "draft one and two")
    t.submit("lost")
    t.sees_line("◌", "<you>", "lost")
    t.submit("/quit")
    t.sees(NOTICE)
    # Nothing new is accepted any more, typed or pasted.
    t.press("h", "e", "y", "Enter")
    t.workspace.tmux("set-buffer", "-b", t.name, "pasted")
    t.workspace.tmux("paste-buffer", "-p", "-b", t.name, "-t", f"={t.name}:")
    t.never(lambda: "hey" in t.pane() or "pasted" in t.pane(), "new input", seconds=0.5)
    took = t.ends(within=8)
    assert took > 3.5, f"siggy ended after {took:.1f} s"
    t.start()
    t.open_chat(ALICE)
    t.sees_line("✗", "<you>", "lost")
    t.stored([("draft one", 0), ("lost", 0)], "SELECT body, is_edited FROM messages ORDER BY body")
    t.stored([], "SELECT emoji FROM reactions")


def quit_twice(t):
    """While siggy finishes something, each way to quit ends it at once."""
    t.rules({"method": "send", "silent": True})
    ways = (["C-c"], [*"/q", "Enter"], [*"/quit", "Enter"], [*"/exit", "Enter"], [*":q", "Enter"])
    for number, again in enumerate(ways):
        t.start()
        t.open_chat(ALICE)
        t.submit(f"lost {number}")
        t.sees_line("◌", "<you>", f"lost {number}")
        t.press("C-c")
        t.sees(NOTICE)
        t.press(*again)
        t.ends(within=AT_ONCE)
        t.stored([(FAILED,)], STATUS, f"lost {number}")


def quit_with_nothing_on_its_way(t):
    """Then siggy ends at once, whatever else signal-cli was asked for."""
    t.start()
    t.open_chat(ALICE)
    t.submit("hello")
    t.sees_line("○", "<you>", "hello")
    background = ("sendTyping", "sendSyncRequest", "listContacts", "listGroups")
    t.rules(*({"method": method, "silent": True} for method in background))
    t.submit("bye")
    t.sees_line("○", "<you>", "bye")
    t.eventually(lambda: t.rpc("silent", "sendTyping"), "a typing indicator without an answer")
    t.submit("/quit")
    t.ends(within=AT_ONCE)
    t.start(wait=False)
    t.eventually(lambda: t.rpc("silent", "listContacts"), "a contact list without an answer")
    t.press("C-c")
    t.ends(within=AT_ONCE)


def quit_while_signal_cli_dies(t):
    """No answer can come any more: siggy ends, and starts no other one."""
    t.start()
    t.open_chat(ALICE)
    t.rules({"method": "send", "silent": True}, {"method": "block", "silent": True})
    t.submit("lost")
    t.sees_line("◌", "<you>", "lost")
    # The unblock waits, and would go to the next signal-cli.
    t.submit("/block")
    t.sees("Alice x")
    t.submit("/unblock")
    t.no_longer_sees("Alice x")
    t.submit("/quit")
    t.sees(NOTICE)
    t.kill_signal_cli(stderr="Connection closed unexpectedly")
    t.ends(within=AT_ONCE)
    assert len(t.rpc("start")) == 1, "another signal-cli was started"
    t.stored([(FAILED,)], STATUS, "lost")


def quit_the_demo(t):
    """The demo sends nothing, so it has nothing to finish."""
    t.start(wait=False, options=["--demo"])
    t.sees("[INSERT]")
    t.submit("hello demo")
    t.sees_line("<you>", "hello demo")
    t.submit("/block")
    t.submit("/quit")
    t.ends(within=AT_ONCE)
