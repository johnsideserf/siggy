"""Runs one real siggy per scenario, in tmux, against the fake signal-cli.

A scenario gets a `Session` and checks three things: what the user sees (the
tmux pane), what siggy stored (its SQLite file) and what it asked signal-cli to
do (the fake's RPC log). Every check polls until it holds or times out, so
there are no fixed sleeps to tune.
"""

import json
import os
import shlex
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time

from account import new_state
from records import ALICE, BOB, CAROL, CLUB, ME, Group, blocks_sync, group_update, message

HERE = os.path.dirname(os.path.abspath(__file__))
SOCKET = os.environ.get("SIGGY_E2E_TMUX_SOCKET", "rel")
# Seconds a check may take. Raise it on a slow machine.
TIMEOUT = float(os.environ.get("SIGGY_E2E_TIMEOUT", "10"))
POLL = 0.05
WIDTH, HEIGHT = 130, 36

# Params siggy sends that signal-cli does not read. Harmless; anything new here
# is probably a typo or a param of another command, so it fails the scenario.
KNOWN_IGNORED = {("sendUnpinMessage", "pinDuration")}

TMUX_CONFIG = """\
set -s exit-empty off
set -s escape-time 0
set -g remain-on-exit on
set -g status off
set -g default-terminal tmux-256color
"""


class CheckFailed(Exception):
    """An expectation about siggy did not hold."""


class SiggyExited(Exception):
    """siggy is gone although the scenario did not stop it. Never an xfail."""


class Workspace:
    """Everything one run creates: a temp dir and a tmux server inside it."""

    def __init__(self, siggy):
        self.siggy = siggy
        self.closed = False
        self.root = tempfile.mkdtemp(prefix="siggy-e2e-")
        config = os.path.join(self.root, "tmux.conf")
        with open(config, "w", encoding="utf-8") as file:
            file.write(TMUX_CONFIG)
        # The socket lives in our temp dir, so this server is ours alone.
        try:
            self.tmux("-f", config, "start-server")
        except (OSError, RuntimeError):
            shutil.rmtree(self.root)
            print("Could not start tmux. A very long TMPDIR does not fit a socket path.", file=sys.stderr)
            raise

    def tmux(self, *arguments):
        if self.closed:  # interrupted: a new session would start a new server
            raise RuntimeError("the run is over")
        environment = {**os.environ, "TMUX_TMPDIR": self.root}
        environment.pop("TMUX", None)
        done = subprocess.run(
            ["tmux", "-L", SOCKET, *arguments], env=environment, capture_output=True, text=True
        )
        if done.returncode != 0:
            raise RuntimeError(f"tmux {shlex.join(arguments)}: {done.stderr.strip()}")
        return done.stdout

    def leftovers(self):
        """Processes that mention our temp dir, i.e. a siggy or a fake."""
        listing = subprocess.run(["ps", "-ww", "-eo", "pid=,args="], capture_output=True, text=True).stdout
        rows = [line.strip().split(None, 1) for line in listing.splitlines()]
        return {int(row[0]): row[1] for row in rows if len(row) == 2 and self.root in row[1]}

    def close(self, keep=False):
        """Stop everything. Returns the processes that had to be killed."""
        try:
            self.tmux("kill-server")
        except RuntimeError:
            pass  # already gone
        self.closed = True
        deadline = time.monotonic() + 5
        while self.leftovers() and time.monotonic() < deadline:
            time.sleep(POLL)
        stuck = self.leftovers()
        for pid in stuck:
            try:
                os.kill(pid, 9)
            except ProcessLookupError:
                pass
        if not keep:
            shutil.rmtree(self.root, ignore_errors=True)
        return stuck


