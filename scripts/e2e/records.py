"""People, groups and the JSON records signal-cli 0.14.10 writes for them.

Each builder copies one record class from `org.asamk.signal.json` (named in its
docstring) and writes every key that class writes. A field without
`@JsonInclude(NON_NULL)` is always present, as `null` when it has no value;
siggy bugs have hidden behind fixtures that left such keys out.

All numbers are from +1-202-555-01xx, the range reserved for fiction.
"""

import base64
from dataclasses import dataclass


@dataclass(frozen=True)
class Person:
    name: str
    number: str | None  # None: signal-cli doesn't know it (number privacy)
    uuid: str
    username: str | None = None

    @property
    def id(self):
        """RecipientAddress.getLegacyIdentifier: also siggy's conversation id."""
        return self.number or self.uuid


@dataclass(frozen=True)
class Group:
    id: str
    name: str
    members: tuple
    admins: tuple = ()


ME = Person("Me", "+12025550100", "00000000-0000-4000-8000-000000000100")
ALICE = Person("Alice", "+12025550101", "00000000-0000-4000-8000-000000000101")
BOB = Person("Bob", "+12025550102", "00000000-0000-4000-8000-000000000102")
# Known by uuid only. Use her next to Alice in every person-related scenario.
CAROL = Person("Carol", None, "00000000-0000-4000-8000-000000000103")
STRANGER = Person("Sam", "+12025550199", "00000000-0000-4000-8000-000000000199")

# A v2 group id is 32 bytes (GroupId.unknownVersion rejects any other length
# than 16 and 32).
CLUB = Group(
    base64.b64encode(b"fictional-climbing-club-group-id").decode(),
    "Climbing Club",
    (ME, ALICE, BOB, CAROL),
    admins=(ALICE,),
)


# --- Answers to requests ---------------------------------------------------


def contact(person, *, blocked=False, expiration=0, named=True, sharing=True, unregistered=False, profile=None):
    """JsonContact, as ListContactsCommand fills it. `profile` has the names
    and about texts if they differ from the default ones. For someone the user
    hasn't `named`, Contact.getName returns an empty text."""
    return {
        "number": person["number"],
        "uuid": person["uuid"],
        "username": person["username"],
        "name": person["name"] if named else "",
        "givenName": person["name"] if named else None,
        "familyName": None,
        "nickName": None,
        "nickGivenName": None,
        "nickFamilyName": None,
        "note": None,
        "color": None,
        "isArchived": False,
        "isBlocked": blocked,
        "isHidden": False,
        "messageExpirationTime": expiration,
        "profileSharing": sharing,
        "unregistered": unregistered,
        "profile": {
            "lastUpdateTimestamp": 1700000000000,
            "givenName": person["name"],
            "familyName": None,
            "about": None,
            "aboutEmoji": None,
            "hasAvatar": False,
            "mobileCoinAddress": None,
            "badges": [],
            **(profile or {}),
        },
    }


def safety_number(uuid):
    """Sixty digits, as Util.formatSafetyNumber writes them. Made up from the uuid."""
    digits = uuid[-3:] + "00"
    return " ".join([digits] * 12)


def identity(person, verified):
    """ListIdentitiesCommand.JsonIdentity."""
    return {
        "number": person["number"],
        "uuid": person["uuid"],
        "fingerprint": "05" * 33,
        "safetyNumber": safety_number(person["uuid"]),
        "scannableSafetyNumber": None,
        "trustLevel": "TRUSTED_VERIFIED" if verified else "TRUSTED_UNVERIFIED",
        "addedTimestamp": 1700000000000,
    }


def group_listing(group, people):
    """ListGroupsCommand.JsonGroup. `group` is the fake's stored state."""

    def address(uuid):
        return {"number": people[uuid]["number"], "uuid": uuid}

    return {
        "id": group["id"],
        "name": group["name"],
        "description": group["description"],
        "isMember": group["is_member"],
        "isBlocked": group["blocked"],
        "messageExpirationTime": group["expiration"],
        "members": [{**address(uuid), "isAdmin": uuid in group["admins"]} for uuid in group["members"]],
        "pendingMembers": [],
        "requestingMembers": [],
        "admins": [address(uuid) for uuid in group["admins"]],
        "banned": [],
        "permissionAddMember": "EVERY_MEMBER",
        "permissionEditDetails": "EVERY_MEMBER",
        "permissionSendMessage": "EVERY_MEMBER",
        "groupInviteLink": None,
        "isTerminated": False,
    }


