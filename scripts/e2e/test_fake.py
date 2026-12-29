#!/usr/bin/env python3
"""Tests of the fake itself: `python3 scripts/e2e/test_fake.py`.

They pin the signal-cli 0.14.10 behaviour the scenarios rely on, so a more
lenient fake can't quietly make siggy bugs pass.
"""

import sys

sys.dont_write_bytecode = True  # leave no __pycache__ in the repo

import json
import os
import queue
import subprocess
import tempfile
import threading
import time
import unittest

import records
from account import new_state
from commands import COMMANDS, RpcError
from records import ALICE, BOB, CAROL, CLUB, ME, STRANGER, Group

FAKE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fake_signal_cli.py")
WAIT = 10


class ReadParams(unittest.TestCase):
    """JsonRpcNamespace and the reads in the command classes."""

    def read(self, method, **params):
        return COMMANDS[method].read_params(params)

    def assert_rejected(self, code, text, method, **params):
        with self.assertRaises(RpcError) as caught:
            self.read(method, **params)
        self.assertEqual(caught.exception.code, code)
        self.assertIn(text, caught.exception.message)

    def test_camel_case_dashed_and_plural_keys(self):
        for key in ("removeMember", "removeMembers", "remove-member", "remove-members"):
            values, ignored = self.read("updateGroup", **{key: ["x"]})
            self.assertEqual((values["remove-member"], ignored), (["x"], []), key)

    def test_single_value_where_a_list_is_read(self):
        values, _ = self.read("send", recipient="x", message="hi")
        self.assertEqual(values["recipient"], ["x"])

    def test_single_value_under_the_plural_key_fails(self):
        # Only the singular lookup catches the ClassCastException.
        self.assert_rejected(-32603, "ClassCastException", "send", recipients="x")

    def test_list_where_a_string_is_read(self):
        values, _ = self.read("sendReceipt", recipient=["x", "y"], targetTimestamp=[2**40])
        self.assertEqual(values["recipient"], "[x, y]")

    def test_no_number_conversion(self):
        self.assert_rejected(-32603, "ClassCastException", "remoteDelete", targetTimestamp="1700000000000")
        self.assert_rejected(-32603, "ClassCastException", "remoteDelete", targetTimestamp=5)
        self.assert_rejected(-32603, "ClassCastException", "sendReceipt", recipient="x", targetTimestamp=[5])
        self.assert_rejected(-32603, "ClassCastException", "updateContact", recipient="x", expiration=2**40)
        self.assert_rejected(-32603, "ClassCastException", "send", viewOnce="true")
        self.assert_rejected(-32603, "ClassCastException", "send", recipient=[5])

    def test_missing_values_without_a_default(self):
        self.assert_rejected(-32603, "NullPointerException", "remoteDelete")
        self.assert_rejected(-32603, "vote-count", "sendPollVote", pollAuthor="x", pollTimestamp=2**40)
        self.assert_rejected(
            -32603, "pin-duration", "sendPinMessage", targetAuthor="x", targetTimestamp=2**40
        )

    def test_unknown_params_are_reported(self):
        _, ignored = self.read("send", account="a", message="hi", sticker="x", mesage="oops")
        self.assertEqual(ignored, ["mesage"])


class Process:
    """The fake as siggy runs it."""

    def __init__(self, directory, *options, **state):
        self.directory = directory
        path = os.path.join(directory, "state.json")
        if not os.path.exists(path):
            stored = {"rules": [], "exit_on_start": None, "inbox_read": 0, **state}
            with open(path, "w", encoding="utf-8") as file:
                json.dump(stored, file)
        command = [sys.executable, "-B", FAKE, "--dir", directory, "-a", ME.number, "jsonRpc", *options]
        self.process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        self.lines = queue.Queue()
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.process.stdout:
            self.lines.put(json.loads(line))

    def send(self, method, **params):
        request = {"jsonrpc": "2.0", "id": method, "method": method, "params": params}
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()

    def next(self):
        return self.lines.get(timeout=WAIT)

    def call(self, method, **params):
        self.send(method, **params)
        while True:
            line = self.next()
            if line.get("id") == method:
                return line

    def close(self):
        self.process.stdin.close()
        self.process.wait(WAIT)
        self.reader.join(WAIT)
        self.process.stdout.close()
        self.process.stderr.close()


