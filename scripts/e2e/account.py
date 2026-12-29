"""The Signal account behind the fake: people, contacts, groups and profile.

`Account.run` does what a command's `handleCommand` does with params that were
already read (see commands.py), and changes the state the way the real account
store changes. State is plain JSON, so it survives a restart of the fake.
"""

import base64
import binascii
import os
import re
import time

import records
from commands import (
    CAPTCHA_REJECTED_ERROR,
    IO_ERROR,
    RATELIMIT_ERROR,
    UNTRUSTED_KEY_ERROR,
    USER_ERROR,
    RpcError,
    check_ranges,
    java_exception,
    user_error,
)

_UUID = re.compile(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", re.IGNORECASE)

# Scripted failures of a send: the type of every per-recipient result.
_RESULT_TYPES = {
    "network": "NETWORK_FAILURE",
    "untrusted": "IDENTITY_FAILURE",
    "rate-limit": "RATE_LIMIT_FAILURE",
}


def new_contact(named=False):
    """What RecipientStore keeps about a contact. The user has given `named`
    ones a name; a stranger has none, even once they are blocked."""
    return {"blocked": False, "expiration": 0, "named": named, "sharing": named}


def new_state(me, contacts, groups, strangers=(), unsynced=()):
    """Initial state. `unsynced` people become contacts at the next sync request."""

    def person(p, registered=True):
        return {
            "uuid": p.uuid,
            "number": p.number,
            "username": p.username,
            "name": p.name,
            "registered": registered,
        }

    everyone = {me, *contacts, *strangers, *unsynced, *(m for g in groups for m in g.members)}
    return {
        "version": "0.14.10",
        "me": me.uuid,
        "people": {p.uuid: person(p) for p in everyone},
        "contacts": {p.uuid: new_contact(named=True) for p in contacts},
        "unsynced": [p.uuid for p in unsynced],
        "groups": {
            g.id: {
                "id": g.id,
                "name": g.name,
                "description": "",
                "is_member": True,
                "blocked": False,
                "expiration": 0,
                "members": [m.uuid for m in g.members],
                "admins": [m.uuid for m in g.admins],
            }
            for g in groups
        },
        "profile": {"givenName": me.name, "familyName": None, "about": None, "aboutEmoji": None},
    }


class Account:
    def __init__(self, state, notify):
        self.state = state
        self.notify = notify  # called with a notification to write
        self._last_timestamp = 0
        self.fail_only = None  # uuid of the one person a scripted failure is for

    def run(self, method, command, p, failure=None):
        """Run one command. `p` maps dest names to values. Raises RpcError."""
        if failure == "captcha":
            # Only SubmitRateLimitChallengeCommand raises this one in 0.14.10.
            raise RpcError(CAPTCHA_REJECTED_ERROR, "Captcha rejected")
        if failure == "internal":
            raise java_exception("RuntimeException", "scripted failure")
        handler = getattr(self, f"_{method}", None)
        if handler is not None and failure is None:
            return handler(p)
        if method in ("block", "unblock") and failure == "network":
            # ManagerImpl.setContactsBlocked and setGroupsBlocked store it
            # before they use the network, and BlockCommand says so.
            handler(p)
            reason = f"Failed to sync {method} to linked devices: Network unreachable"
            raise java_exception("UnexpectedErrorException", reason)
        if command.offline == "results":
            return self._deliver(method, p, failure)
        if failure is not None:
            self._raise_offline(command, failure)
        raise NotImplementedError(method)

    @staticmethod
    def _raise_offline(command, failure):
        if failure != "network" or command.offline is None:
            raise ValueError(f"{command.java_class} can't fail with {failure!r}")
        reason = "Failed to send message: Network unreachable (ConnectException)"
        if command.offline == "io":
            raise RpcError(IO_ERROR, reason)
        raise java_exception("UnexpectedErrorException", reason)

    # --- Recipients: CommandUtil and RecipientIdentifier ---

    def resolve(self, identifier):
        """getSingleRecipientIdentifier + resolveRecipient: always an address."""
        people = self.state["people"]
        unknown = {"uuid": None, "number": None, "username": None, "registered": False}
        if _UUID.fullmatch(identifier):
            uuid = identifier.lower()
            return people.get(uuid, {**unknown, "uuid": uuid})
        if identifier.startswith("u:"):
            field, value = "username", identifier[2:]
        else:
            # PhoneNumberFormatter drops everything but digits and "+", so a
            # number inside "[...]" still works but a uuid becomes garbage.
            field, value = "number", re.sub(r"[^0-9+]", "", identifier)
            if not value or "@" in identifier:
                raise user_error(f"Invalid phone number '{identifier}': No valid characters found.")
        for person in people.values():
            if person[field] == value:
                return person
        return {**unknown, field: value}

    def _registered(self, identifiers):
        """Uuids of people named in a group or contact command."""
        uuids = []
        for identifier in identifiers or []:
            person = self.resolve(identifier)
            if not person["registered"]:
                raise user_error(f"The user {identifier} is not registered.")
            uuids.append(person["uuid"])
        return uuids

    def _group(self, group_id, must_be_member=True):
        try:
            size = len(base64.b64decode(group_id, validate=True))
        except (binascii.Error, ValueError):
            size = 0
        if size not in (16, 32):
            raise user_error(
                f'Invalid group id: Failed to decode groupId (must be base64) "{group_id}": bad id'
            )
        group = self.state["groups"].get(group_id)
        if group is None:
            raise user_error(f"Group not found: {group_id}")
        if must_be_member and not group["is_member"]:
            raise user_error(f"User is not a member in group: {group['name']} ({group_id})")
        return group

    # --- Everything that sends: ManagerImpl.sendMessage ---

    def _deliver(self, method, p, failure=None):
        me = self.state["people"][self.state["me"]]
        singles = p.get("recipient") or []
        if isinstance(singles, str):  # sendReceipt
            singles = [singles]
        addresses = [(self.resolve(s), None) for s in singles]
        addresses += [(self.resolve(f"u:{name}"), None) for name in p.get("username") or []]
        if p.get("note-to-self"):
            addresses.append((me, None))
        group_ids = p.get("group-id") or []
        if not addresses and not group_ids:
            raise user_error("No recipients given")
        self._check_content(method, p)
        for group_id in group_ids:
            group = self._group(group_id)
            addresses += [
                (self.state["people"][uuid], group_id) for uuid in group["members"] if uuid != me["uuid"]
            ]

        failed_type = _RESULT_TYPES.get(failure)
        results = []
        for address, group_id in addresses:
            kind = "SUCCESS" if address["registered"] else "UNREGISTERED_FAILURE"
            if failed_type and self.fail_only in (None, address["uuid"]):
                kind = failed_type
            retry_after = 60 if kind == "RATE_LIMIT_FAILURE" else None
            results.append(records.send_result(address, kind, group_id, retry_after))
        response = {"timestamp": self.next_timestamp(), "results": results}
        self._raise_if_nobody_got_it(response)
        return response

    @staticmethod
    def _raise_if_nobody_got_it(response):
        """SendMessageResultUtils.outputResult: an error only if all failed."""
        types = {result["type"] for result in response["results"]}
        if not types or "SUCCESS" in types:
            return
        if types == {"IDENTITY_FAILURE"}:
            code, message = UNTRUSTED_KEY_ERROR, "Failed to send message due to untrusted identities"
        elif types == {"RATE_LIMIT_FAILURE"}:
            code, message = RATELIMIT_ERROR, "Failed to send message due to rate limiting"
        else:
            code, message = USER_ERROR, "Failed to send message"
        raise RpcError(code, message, response)

    def _check_content(self, method, p):
        """The checks the command classes make on the values themselves."""
        if method == "send":
            has_content = p["message"] or p["attachment"] or p["sticker"] or p["quote-timestamp"]
            if not has_content:
                raise user_error("Sending empty message is not allowed")
            if p["quote-timestamp"] is not None:
                if p["quote-author"] is None:
                    raise user_error("Quote author parameter is missing")
                self.resolve(p["quote-author"])
            check_ranges("textStyle", p["text-style"])
            for target in check_ranges("mention", p["mention"]):
                self.resolve(target)
            for path in [*(p["attachment"] or []), p["preview-image"]]:
                if path and not path.startswith("data:") and not os.path.isfile(path):
                    raise java_exception(
                        "UnexpectedErrorException",
                        f"Failed to send message: {path}: No such file (AttachmentInvalidException)",
                    )
        elif method == "sendPollCreate":
            options = p["option"]
            if not 2 <= len(options) <= 10 or any(not 1 <= len(o) <= 100 for o in options):
                raise user_error("Poll needs 2 to 10 options of 1 to 100 characters")
        elif method == "sendReceipt":
            if p["type"] not in (None, "read", "viewed"):
                raise user_error(f"Unknown receipt type: {p['type']}")
        for author in ("target-author", "poll-author"):
            if p.get(author) is not None:
                self.resolve(p[author])

    def next_timestamp(self):
        """ManagerImpl.getNextMessageTimestamp: unique and increasing."""
        self._last_timestamp = max(int(time.time() * 1000), self._last_timestamp + 1)
        return self._last_timestamp

    # --- Contacts, profile and lists ---

    def _listContacts(self, p):
        # RecipientStore.getRecipients: only contacts unless told otherwise, and
        # our own account need not be one.
        people, contacts = self.state["people"], self.state["contacts"]
        listed = people if p["all-recipients"] else [uuid for uuid in contacts if self._is_contact(uuid)]
        if p["recipient"]:
            wanted = {self.resolve(recipient)["uuid"] for recipient in p["recipient"]}
            listed = [uuid for uuid in listed if uuid in wanted]
        return [
            records.contact(
                people[uuid],
                unregistered=not people[uuid]["registered"],
                profile=self.state["profile"] if uuid == self.state["me"] else None,
                **contacts.get(uuid, {}),
            )
            for uuid in listed
        ]

    def _is_contact(self, uuid):
        """RecipientStore.SQL_IS_CONTACT, as far as the fake has the fields."""
        contact = self.state["contacts"][uuid]
        return contact["named"] or contact["sharing"] or contact["blocked"] or contact["expiration"] > 0

    def _listGroups(self, p):
        wanted = p["group-id"] or self.state["groups"]
        groups = [self._group(group_id, must_be_member=False) for group_id in wanted]
        return [records.group_listing(group, self.state["people"]) for group in groups]

    def _listIdentities(self, p):
        verified = self.state.get("verified", [])
        return [records.identity(self.state["people"][uuid], uuid in verified) for uuid in self.state["contacts"]]

    def _version(self, p):
        return {"version": self.state["version"]}

    def _getUserStatus(self, p):
        """GetUserStatusCommand.JsonUserStatus; number and username are NON_NULL."""
        statuses = []
        for number in p["recipient"] or []:
            person = self.resolve(number)
            uuid = person["uuid"] if person["registered"] else None
            statuses.append(
                {"recipient": number, "number": person["number"], "uuid": uuid, "isRegistered": bool(uuid)}
            )
        for name in p["username"] or []:
            person = self.resolve(f"u:{name}")
            uuid = person["uuid"] if person["registered"] else None
            statuses.append({"recipient": name, "username": name, "uuid": uuid, "isRegistered": bool(uuid)})
        return statuses

    def _sendSyncRequest(self, p):
        # The phone answers with its contact list; signal-cli stores it, then
        # announces it (IncomingMessageHandler, JsonSyncMessage).
        for uuid in self.state["unsynced"]:
            self.state["contacts"][uuid] = new_contact(named=True)
        self.state["unsynced"] = []
        self.notify(records.contacts_sync(self.next_timestamp()))
        return {}

    def _updateContact(self, p):
        for uuid in self._registered([p["recipient"]]):
            stored = self.state["contacts"].setdefault(uuid, new_contact())
            if p["expiration"] is not None:
                stored["expiration"] = p["expiration"]
        return {}

    def _updateProfile(self, p):
        # ProfileHelper.setProfile: null keeps the old value, "" replaces it.
        for dest, key in (
            ("given-name", "givenName"),
            ("family-name", "familyName"),
            ("about", "about"),
            ("about-emoji", "aboutEmoji"),
        ):
            if p[dest] is not None:
                self.state["profile"][key] = p[dest]
        return {}

    def _block(self, p, blocked=True):
        for uuid in self._registered(p["recipient"]):
            # ContactHelper.setContactBlocked ends profile sharing with a
            # block. Unblocking also accepts (SyncHelper), which starts it.
            self.state["contacts"].setdefault(uuid, new_contact()).update(blocked=blocked, sharing=not blocked)
        for group_id in p["group-id"] or []:
            self._group(group_id, must_be_member=False)["blocked"] = blocked
        return {}

    def _unblock(self, p):
        return self._block(p, blocked=False)

    def _trust(self, p):
        [uuid] = self._registered([p["recipient"]])
        if not p["trust-all-known-keys"] and p["verified-safety-number"] is None:
            raise user_error("You need to specify the fingerprint/safety number you have verified")
        if p["verified-safety-number"] not in (None, records.safety_number(uuid)):
            raise user_error("Failed to set the trust for this number")
        self.state.setdefault("verified", []).append(uuid)
        return {}

    def _sendMessageRequestResponse(self, p):
        if p["type"].upper() not in ("ACCEPT", "DELETE"):
            raise java_exception("IllegalArgumentException", f"No enum constant {p['type'].upper()}")
        if not (p["recipient"] or p["group-id"] or p["username"]):
            raise user_error("No recipients given")
        return {}

    # --- Groups: UpdateGroupCommand, QuitGroupCommand and GroupHelper ---

    def _updateGroup(self, p):
        members = self._registered(p["member"])
        removed = self._registered(p["remove-member"])
        admins = self._registered(p["admin"])
        me = self.state["me"]
        created = p["group-id"] is None
        if created:
            group_id = base64.b64encode(os.urandom(32)).decode()
            group = {
                "id": group_id,
                "name": "",
                "description": "",
                "is_member": True,
                "blocked": False,
                "expiration": 0,
                "members": [me],
                "admins": [me],
            }
            self.state["groups"][group_id] = group
        else:
            group_id = p["group-id"]
            group = self._group(group_id)
        for field in ("name", "description", "expiration"):
            if p[field] is not None:
                group[field] = p[field]
        kept = [uuid for uuid in group["members"] if uuid not in removed]
        group["members"] = kept + [uuid for uuid in members if uuid not in kept]
        group["admins"] = [uuid for uuid in {*group["admins"], *admins} if uuid in group["members"]]
        response = self._group_update_results(group)
        if created:
            response["groupId"] = group_id
        return response

    def _quitGroup(self, p):
        group = self._group(p["group-id"], must_be_member=False)
        if not group["is_member"]:
            return {}  # QuitGroupCommand only logs NotAGroupMemberException
        me = self.state["me"]
        new_admins = [uuid for uuid in self._registered(p["admin"]) if uuid in group["members"]]
        if group["admins"] == [me] and len(group["members"]) > 1 and not new_admins:
            raise user_error(
                "You need to specify a new admin with --admin: "
                f"User is last admin in group: {group['name']} ({group['id']})"
            )
        group["is_member"] = False
        group["members"] = [uuid for uuid in group["members"] if uuid != me]
        group["admins"] = [uuid for uuid in group["admins"] if uuid != me] + new_admins
        response = self._group_update_results(group)
        if p["delete"]:
            del self.state["groups"][group["id"]]
        return response

    def _group_update_results(self, group):
        """SendGroupMessageResults: like a send, but without a groupId per entry."""
        others = [uuid for uuid in group["members"] if uuid != self.state["me"]]
        results = [records.send_result(self.state["people"][uuid]) for uuid in others]
        return {"timestamp": self.next_timestamp(), "results": results}