def send_result(address, kind="SUCCESS", group_id=None, retry_after=None):
    """JsonSendMessageResult; groupId and retryAfterSeconds are NON_NULL."""
    result = {"recipientAddress": {key: address[key] for key in ("uuid", "number", "username")}}
    if group_id is not None:
        result["groupId"] = group_id
    result["type"] = kind
    if retry_after is not None:
        result["retryAfterSeconds"] = retry_after
    return result


# --- Notifications ---------------------------------------------------------


def envelope(source, timestamp, **body):
    """JsonMessageEnvelope inside a `receive` notification.

    `jsonRpc` starts receiving by itself, which is an internal subscription:
    params hold the envelope directly, without a `subscription` key.
    """
    return {
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {
            "envelope": {
                "source": source.id,
                "sourceNumber": source.number,
                "sourceUuid": source.uuid,
                "sourceName": source.name,
                "sourceDevice": 1,
                "timestamp": timestamp,
                "serverReceivedTimestamp": timestamp + 20,
                "serverDeliveredTimestamp": timestamp + 40,
                **body,
            },
            "account": ME.number,
        },
    }


def data_message(timestamp, text=None, group=None, **extra):
    """JsonDataMessage. `extra` holds the NON_NULL fields (reaction, quote, ...)."""
    record = {
        "timestamp": timestamp,
        "message": text,
        "expiresInSeconds": 0,
        "isExpirationUpdate": False,
        "viewOnce": False,
        "isEndSession": False,
        "isProfileKeyUpdate": False,
        "hasProfileKey": True,
        **extra,
    }
    if group is not None:
        # JsonGroupInfo
        record["groupInfo"] = {
            "groupId": group.id,
            "groupName": group.name,
            "revision": 1,
            "type": "DELIVER",
        }
    return record


def message(sender, timestamp, text=None, group=None, **extra):
    return envelope(sender, timestamp, dataMessage=data_message(timestamp, text, group, **extra))


def group_update(sender, timestamp, group):
    """What the members get when `sender` changed the group: JsonGroupInfo
    doesn't say what is new. signal-cli has fetched the group by then."""
    frame = message(sender, timestamp, group=group)
    frame["params"]["envelope"]["dataMessage"]["groupInfo"].update(type="UPDATE", revision=2)
    return frame


def edit(sender, timestamp, target, text, group=None):
    """JsonEditMessage. `target` is the revision being replaced."""
    return envelope(sender, timestamp, editMessage=_edit_record(timestamp, target, text, group))


def _edit_record(timestamp, target, text, group):
    return {"targetSentTimestamp": target, "dataMessage": data_message(timestamp, text, group)}


def _destination(to):
    """JsonSyncDataMessage's destination: three nulls for a group."""
    person = to if isinstance(to, Person) else None
    return {
        "destination": person.id if person else None,
        "destinationNumber": person.number if person else None,
        "destinationUuid": person.uuid if person else None,
    }


def phone_sent(to, timestamp, text=None, **extra):
    """A message we sent from the phone, to a Person or a Group."""
    group = to if isinstance(to, Group) else None
    sent = {**_destination(to), **data_message(timestamp, text, group, **extra)}
    return envelope(ME, timestamp, syncMessage={"sentMessage": sent})


def phone_edited(to, timestamp, target, text):
    """An edit made on the phone: `editMessage` replaces the data message keys."""
    group = to if isinstance(to, Group) else None
    sent = {**_destination(to), "editMessage": _edit_record(timestamp, target, text, group)}
    return envelope(ME, timestamp, syncMessage={"sentMessage": sent})


def phone_read(timestamp, *read):
    """JsonSyncReadMessage: (sender, timestamp) pairs, never a group."""
    entries = [{**_address("sender", person), "timestamp": ts} for person, ts in read]
    return envelope(ME, timestamp, syncMessage={"readMessages": entries})


def contacts_sync(timestamp):
    """JsonSyncMessage announcing that the contact list was stored."""
    return envelope(ME, timestamp, syncMessage={"type": "CONTACTS_SYNC"})