class Fake(unittest.TestCase):
    def start(self, rules=(), groups=(CLUB,), exit_on_start=None, unsynced=()):
        account = new_state(ME, [ALICE, BOB, CAROL], groups, [STRANGER], unsynced)
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return self.run_in(
            directory.name, account=account, rules=list(rules), exit_on_start=exit_on_start
        )

    def run_in(self, directory, **state):
        fake = Process(directory, **state)
        self.addCleanup(lambda: fake.process.poll() is None and fake.close())
        return fake

    def assert_error(self, reply, code, text):
        self.assertNotIn("result", reply)
        self.assertEqual(reply["error"]["code"], code)
        self.assertIn(text, reply["error"]["message"])
        self.assertIn("data", reply["error"])

    def test_unknown_method(self):
        self.assert_error(self.start().call("sendTelegram"), -32601, "Method not implemented")

    def test_send_results(self):
        fake = self.start()
        result = fake.call("send", recipient=[CAROL.uuid], message="hi")["result"]
        address = {"uuid": CAROL.uuid, "number": None, "username": None}
        self.assertEqual(result["results"], [{"recipientAddress": address, "type": "SUCCESS"}])
        self.assertGreater(result["timestamp"], 1700000000000)
        result = fake.call("send", groupId=CLUB.id, message="hi")["result"]
        self.assertEqual([r["groupId"] for r in result["results"]], [CLUB.id] * 3)

    def test_partly_failed_send_is_a_result(self):
        reply = self.start().call("send", recipient=[ALICE.number, "+12025550150"], message="hi")
        self.assertEqual([r["type"] for r in reply["result"]["results"]], ["SUCCESS", "UNREGISTERED_FAILURE"])

    def test_scripted_failures(self):
        for fail, method, code in (
            ("network", "send", -1),
            ("untrusted", "send", -4),
            ("rate-limit", "send", -5),
            ("captcha", "send", -6),
            ("network", "sendSyncRequest", -3),
            ("network", "updateGroup", -32603),
            ("internal", "listContacts", -32603),
        ):
            with self.subTest(fail=fail, method=method):
                fake = self.start([{"method": method, "fail": fail}])
                params = {"recipient": [ALICE.number], "message": "x"} if method == "send" else {}
                reply = fake.call(method, **params)
                self.assert_error(reply, code, "")
                if method == "send" and fail != "captcha":
                    self.assertEqual(len(reply["error"]["data"]["response"]["results"]), 1)
                fake.close()

    def test_block_is_kept_without_network(self):
        fake = self.start([{"method": "block", "fail": "network"}])
        reply = fake.call("block", recipient=[ALICE.number])
        self.assert_error(reply, -32603, "Failed to sync block to linked devices: ")
        contacts = fake.call("listContacts")["result"]
        self.assertEqual([c["name"] for c in contacts if c["isBlocked"]], [ALICE.name])

    def test_a_blocked_stranger_is_listed_without_a_name(self):
        fake = self.start()
        fake.call("block", recipient=[STRANGER.number])
        [sam] = [c for c in fake.call("listContacts")["result"] if c["uuid"] == STRANGER.uuid]
        self.assertEqual((sam["name"], sam["isBlocked"], sam["profileSharing"]), ("", True, False))
        self.assertEqual(sam["profile"]["givenName"], STRANGER.name)

    def test_blocked_on_the_phone(self):
        fake = self.start()
        orders = [
            {"contact": {"uuid": STRANGER.uuid, "blocked": True}},
            {"group": {"id": CLUB.id, "blocked": True}},
            {"frame": records.blocks_sync(1, STRANGER, CAROL, CLUB)},
        ]
        with open(os.path.join(fake.directory, "inbox.jsonl"), "a", encoding="utf-8") as file:
            file.write("".join(json.dumps(order) + "\n" for order in orders))
        self.assertEqual(
            fake.next()["params"]["envelope"]["syncMessage"],
            {"blockedNumbers": [STRANGER.number, CAROL.uuid], "blockedGroupIds": [CLUB.id]},
        )
        listed = fake.call("listContacts")["result"] + fake.call("listGroups")["result"]
        self.assertEqual([entry["name"] for entry in listed if entry["isBlocked"]], ["", CLUB.name])

    def test_a_held_answer_is_from_before(self):
        fake = self.start([{"method": "listContacts", "hold": 0.5}])
        fake.send("listContacts")
        log = os.path.join(fake.directory, "rpc.jsonl")
        deadline = time.monotonic() + WAIT
        while time.monotonic() < deadline:
            if os.path.exists(log):
                with open(log, encoding="utf-8") as file:
                    if '"held"' in file.read():
                        break
            time.sleep(0.01)
        fake.send("block", recipient=[ALICE.number])
        first, second = fake.next(), fake.next()
        self.assertEqual([first["id"], second["id"]], ["block", "listContacts"])
        self.assertFalse(any(contact["isBlocked"] for contact in second["result"]))

    def test_bad_requests(self):
        fake = self.start()
        to_alice = {"recipient": [ALICE.number]}
        self.assert_error(fake.call("send", message="hi"), -1, "No recipients given")
        self.assert_error(fake.call("send", **to_alice), -1, "empty message")
        self.assert_error(fake.call("send", groupId="abc", message="hi"), -1, "Invalid group id")
        self.assert_error(
            fake.call("send", **to_alice, message="hi", quoteTimestamp=2**40), -1, "Quote author"
        )
        self.assert_error(
            fake.call("send", **to_alice, message="hi", attachment=["/nonexistent"]), -32603, "/nonexistent"
        )

    def test_uuid_in_a_list_is_not_a_receipt_recipient(self):
        fake = self.start()
        receipt = {"targetTimestamp": [2**40], "type": "read"}
        self.assertIn("result", fake.call("sendReceipt", recipient=[ALICE.number], **receipt))
        self.assertIn("result", fake.call("sendReceipt", recipient=CAROL.uuid, **receipt))
        self.assert_error(fake.call("sendReceipt", recipient=[CAROL.uuid], **receipt), -1, "Failed to send")

    def test_answers_concurrently(self):
        fake = self.start([{"method": "send", "delay": 0.5}, {"method": "sendTyping", "silent": True}])
        fake.send("send", recipient=[ALICE.number], message="slow")
        fake.send("sendTyping", recipient=[ALICE.number])
        fake.send("listContacts")
        self.assertEqual([fake.next()["id"], fake.next()["id"]], ["listContacts", "send"])
        self.assertTrue(fake.lines.empty())

    def test_group_state_survives_a_restart(self):
        fake = self.start()
        created = fake.call("updateGroup", name="Book Club", members=[ALICE.number, CAROL.uuid])["result"]
        self.assertEqual(len(created["results"]), 2)
        fake.call("updateGroup", groupId=created["groupId"], removeMembers=[ALICE.number], expiration=60)
        self.assertIn("result", fake.call("quitGroup", groupId=CLUB.id))
        fake.close()
        groups = {g["name"]: g for g in self.run_in(fake.directory).call("listGroups")["result"]}
        self.assertEqual([m["uuid"] for m in groups["Book Club"]["members"]], [ME.uuid, CAROL.uuid])
        self.assertEqual(groups["Book Club"]["messageExpirationTime"], 60)
        self.assertFalse(groups[CLUB.name]["isMember"])

    def test_a_member_changes_a_group(self):
        fake = self.start()
        order = {"group": {"id": CLUB.id, "expiration": 3600}}
        update = {"frame": records.group_update(ALICE, 1, CLUB)}
        with open(os.path.join(fake.directory, "inbox.jsonl"), "a", encoding="utf-8") as file:
            file.write(json.dumps(order) + "\n" + json.dumps(update) + "\n")
        info = fake.next()["params"]["envelope"]["dataMessage"]["groupInfo"]
        self.assertEqual((info["groupId"], info["type"]), (CLUB.id, "UPDATE"))
        [group] = fake.call("listGroups")["result"]
        self.assertEqual((group["name"], group["messageExpirationTime"]), (CLUB.name, 3600))

    def test_sending_to_a_left_group(self):
        fake = self.start()
        fake.call("quitGroup", groupId=CLUB.id)
        self.assert_error(fake.call("send", groupId=CLUB.id, message="hi"), -1, "not a member")

    def test_last_admin_must_name_another(self):
        mine = Group(CLUB.id, "Mine", (ME, ALICE), admins=(ME,))
        fake = self.start(groups=[mine])
        self.assert_error(fake.call("quitGroup", groupId=mine.id), -1, "last admin")
        self.assertIn("result", fake.call("quitGroup", groupId=mine.id, admin=[ALICE.number]))

    def test_sync_request_brings_contacts(self):
        newcomer = records.Person("Dan", "+12025550104", "00000000-0000-4000-8000-000000000104")
        fake = self.start(unsynced=[newcomer])
        self.assertEqual(len(fake.call("listContacts")["result"]), 3)
        fake.send("sendSyncRequest")
        envelope = fake.next()["params"]["envelope"]
        self.assertEqual(envelope["syncMessage"], {"type": "CONTACTS_SYNC"})
        self.assertEqual(len(fake.call("listContacts")["result"]), 4)

    def test_profile_null_keeps_and_empty_clears(self):
        fake = self.start()
        fake.call("updateProfile", familyName="Example", about="hello")
        fake.call("updateProfile", givenName="Robin", about="")
        with open(os.path.join(fake.directory, "state.json"), encoding="utf-8") as file:
            profile = json.load(file)["account"]["profile"]
        self.assertEqual(
            profile, {"givenName": "Robin", "familyName": "Example", "about": "", "aboutEmoji": None}
        )

    def test_own_profile_needs_all_recipients(self):
        fake = self.start()
        fake.call("updateProfile", givenName="Robin", about="hello")
        me = {"recipient": [ME.number]}
        self.assertEqual(fake.call("listContacts", **me)["result"], [])
        [own] = fake.call("listContacts", **me, allRecipients=True)["result"]
        self.assertEqual(own["number"], ME.number)
        self.assertEqual((own["profile"]["givenName"], own["profile"]["about"]), ("Robin", "hello"))
        [alice] = fake.call("listContacts", recipient=[ALICE.number])["result"]
        self.assertEqual(alice["profile"]["givenName"], "Alice")

    def test_exits_with_a_reason(self):
        fake = self.start(exit_on_start={"code": 3, "stderr": "Connection closed!", "after": 0.1})
        self.assertEqual(fake.process.wait(WAIT), 3)
        self.assertEqual(fake.process.stderr.read(), "Connection closed!\n")
        fake.close()

    def test_keeps_messages_until_someone_receives(self):
        fake = self.start()
        fake.close()
        order = json.dumps({"frame": records.message(ALICE, 1, "hi")}) + "\n"
        with open(os.path.join(fake.directory, "inbox.jsonl"), "w", encoding="utf-8") as file:
            file.write(order)
        sender = Process(fake.directory, "--receive-mode", "manual")
        self.assertIn("result", sender.call("listGroups"))
        sender.close()
        self.assertTrue(sender.lines.empty())
        for expected in (["receive"], []):  # delivered once
            receiver = Process(fake.directory)
            seen = [receiver.next()["method"] for _ in expected]
            self.assertIn("result", receiver.call("listGroups"))
            receiver.close()
            self.assertEqual(seen, expected)
            self.assertTrue(receiver.lines.empty())

    def test_fails_its_account_check_a_number_of_times(self):
        failure = {"code": 3, "stderr": "Connection closed!", "after": 0.1, "times": 2}
        fake = self.start(exit_on_start=failure)
        fake.process.stdin.write('{"jsonrpc":"2.0","method":"listGroups","id":"1"}\n')
        fake.process.stdin.flush()
        self.assertEqual(fake.process.wait(WAIT), 3)
        fake.close()
        for code in (3, 0):
            again = Process(fake.directory)
            if code == 0:
                self.assertIn("result", again.call("listGroups"))
            else:
                again.process.wait(WAIT)
            again.close()
            self.assertEqual(again.process.returncode, code)
        with open(os.path.join(fake.directory, "rpc.jsonl"), encoding="utf-8") as file:
            events = [json.loads(line)["event"] for line in file]
        # The first two starts read nothing, although a request was waiting.
        self.assertEqual(
            events, ["start", "exit", "start", "exit", "start", "request", "reply", "exit"]
        )

    def test_exits_with_siggy(self):
        fake = self.start()
        fake.call("listGroups")
        fake.close()
        self.assertEqual(fake.process.returncode, 0)

    def test_frames_keep_null_keys(self):
        direct = records.message(CAROL, 1, "hi")["params"]["envelope"]
        self.assertEqual((direct["source"], direct["sourceNumber"]), (CAROL.uuid, None))
        poll = records.message(ALICE, 1, group=CLUB, **records.poll_create("?", "a", "b"))
        self.assertIsNone(poll["params"]["envelope"]["dataMessage"]["message"])
        sync = records.phone_sent(CAROL, 1, "hi")["params"]["envelope"]["syncMessage"]["sentMessage"]
        self.assertEqual((sync["destination"], sync["destinationNumber"]), (CAROL.uuid, None))


if __name__ == "__main__":
    unittest.main()