class Session:
    """One siggy with its own HOME, XDG dirs, database and signal-cli account."""

    def __init__(self, workspace, name):
        self.workspace = workspace
        self.name = name
        self.root = os.path.join(workspace.root, name)
        self.home = self._mkdir("home")
        self.downloads = self._mkdir("downloads")
        self.fake_dir = self._mkdir("fake")
        self.known_bug = None
        self.allowed_errors = set()
        self.running = False
        self._last_timestamp = 0
        self.account()

    def _mkdir(self, *parts):
        path = os.path.join(self.root, *parts)
        os.makedirs(path, exist_ok=True)
        return path

    # --- Setup, before start() ---

    def account(self, contacts=(ALICE, BOB, CAROL), groups=(CLUB,), strangers=(), profile=None, version=None, timers=None, unsynced=()):
        """Replace the default account state behind the fake. `timers` are the
        contacts' disappearing-message timers, {person: seconds}. `unsynced`
        people are contacts once the phone has sent its list."""
        state = new_state(ME, contacts, groups, strangers, unsynced)
        state["profile"].update(profile or {})
        for person, seconds in (timers or {}).items():
            state["contacts"][person.uuid]["expiration"] = seconds
        state["version"] = version or state["version"]
        stored = {"account": state, "rules": [], "exit_on_start": None, "inbox_read": 0}
        self._write(os.path.join(self.fake_dir, "state.json"), json.dumps(stored))

    @staticmethod
    def _write(path, text):
        with open(path, "w", encoding="utf-8") as file:
            file.write(text)

    # --- Running siggy ---

    def _command(self, *options):
        """The command line of this session's siggy."""
        config_dir = self._mkdir("config", "siggy")
        signal_cli = os.path.join(self.root, "signal-cli")
        # -B: no __pycache__ in the repo.
        fake = [sys.executable, "-B", os.path.join(HERE, "fake_signal_cli.py"), "--dir", self.fake_dir]
        self._write(signal_cli, f'#!/bin/sh\nexec {shlex.join(fake)} "$@"\n')
        os.chmod(signal_cli, 0o755)
        config = os.path.join(config_dir, "config.toml")
        if not os.path.exists(config):
            values = {"account": ME.number, "signal_cli_path": signal_cli, "download_dir": self.downloads}
            self._write(config, "".join(f"{key} = {json.dumps(value)}\n" for key, value in values.items()))
        # Nothing is inherited, so a developer's own setup can't leak in.
        environment = {
            "HOME": self.home,
            "XDG_CONFIG_HOME": os.path.join(self.root, "config"),
            "XDG_DATA_HOME": self._mkdir("data"),
            "XDG_STATE_HOME": self._mkdir("state"),
            "XDG_CACHE_HOME": self._mkdir("cache"),
            "XDG_RUNTIME_DIR": self._mkdir("runtime"),
            "TMPDIR": self._mkdir("tmp"),
            "PATH": "/usr/bin:/bin",
            "LANG": "C.UTF-8",
            "TERM": "tmux-256color",
            "TZ": "UTC",
            "RUST_BACKTRACE": "1",
        }
        command = ["env", "-i", *(f"{key}={value}" for key, value in environment.items())]
        return [*command, self.workspace.siggy, "--config", config, *options]

    def start(self, wait=True, options=()):
        command = self._command(*options)
        self._replies_before = len(self.rpc("reply"))
        size = ("-x", str(WIDTH), "-y", str(HEIGHT))
        self.workspace.tmux("new-session", "-d", "-s", self.name, *size, shlex.join(command))
        self.running = True
        if wait:
            self._wait_until_loaded()

    def _wait_until_loaded(self):
        """Until siggy has handled the lists it asks for at startup."""
        lists = {"listContacts", "listGroups", "listIdentities"}

        def loaded():
            answered = {entry["method"] for entry in self.rpc("reply")[self._replies_before :]}
            return lists <= answered and "Loading" not in self.pane() and "Syncing with" not in self.pane()

        self.eventually(loaded, "siggy loads its contacts and groups", timeout=2 * TIMEOUT)

    def stop(self):
        """Close siggy the way a closed terminal does, and wait for its end."""
        if self.running:
            self.running = False
            self.workspace.tmux("kill-session", "-t", f"={self.name}")
            deadline = time.monotonic() + TIMEOUT
            while any(self.root + os.sep in args for args in self.workspace.leftovers().values()):
                if time.monotonic() > deadline:
                    raise RuntimeError("siggy or its signal-cli did not stop")
                time.sleep(POLL)
            self._log_exit()

    def ends(self, within):
        """siggy ends by itself, without an error, in this many seconds.
        Returns how long it took. start() starts it again."""
        started = time.monotonic()

        def ended():
            try:
                self.pane()
            except SiggyExited:
                return True
            return False

        self.eventually(ended, f"siggy ends within {within} s", timeout=within)
        took = time.monotonic() - started
        format_ = ("-t", f"={self.name}:", "#{pane_dead_status}")
        status = self.workspace.tmux("display-message", "-p", *format_).strip()
        self.stop()
        if status != "0":
            raise CheckFailed(f"siggy ended with status {status or 'unknown'}")
        return took

    def _log_exit(self):
        """What signal-cli hasn't answered by now never will be."""
        with open(os.path.join(self.fake_dir, "rpc.jsonl"), "a", encoding="utf-8") as file:
            file.write(json.dumps({"at": time.time(), "event": "exit", "by": "siggy"}) + "\n")

    def run(self, *options):
        """Run siggy without its TUI until it ends. Returns the finished
        process, with `returncode`, `stdout` and `stderr`.

        siggy kills signal-cli when it is done, maybe before the fake has
        logged its last reply. So check the requests in the log, and what
        siggy says about the outcome."""
        done = subprocess.run(
            self._command(*options), stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=4 * TIMEOUT
        )
        self._log_exit()
        return done

    def config_file(self, name, text):
        """Write a file next to siggy's config.toml."""
        self._write(os.path.join(self._mkdir("config", "siggy"), name), text)

    def restart(self):
        self.stop()
        self.start()

    # --- The signal-cli side ---

    def _order(self, **order):
        with open(os.path.join(self.fake_dir, "inbox.jsonl"), "a", encoding="utf-8") as file:
            file.write(json.dumps(order) + "\n")

    def receive(self, *frames):
        """Notifications for siggy, see records.py."""
        for frame in frames:
            self._order(frame=frame)

    def group_changes(self, group, by, **state):
        """`by` changes the group on the server. `state` as in account.py."""
        self._order(group={"id": group.id, **state})
        self.receive(group_update(by, self.timestamp(), group))

    def _phone_sets_blocked(self, chats, blocked):
        for chat in chats:
            if isinstance(chat, Group):
                self._order(group={"id": chat.id, "blocked": blocked})
            else:
                self._order(contact={"uuid": chat.uuid, "blocked": blocked, "sharing": not blocked})

    def phone_blocks(self, *chats):
        """The user blocks people and groups on the phone. signal-cli stores
        that, then announces the phone's list."""
        self._phone_sets_blocked(chats, True)
        self.receive(blocks_sync(self.timestamp(), *chats))

    def phone_unblocks(self, *chats):
        """signal-cli learns of it from the storage service, and says nothing."""
        self._phone_sets_blocked(chats, False)

    def number_known(self, *people):
        """signal-cli learns their numbers. Only while siggy is not running.
        An order, as a save of the old fake can still land after its end and
        undo a change to its state."""
        assert not self.running
        for person in people:
            self._order(person={"uuid": person.uuid, "number": person.number})

    def rules(self, *rules):
        """Script the fake, see fake_signal_cli.py. Applies to later requests."""
        before = self._fake_state()["inbox_read"]
        self._order(rules=list(rules))
        if self.running:
            self.eventually(lambda: self._fake_state()["inbox_read"] > before, "the fake takes the rules")

    def kill_signal_cli(self, code=3, stderr=""):
        self._order(exit={"code": code, "stderr": stderr})

    def signal_cli_exits_on_start(self, code=3, stderr="", after=0, times=None):
        """Fail its account check: it exits without having read a request."""
        failure = {"code": code, "stderr": stderr, "after": after}
        if times:
            failure["times"] = times
        self._order(exit_on_start=failure)

    def signal_cli_works_again(self):
        self._order(exit_on_start=None)

    def _fake_state(self):
        with open(os.path.join(self.fake_dir, "state.json"), encoding="utf-8") as file:
            return json.load(file)

    def account_state(self):
        """What the account looks like to signal-cli now, see account.py."""
        return self._fake_state()["account"]

    def rpc(self, event=None, method=None):
        """The fake's log, optionally one event ("request", "reply", "start")."""
        try:
            with open(os.path.join(self.fake_dir, "rpc.jsonl"), encoding="utf-8") as file:
                lines = file.read().split("\n")[:-1]
        except FileNotFoundError:
            return []
        entries = [json.loads(line) for line in lines]
        return [
            entry
            for entry in entries
            if event in (None, entry["event"]) and method in (None, entry.get("method"))
        ]

    def timestamp(self):
        """A fresh message timestamp: now, and later than every earlier one."""
        self._last_timestamp = max(int(time.time() * 1000), self._last_timestamp + 1)
        return self._last_timestamp

    # --- The user side ---

    def pane(self):
        target = f"={self.name}:"
        screen, _, dead = (
            self.workspace.tmux(
                *("capture-pane", "-p", "-t", target, ";"),
                *("display-message", "-p", "-t", target, "#{pane_dead}"),
            )
            .rstrip("\n")
            .rpartition("\n")
        )
        if dead == "1":
            raise SiggyExited(f"siggy exited. Its last screen:\n{screen.strip()}")
        return screen

    def press(self, *keys):
        """Send tmux key names ("Enter", "Escape", "d") in one go."""
        self.workspace.tmux("send-keys", "-t", f"={self.name}:", *keys)

    def type(self, text):
        """Type into the composer or an input field, and see it arrive there."""
        self.workspace.tmux("send-keys", "-t", f"={self.name}:", "-l", text)
        self.sees(text[-40:])

    def submit(self, text):
        self.type(text)
        self.press("Enter")

    def open_chat(self, chat):
        """Switch to a Person's or a Group's chat."""
        is_group = isinstance(chat, Group)
        self.submit(f"/join {chat.name if is_group else chat.id}")
        title = f"#{chat.name}" if is_group else chat.name
        self.sees(f"╭ {title}")

    def normal_mode(self):
        """Leave Insert mode, with the newest message focused."""
        self.press("Escape")
        # Wait: a key sent right after Escape would be read as Alt+key.
        self.sees("Press i to type")

    def close(self, text):
        """Close the overlay that shows this text, and see it go."""
        self.press("Escape")
        # Wait: siggy may read two Escapes, or Escape and a letter, as one key.
        self.no_longer_sees(text)

    def catch_up(self, chat):
        """Wait until siggy has handled everything signal-cli wrote so far.

        siggy reads that in order, so once a new message in the open `chat` is
        on screen, earlier replies have had their effect. Use it before
        checking that something did NOT happen.
        """
        group = chat if isinstance(chat, Group) else None
        timestamp = self.timestamp()
        self.receive(message(ALICE if group else chat, timestamp, f"marker {timestamp}", group))
        self.sees(f"marker {timestamp}")

    # --- Checks ---

    def eventually(self, condition, expectation, timeout=None):
        """Poll until `condition()` is truthy, and return its value."""
        if timeout is None:
            timeout = TIMEOUT / 2 if self.known_bug else TIMEOUT
        deadline = time.monotonic() + timeout
        while True:
            value = condition()
            if value:
                return value
            now = time.monotonic()
            if self.running and (crash := self.rpc("crash")):
                raise RuntimeError(f"the fake crashed:\n{crash[0]['traceback']}")
            if now > deadline:
                raise CheckFailed(f"expected: {expectation}")
            time.sleep(POLL)

    def never(self, condition, unwanted, seconds):
        """`condition()` stays false for this long. Slow: prefer catch_up()."""
        try:
            self.eventually(condition, "", timeout=seconds)
        except CheckFailed:
            return
        raise CheckFailed(f"did not expect: {unwanted}")

    def sees(self, *texts):
        """All texts are on screen at the same time."""
        self.eventually(
            lambda: all(text in screen for screen in [self.pane()] for text in texts),
            f"on screen: {', '.join(map(repr, texts))}",
        )

    def sees_line(self, *parts):
        """One line of the screen holds all parts, in this order."""

        def matches(line):
            position = 0
            for part in parts:
                position = line.find(part, position)
                if position < 0:
                    return False
                position += len(part)
            return True

        self.eventually(
            lambda: any(matches(line) for line in self.pane().splitlines()),
            f"one line on screen with: {', '.join(map(repr, parts))}",
        )

    def no_longer_sees(self, text):
        self.eventually(lambda: text not in self.pane(), f"not on screen: {text!r}")

    def query(self, sql, *arguments):
        path = os.path.join(self.root, "data", "siggy", "siggy.db")
        try:
            connection = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
            try:
                return connection.execute(sql, arguments).fetchall()
            finally:
                connection.close()
        except sqlite3.OperationalError as error:
            # Not created yet, or being written right now. A wrong query is a
            # mistake in the scenario and must not turn into a timeout.
            if "no such column" in str(error) or "syntax" in str(error):
                raise
            return []

    def stored(self, expected, sql, *arguments):
        """The query returns exactly these rows."""
        rows = []

        def matches():
            rows[:] = self.query(sql, *arguments)
            return rows == expected

        try:
            self.eventually(matches, "")
        except CheckFailed:
            raise CheckFailed(f"expected in the database: {expected}\n  got: {rows}\n  for: {sql}") from None

    def requested(self, method, **params):
        """siggy sent this request with these params. Returns the fake's reply."""

        def reply():
            for request in self.rpc("request", method):
                if params.items() <= request["params"].items():
                    for entry in self.rpc("reply", method):
                        if entry["reply"]["id"] == request["id"]:
                            return entry["reply"]
            return None

        wanted = ", ".join(f"{key}={value!r}" for key, value in params.items())
        return self.eventually(reply, f"an answered {method} request with {wanted or 'any params'}")

    def delivered(self, method, **params):
        """Like requested(), and signal-cli accepted it. Returns the result."""
        reply = self.requested(method, **params)
        if "error" in reply:
            raise CheckFailed(f"signal-cli rejected {method}: {reply['error']['message']}")
        return reply["result"]

    # --- Known bugs ---

    def xfail(self, issue, rejects=()):
        """From here on, a failed check is the open bug `issue`.

        Put it right before the first check the bug breaks, so that broken
        setup still counts as a failure. If the scenario gets to its end, the
        bug is fixed and the run fails until this line is removed. `rejects`
        names methods that signal-cli rejects because of the bug.
        """
        self.known_bug = issue
        self.allow_errors(*rejects)

    def allow_errors(self, *methods):
        """Requests with these methods may be rejected without a rule."""
        self.allowed_errors.update(methods)

    def check_requests(self):
        """No request was rejected or partly ignored without us noticing."""
        self.eventually(self._all_answered, "signal-cli answers every request")
        for entry in self.rpc("reply"):
            method, error = entry["method"], entry["reply"].get("error")
            if error and not entry["scripted"] and method not in self.allowed_errors:
                raise CheckFailed(f"signal-cli rejected {method}: {error['code']} {error['message']}")
            for key in entry["ignored"]:
                if (method, key) not in KNOWN_IGNORED:
                    raise CheckFailed(f"signal-cli does not know the {method} param {key!r}")

    def _all_answered(self):
        """Every request to the current signal-cli process, unless it died."""
        waiting = set()
        for entry in self.rpc():
            if entry["event"] in ("start", "exit"):
                waiting.clear()
            elif entry["event"] == "request":
                waiting.add(entry["id"])
            elif entry["event"] == "reply":
                waiting.discard(entry["reply"]["id"])
            elif entry["event"] == "silent":
                waiting.discard(entry["id"])
        return not waiting

    def report(self):
        """For a failed scenario: the last screen and the RPC log."""
        try:
            screen = self.pane() if self.running else "(siggy is not running)"
        except (RuntimeError, SiggyExited) as error:
            screen = str(error)
        lines = ["--- screen", *(line.rstrip() for line in screen.splitlines() if line.strip())]
        lines.append("--- RPC log")
        for entry in self.rpc():
            details = {k: v for k, v in entry.items() if k not in ("at", "event", "id")}
            clock = time.strftime("%H:%M:%S", time.localtime(entry["at"]))
            text = json.dumps(details, ensure_ascii=False)
            lines.append(f"{clock} {entry['event']:<8}{text[:400]}")
        return "\n".join(lines)