def blocks_sync(timestamp, *blocked):
    """JsonSyncMessage with everyone the phone blocks: people by
    RecipientAddress.getLegacyIdentifier, groups by id."""
    people = [chat.id for chat in blocked if isinstance(chat, Person)]
    groups = [chat.id for chat in blocked if isinstance(chat, Group)]
    return envelope(ME, timestamp, syncMessage={"blockedNumbers": people, "blockedGroupIds": groups})


def call(sender, timestamp, call_id, hangup=None):
    """JsonCallMessage: `sender` calls, or (`hangup`) the call ends. A type
    other than NORMAL is what one of our other devices did."""
    if hangup:
        body = {"hangupMessage": {"id": call_id, "type": hangup, "deviceId": 1}}
    else:
        body = {"offerMessage": {"id": call_id, "type": "AUDIO_CALL", "opaque": "AAAA"}}
    return envelope(sender, timestamp, callMessage=body)


def receipt(sender, timestamp, kind, *targets):
    """JsonReceiptMessage; `kind` is delivery, read or viewed."""
    record = {
        "when": timestamp,
        "isDelivery": kind == "delivery",
        "isRead": kind == "read",
        "isViewed": kind == "viewed",
        "timestamps": list(targets),
    }
    return envelope(sender, timestamp, receiptMessage=record)


# --- Parts of a data message, for message(..., **part) ----------------------


def _address(prefix, person):
    return {prefix: person.id, f"{prefix}Number": person.number, f"{prefix}Uuid": person.uuid}


def reaction(emoji, author, target, remove=False):
    """JsonReaction"""
    record = {
        "emoji": emoji,
        **_address("targetAuthor", author),
        "targetSentTimestamp": target,
        "isRemove": remove,
    }
    return {"reaction": record}


def pin(author, target, seconds=-1):
    """JsonPinMessage: for good by default"""
    record = {**_address("targetAuthor", author), "targetSentTimestamp": target, "pinDurationSeconds": seconds}
    return {"pinMessage": record}


def story(sender, timestamp):
    """JsonStoryMessage"""
    return envelope(sender, timestamp, storyMessage={"allowsReplies": True, "groupId": None, "fileAttachment": None})


def story_context(author, target):
    """JsonStoryContext: the message replies to a story"""
    record = {"authorNumber": author.number, "authorUuid": author.uuid, "sentTimestamp": target}
    return {"storyContext": record}


def quote(author, target, text):
    """JsonQuote"""
    return {"quote": {"id": target, **_address("author", author), "text": text, "attachments": []}}


def shared_contact(given, phone):
    """JsonSharedContact"""
    name = {"nickname": None, "given": given, "family": None, "prefix": None, "suffix": None, "middle": None}
    numbers = [{"value": phone, "type": "MOBILE", "label": None}]
    return {"contacts": [{"name": name, "phone": numbers, "organization": None}]}


def sticker(pack, number, emoji):
    """JsonSticker"""
    return {"sticker": {"packId": pack, "stickerId": number, "emoji": emoji}}


def payment(note):
    """JsonPayment"""
    return {"payment": {"note": note, "receipt": "AAAA"}}


def remote_delete(target):
    """JsonRemoteDelete"""
    return {"remoteDelete": {"targetTimestamp": target, "timestamp": target}}


def admin_delete(author, target):
    """JsonAdminDelete: a group admin removes `author`'s message."""
    record = {**_address("targetAuthor", author), "targetTimestamp": target, "targetSentTimestamp": target}
    return {"adminDelete": record}


def poll_create(question, *options, multiple=True):
    """JsonPollCreate. There is no text: `message` stays null."""
    return {"pollCreate": {"question": question, "allowMultiple": multiple, "options": list(options)}}


def poll_vote(author, target, options, count):
    """JsonPollVote: a vote on `author`'s poll."""
    record = {
        **_address("author", author),
        "targetSentTimestamp": target,
        "optionIndexes": list(options),
        "voteCount": count,
    }
    return {"pollVote": record}


def poll_terminate(target):
    """JsonPollTerminate"""
    return {"pollTerminate": {"targetSentTimestamp": target}}


def attachment(file_id, content_type, filename, size):
    """JsonAttachment"""
    record = {
        "contentType": content_type,
        "filename": filename,
        "id": file_id,
        "size": size,
        "width": None,
        "height": None,
        "caption": None,
        "uploadTimestamp": 1700000000000,
        "isVoiceNote": False,
    }
    return {"attachments": [record]}
