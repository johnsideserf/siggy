#!/usr/bin/env python3
"""A strict stand-in for `signal-cli -a ACCOUNT jsonRpc` (0.14.10).

Run by the end-to-end tests as `fake_signal_cli.py --dir DIR <signal-cli args>`.
DIR is how the test talks to it:

  state.json   account state and scripted behaviour; kept across restarts
  inbox.jsonl  orders appended by the test, one JSON object per line:
                 {"frame": {...}}          write this notification
                 {"group": {...}}          a member changed the group "id" on
                                           the server; the other keys replace
                                           those of its state (account.py)
                 {"contact": {...}}        the phone changed the contact "uuid";
                                           the other keys as for a group
                 {"person": {...}}         signal-cli learned something about
                                           the person "uuid", e.g. the number
                 {"rules": [...]}          replace the scripted behaviour
                 {"exit_on_start": {...}}  fail the account check like this at
                                           every start, or at the next N with
                                           "times": N
                 {"exit": {...}}           die like this now
  rpc.jsonl    everything that happened, for the test to check

A rule is {"method": M} plus any of:
  when    only for requests whose params contain this text
  delay   seconds before the request runs
  hold    seconds between running it and answering, so that the answer is
          older than what happens in between; the log says "held"
  fail    how it fails: "internal" and "captcha" work for every method,
          "network" for those that need the server, "untrusted" and
          "rate-limit" for those that send to people (see account.py)
  to      with "fail": only for this person (a uuid); the others get it
  silent  true: never answer

An exit is {"code": N, "stderr": TEXT, "after": SECONDS}.

Like the real one (JsonRpcReader), it runs every request on its own thread, so
answers come back in any order and a slow request blocks nothing.
"""

import json
import os
import sys
import threading
import time
import traceback

from account import Account, new_contact
from commands import COMMANDS, METHOD_NOT_FOUND, RpcError

# A request that needs the server takes longer than a local read. This is what
# lets a list requested right after a change still show the old state.
NETWORK_DELAY = 0.03
INBOX_POLL = 0.02


