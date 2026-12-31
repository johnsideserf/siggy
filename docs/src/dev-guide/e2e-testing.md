# End-to-end Tests

`scripts/e2e/` runs the real siggy binary in tmux against a strict fake
signal-cli. Each scenario checks what the user sees, what siggy stores in
SQLite and what it asks signal-cli to do. This catches what unit tests with
hand-written fixtures miss: a wrong parameter, a frame signal-cli really
sends, a change that is gone after a restart.

## Running

You need Linux, tmux and Python 3.10 or later. There is nothing to install
with pip.

```sh
python3 scripts/e2e/run.py               # build siggy, run everything
python3 scripts/e2e/run.py poll edit     # only scenarios with these in their name
python3 scripts/e2e/run.py --list
python3 scripts/e2e/test_fake.py         # tests of the fake itself
```

Every scenario gets its own HOME, XDG dirs and account in a temp dir, and the
tmux server is private to the run. Your own siggy, signal-cli and tmux are
never touched, and nothing is left behind.

A failed scenario prints the reason, the last screen and every request, reply
and frame. Add `--keep` to keep the temp dir with the databases.

| Variable | Default | Use |
|---|---|---|
| `SIGGY_E2E_TIMEOUT` | `10` | seconds a check may take; raise it on a slow machine |
| `SIGGY_E2E_TMUX_SOCKET` | `rel` | name of the private tmux socket |

## Ground truth is the signal-cli source

The fake copies signal-cli 0.14.10 as its source code defines it, **not** as
our fixtures or siggy's own code expect it. When you add something to the
fake, read the Java class first and name it in a comment:

| File | Copied from |
|---|---|
| `commands.py` | `org.asamk.signal.commands`: which params each command reads, and how |
| `records.py` | `org.asamk.signal.json`: every key a record writes, nulls included |
| `account.py` | what the commands do, and the errors they return |

It rejects unknown methods, missing values and wrong types with signal-cli's
own error codes. Params that signal-cli would silently ignore, and rejected
requests the scenario didn't ask for, fail the scenario as well.

If siggy starts using another method or param, the scenario fails until you
add it to `commands.py`.

## Adding a scenario

A scenario is a function in `scripts/e2e/scenarios/`. Every public function
there is run.

```python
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
```

- `t.sees`, `t.stored`, `t.requested` and `t.delivered` wait until they hold.
  Don't use `time.sleep`.
- To check that something did *not* happen, call `t.catch_up(chat)` first. It
  waits until siggy has handled everything sent so far.
- `t.rules(...)` makes the fake delay, fail or never answer a method.
  `t.kill_signal_cli()` ends it, and `t.signal_cli_exits_on_start(...)` makes
  its next starts fail before it answers anything.
- A rule with `hold` runs the request at once and answers late, with what is out
  of date by then. `delay` runs it late.
- `t.phone_blocks(ALICE, CLUB)` and `t.phone_unblocks(...)` block and unblock
  people and groups on the phone. signal-cli only announces the first.
- `t.group_changes(group, by=ALICE, expiration=3600)` changes a group on the
  server as one of its members and sends the update signal-cli would.
- `t.run("--send", ALICE.number, "hi")` runs siggy without its TUI until it
  ends, and returns its exit code and output. `t.config_file(...)` writes a
  file next to `config.toml`, like `triggers.toml`.
- `t.ends(within=8)` waits until siggy has ended by itself, and returns how long
  that took. Call it after `/quit`; `t.start()` then starts siggy again.
- `CAROL` has no phone number, only a uuid, like many real contacts. Cover her
  as well as `ALICE`.
- Use only the people in `records.py`, or other numbers from the fictional
  range +1 202 555 0100 to 0199.

## Known bugs (xfail)

A scenario for an open bug says so right before the first check that the bug
breaks:

```python
    t.xfail(1234)  # the issue's number
    t.sees_line("<Alice>", "(edited)", "draft three")
```

From that line on, a failed check is reported as `xfail` and the run stays
green. Before it, a failure is a failure, and so is a crash of siggy anywhere.

If the scenario reaches its end, it is an `XPASS` and **fails the run**. So a
PR that fixes a bug must also remove its `t.xfail(...)` line, which turns the
scenario into a regression test.

Some bugs make signal-cli reject a request. Name the method in the same line,
`t.xfail(1234, rejects=["sendReceipt"])`, so that this exception goes away
with the marker.
