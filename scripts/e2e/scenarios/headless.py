"""The command-line modes without a TUI: --send, --receive and --watch."""

import threading

from records import ALICE, BOB, CAROL, Group, message

PLUS = Group("+3Rk0w6Yb1mPz9sQeT5uVhXaCdEfGjKlMnOpQrStUv8=", "Plus Club", (ALICE, BOB))


def send_leaves_messages_on_the_server(t):
    """What arrives while --send runs is still there for siggy (#930)."""
    t.receive(message(ALICE, t.timestamp(), "did you see this"))
    done = t.run("--send", BOB.number, "build passed")
    assert (done.returncode, done.stdout) == (0, "sent\n"), done
    t.delivered("send", message="build passed", recipient=[BOB.number])
    t.start()
    t.open_chat(ALICE)
    t.sees_line("<Alice>", "did you see this")


def send_to_ids_from_the_list(t):
    """--send takes every id that --list prints (#930)."""
    t.account(groups=(PLUS,))
    t.receive(message(CAROL, t.timestamp(), "hi"))
    t.start()
    t.eventually(lambda: t.query("SELECT 1 FROM messages"), "the message is stored")
    t.stop()
    ids = {line.split("\t")[-1] for line in t.run("--list").stdout.splitlines()}
    assert {CAROL.uuid, PLUS.id} <= ids, ids
    for chat, target in ((CAROL, {"recipient": [CAROL.uuid]}), (PLUS, {"groupId": PLUS.id})):
        done = t.run("--send", chat.id, f"for {chat.name}")
        assert done.returncode == 0, done
        t.delivered("send", message=f"for {chat.name}", **target)


def headless_modes_say_why_they_stopped(t):
    """When signal-cli dies, every mode exits with 1 and its reason (#930)."""
    t.config_file("triggers.toml", '[[trigger]]\nmatch = "ping"\nreply = "pong"\n')
    t.signal_cli_exits_on_start(code=3, stderr="Error while checking account: Connection closed!")
    for options in (["--receive"], ["--watch"], ["--send", ALICE.number, "hello"]):
        done = t.run(*options)
        assert done.returncode == 1, f"{options}: {done}"
        assert "Connection closed!" in done.stderr, f"{options}: {done}"


def watch_reports_what_happened(t):
    """--watch only calls a reply sent once it is (#930)."""
    t.config_file("triggers.toml", '[[trigger]]\nmatch = "ping"\nreply = "pong"\nrate_limit_secs = 0\n')
    t.rules({"method": "send", "when": BOB.number, "fail": "network"})
    done = []
    watch = threading.Thread(target=lambda: done.append(t.run("--watch")))
    watch.start()
    t.eventually(lambda: t.rpc("start"), "--watch starts signal-cli")
    for person in (ALICE, BOB):
        t.receive(message(person, t.timestamp() + 1000, "ping"))
        t.requested("send", message="pong", recipient=[person.number])
    t.kill_signal_cli(code=0)
    watch.join()
    [done] = done
    assert done.returncode == 0, done
    assert f"reply\t{ALICE.number}\tpong" in done.stdout, done
    assert BOB.number not in done.stdout, done
    assert f"reply to {BOB.number} failed" in done.stderr, done