class Fake:
    def __init__(self, directory):
        self.directory = directory
        with open(self._path("state.json"), encoding="utf-8") as file:
            self.stored = json.load(file)
        self.account = Account(self.stored["account"], self.write)
        self.receives = True
        self.state_lock = threading.RLock()
        self.output_lock = threading.Lock()

    def _path(self, name):
        return os.path.join(self.directory, name)

    # --- Output ---

    def record(self, event, **details):
        line = json.dumps({"at": time.time(), "event": event, **details}) + "\n"
        with open(self._path("rpc.jsonl"), "a", encoding="utf-8") as file:
            file.write(line)

    def write(self, frame):
        """Write one line to siggy. Recorded only once it is really out."""
        with self.output_lock:
            try:
                sys.stdout.write(json.dumps(frame, ensure_ascii=False) + "\n")
                sys.stdout.flush()
            except BrokenPipeError:
                os._exit(0)
            if "method" in frame:
                self.record("notify", frame=frame)

    def save(self):
        temporary = self._path("state.json.tmp")
        with open(temporary, "w", encoding="utf-8") as file:
            json.dump(self.stored, file)
        os.replace(temporary, self._path("state.json"))

    def exit(self, code=0, stderr="", after=0):
        time.sleep(after)
        self.record("exit", code=code, stderr=stderr)
        if stderr:
            print(stderr, file=sys.stderr, flush=True)
        os._exit(code)

    # --- Requests ---

    def handle(self, request):
        method, params = request["method"], request.get("params") or {}
        rule = self._rule_for(method, params)
        self.record("request", id=request["id"], method=method, params=params)
        command = COMMANDS.get(method)
        default_delay = NETWORK_DELAY if command and command.offline else 0
        time.sleep(rule.get("delay", default_delay))
        if rule.get("silent"):
            self.record("silent", id=request["id"], method=method)
            return
        ignored, scripted = [], False
        reply = {"jsonrpc": "2.0"}
        try:
            if command is None:
                raise RpcError(METHOD_NOT_FOUND, "Method not implemented")
            values, ignored = command.read_params(params)
            scripted = "fail" in rule  # malformed params are never excused
            with self.state_lock:
                try:
                    self.account.fail_only = rule.get("to")
                    reply["result"] = self.account.run(method, command, values, rule.get("fail"))
                finally:
                    self.save()
        except RpcError as error:
            reply["error"] = error.to_json()
        except Exception:  # a mistake in the fake or in a scenario's rule
            self.record("crash", method=method, traceback=traceback.format_exc())
            return
        reply["id"] = request["id"]
        if "hold" in rule:
            self.record("held", id=request["id"], method=method)
            time.sleep(rule["hold"])
        self.write(reply)
        self.record("reply", method=method, reply=reply, ignored=ignored, scripted=scripted)

    def _rule_for(self, method, params):
        text = json.dumps(params, ensure_ascii=False)
        with self.state_lock:
            for rule in self.stored["rules"]:
                if rule["method"] == method and rule.get("when", "") in text:
                    return rule
        return {}

    def read_requests(self):
        for line in sys.stdin:
            threading.Thread(target=self.handle, args=(json.loads(line),), daemon=True).start()

    # --- Orders from the test ---

    def read_inbox(self):
        """Carry out new orders. Only whole lines count as written."""
        try:
            with open(self._path("inbox.jsonl"), "rb") as file:
                file.seek(self.stored["inbox_read"])
                new = file.read()
        except FileNotFoundError:
            return
        new = new[: new.rfind(b"\n") + 1]
        if not new:
            return
        with self.state_lock:
            self.stored["inbox_read"] += len(new)
            orders = [json.loads(line) for line in new.splitlines()]
            for order in orders:
                self.stored.update({k: v for k, v in order.items() if k in ("rules", "exit_on_start")})
                if "group" in order:
                    self.stored["account"]["groups"][order["group"]["id"]].update(order["group"])
                if "contact" in order:
                    contact = dict(order["contact"])
                    contacts = self.stored["account"]["contacts"]
                    contacts.setdefault(contact.pop("uuid"), new_contact()).update(contact)
                if "person" in order:
                    person = order["person"]
                    self.stored["account"]["people"][person["uuid"]].update(person)
            self.save()
        for order in orders:
            if "frame" in order:
                self.deliver([order["frame"]])
            if "exit" in order:
                self.exit(**order["exit"])

    def deliver(self, frames):
        """The server hands out each message once. Without a receiver it keeps
        them for the next one."""
        if self.receives:
            for frame in frames:
                self.write(frame)
        else:
            with self.state_lock:
                self.stored.setdefault("undelivered", []).extend(frames)
                self.save()

    def watch_inbox(self):
        while True:
            self.read_inbox()
            time.sleep(INBOX_POLL)

    def check_account(self):
        """The real one does this first, and reads no request if it fails."""
        failure = self.stored["exit_on_start"]
        if not failure:
            return
        details = dict(failure)
        times = details.pop("times", None)
        if times is not None:
            self.stored["exit_on_start"] = {**details, "times": times - 1} if times > 1 else None
            self.save()
        self.exit(**details)

    # --- Linking: `deleteLocalAccountData` and `link` run as their own process ---

    def _local_data(self):
        return os.path.join(os.environ["XDG_DATA_HOME"], "signal-cli", "data")

    def delete_local_account_data(self, number):
        """DeleteLocalAccountDataCommand: the account's files and its entry in
        accounts.json. Needs no network."""
        directory = self._local_data()
        index = os.path.join(directory, "accounts.json")
        with open(index, encoding="utf-8") as file:
            accounts = json.load(file)
        try:
            for entry in accounts["accounts"]:
                if entry["number"] == number:
                    os.remove(os.path.join(directory, entry["path"]))
        except OSError:
            self.record("reset", done=False)
            self.exit(3, "WARN  App - something else first\nDeletion error: Permission denied\n")
        accounts["accounts"] = [entry for entry in accounts["accounts"] if entry["number"] != number]
        with open(index, "w", encoding="utf-8") as file:
            json.dump(accounts, file)
        self.record("reset", done=True)
        self.exit()

    def link(self, number):
        """LinkCommand. Existing data of the account is reused
        (ProvisioningManagerImpl.finishDeviceLink), not replaced."""
        print("sgnl://linkdevice?uuid=fictional&pub_key=fictional", flush=True)
        time.sleep(0.5)  # the phone scans it
        reused = False
        try:
            with open(os.path.join(self._local_data(), "accounts.json"), encoding="utf-8") as file:
                reused = any(entry["number"] == number for entry in json.load(file)["accounts"])
        except FileNotFoundError:
            pass
        self.stored["exit_on_start"] = None
        self.save()
        self.record("link", reused=reused)
        # siggy no longer reads by now. Java's System.out ignores that.
        try:
            print(f"Associated with: {number}", flush=True)
        except BrokenPipeError:
            os._exit(0)
        self.exit()

    def run(self, arguments):
        me = self.stored["account"]["people"][self.stored["account"]["me"]]
        if arguments == ["-a", me["number"], "deleteLocalAccountData", "--ignore-registered"]:
            self.delete_local_account_data(me["number"])
        if arguments == ["link", "-n", "siggy"]:
            self.link(me["number"])
        if arguments == ["-a", me["number"], "listContacts"]:
            # siggy only looks at whether this works, and why not.
            self.receives = False
            self.read_inbox()
            self.record("probe")
            self.check_account()
            self.exit()
        self.record("start", arguments=arguments)
        if arguments == ["-a", me["number"], "jsonRpc", "--receive-mode", "manual"]:
            self.receives = False
        elif arguments not in (["-a", me["number"], "jsonRpc"], ["-a", me["number"], "jsonRpc", "--ignore-stories"]):
            self.exit(1, f"unexpected arguments: {arguments}")
        if self.receives:
            self.deliver(self.stored.pop("undelivered", []))
            self.save()
        self.read_inbox()  # what the server queued while nobody was connected
        self.check_account()
        threading.Thread(target=self.watch_inbox, daemon=True).start()
        self.read_requests()
        # The real one finishes running requests first; a test has no use for that.
        self.exit()


def main():
    _, flag, directory, *arguments = sys.argv
    assert flag == "--dir"
    if arguments == ["--version"]:
        print("signal-cli 0.14.10")
        return
    Fake(directory).run(arguments)


if __name__ == "__main__":
    main()
