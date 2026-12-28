"""The signal-cli JSON-RPC commands siggy uses, and how signal-cli reads their params.

Taken from the signal-cli 0.14.10 source, not from siggy's code or fixtures.
Java class names refer to `org.asamk.signal.commands` unless noted. When siggy
starts using another method or param, add it here from its command class.

Over JSON-RPC, signal-cli skips the argparse layer: the params object becomes a
`JsonRpcNamespace`, and "required" or "type" in the subparser has no effect.
What counts is how the command's `handleCommand` reads each value, so that is
what this module reproduces, Java cast errors included.
"""

import re
from dataclasses import dataclass, field

INT_MIN, INT_MAX = -(2**31), 2**31 - 1

# Error codes: SignalJsonRpcCommandHandler and JsonRpcResponse.Error.
USER_ERROR = -1
IO_ERROR = -3
UNTRUSTED_KEY_ERROR = -4
RATELIMIT_ERROR = -5
CAPTCHA_REJECTED_ERROR = -6
METHOD_NOT_FOUND = -32601
INTERNAL_ERROR = -32603


class RpcError(Exception):
    """A JSON-RPC error reply. `response` ends up in `error.data.response`."""

    def __init__(self, code, message, response=None):
        super().__init__(message)
        self.code = code
        self.message = message
        self.response = response

    def to_json(self):
        # JsonRpcResponse.Error writes `data` even when it is null.
        data = None if self.response is None else {"response": self.response}
        return {"code": self.code, "message": self.message, "data": data}


def user_error(message):
    return RpcError(USER_ERROR, message)


def java_exception(name, message):
    """An exception no command catches: SignalJsonRpcCommandHandler.runCommand."""
    return RpcError(INTERNAL_ERROR, f"{message} ({name})")


def java_type(value):
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "Boolean"
    if isinstance(value, int):
        return "Integer" if INT_MIN <= value <= INT_MAX else "Long"
    return {str: "String", list: "ArrayList", dict: "LinkedHashMap", float: "Double"}[type(value)]


def cast_error(value, wanted):
    return java_exception("ClassCastException", f"class {java_type(value)} cannot be cast to class {wanted}")


def java_string(value):
    """Object.toString() for the types Jackson produces."""
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, list):
        return "[" + ", ".join(java_string(item) for item in value) + "]"
    return str(value)


def camel_case(dest):
    """Util.dashSeparatedToCamelCaseString."""
    first, *rest = dest.split("-")
    return first + "".join(part[:1].upper() + part[1:].lower() for part in rest)


class Namespace:
    """JsonRpcNamespace over argparse4j's Namespace."""

    def __init__(self, params):
        self.params = params

    def get(self, dest):
        value = self.params.get(dest)
        return value if value is not None else self.params.get(camel_case(dest))

    def get_string(self, dest):
        # Calls toString(), so a list becomes "[x]" instead of an error.
        value = self.get(dest)
        return None if value is None else java_string(value)

    def get_list(self, dest):
        value = self.get(dest)
        if value is None:
            value = self.get(dest + "s")
            if value is not None and not isinstance(value, list):
                raise cast_error(value, "List")
        elif not isinstance(value, list):
            return [value]
        return value

    def get_typed(self, dest, wanted):
        """getInt, getLong and getBoolean cast; they never convert."""
        value = self.get(dest)
        if value is not None and java_type(value) != wanted:
            raise cast_error(value, wanted)
        return value


@dataclass(frozen=True)
class Param:
    """One value a command reads. `dest` is the name used in handleCommand."""

    dest: str
    kind: str  # string, int, long, flag, or a list: strings, ints, longs
    required: bool = False

    ELEMENT_TYPES = {"strings": "String", "ints": "Integer", "longs": "Long"}
    SCALAR_TYPES = {"int": "Integer", "long": "Long", "flag": "Boolean"}

    def accepted_keys(self):
        names = [self.dest, self.dest + "s"] if self.kind in self.ELEMENT_TYPES else [self.dest]
        return {key for name in names for key in (name, camel_case(name))}

    def read(self, namespace):
        if self.kind == "string":
            value = namespace.get_string(self.dest)
        elif self.kind in self.SCALAR_TYPES:
            value = namespace.get_typed(self.dest, self.SCALAR_TYPES[self.kind])
        else:
            value = namespace.get_list(self.dest)
            for item in value or []:
                if java_type(item) != self.ELEMENT_TYPES[self.kind]:
                    raise cast_error(item, self.ELEMENT_TYPES[self.kind])
        if value is None and self.required:
            # Unboxing null, or a null string handed to a parser.
            raise java_exception("NullPointerException", f'"{self.dest}" is null')
        return bool(value) if self.kind == "flag" else value


@dataclass(frozen=True)
class Command:
    java_class: str
    params: tuple = field(default=())
    # What an IOException (no network) turns into, see account.py:
    # "results" = one NETWORK_FAILURE entry per recipient, "io" = -3,
    # "unexpected" = -32603, None = the command never touches the network.
    offline: str | None = None

    def read_params(self, params):
        """Return ({dest: value}, [keys signal-cli would silently ignore])."""
        namespace = Namespace(params)
        # `account` is taken out before the command runs (getManagerFromParams).
        known = {"account"}.union(*(param.accepted_keys() for param in self.params))
        ignored = sorted(set(params) - known)
        return {param.dest: param.read(namespace) for param in self.params}, ignored


def required(kind, *dests):
    return tuple(Param(dest, kind, required=True) for dest in dests)


def optional(kind, *dests):
    return tuple(Param(dest, kind) for dest in dests)


# CommandUtil.getRecipientIdentifiers, shared by most send commands.
RECIPIENTS = optional("strings", "recipient", "group-id", "username") + optional("flag", "note-to-self")
NOTIFY = optional("flag", "notify-self")

COMMANDS = {
    "send": Command(
        "SendCommand",
        RECIPIENTS
        + NOTIFY
        + optional(
            "strings",
            "attachment",
            "attachment-dimensions",
            "attachment-blurhash",
            "mention",
            "text-style",
            "quote-mention",
            "quote-attachment",
            "quote-text-style",
        )
        + optional(
            "string",
            "message",
            "quote-author",
            "quote-message",
            "sticker",
            "preview-url",
            "preview-title",
            "preview-description",
            "preview-image",
            "story-author",
        )
        + optional("long", "timestamp", "quote-timestamp", "story-timestamp", "edit-timestamp")
        + optional("flag", "view-once", "end-session", "no-urgent", "voice-note"),
        offline="results",
    ),
    "remoteDelete": Command(
        "RemoteDeleteCommand", RECIPIENTS + required("long", "target-timestamp"), offline="results"
    ),
    "sendReaction": Command(
        "SendReactionCommand",
        RECIPIENTS
        + NOTIFY
        + required("string", "emoji", "target-author")
        + required("long", "target-timestamp")
        + optional("flag", "remove", "story"),
        offline="results",
    ),
    "sendReceipt": Command(
        "SendReceiptCommand",
        # A single recipient, read with getString: a list does not work here.
        required("string", "recipient")
        + required("longs", "target-timestamp")
        + optional("string", "type"),
        offline="results",
    ),
    "sendTyping": Command(
        "SendTypingCommand",
        optional("strings", "recipient", "group-id") + optional("flag", "stop"),
        offline="results",
    ),
    "sendPinMessage": Command(
        "SendPinMessageCommand",
        RECIPIENTS
        + NOTIFY
        # The parser's default of -1 does not apply over JSON-RPC.
        + required("int", "pin-duration")
        + required("string", "target-author")
        + required("long", "target-timestamp")
        + optional("flag", "story"),
        offline="results",
    ),
    "sendUnpinMessage": Command(
        "SendUnpinMessageCommand",
        RECIPIENTS
        + NOTIFY
        + required("string", "target-author")
        + required("long", "target-timestamp")
        + optional("flag", "story"),
        offline="results",
    ),
    "sendPollCreate": Command(
        "SendPollCreateCommand",
        RECIPIENTS
        + NOTIFY
        + required("string", "question")
        + required("strings", "option")
        + optional("flag", "no-multi"),
        offline="results",
    ),
    "sendPollVote": Command(
        "SendPollVoteCommand",
        RECIPIENTS
        + NOTIFY
        + required("string", "poll-author")
        + required("long", "poll-timestamp")
        + optional("ints", "option")
        + required("int", "vote-count"),
        offline="results",
    ),
    "sendPollTerminate": Command(
        "SendPollTerminateCommand",
        RECIPIENTS + NOTIFY + required("long", "poll-timestamp"),
        offline="results",
    ),
    "sendMessageRequestResponse": Command(
        "SendMessageRequestResponseCommand",
        optional("strings", "recipient", "group-id", "username") + required("string", "type"),
    ),
    "sendSyncRequest": Command("SendSyncRequestCommand", offline="io"),
    "trust": Command(
        "TrustCommand",
        # Also a single recipient, read with getString.
        required("string", "recipient")
        + optional("string", "verified-safety-number")
        + optional("flag", "trust-all-known-keys"),
    ),
    "updateContact": Command(
        "UpdateContactCommand",
        required("string", "recipient")
        + optional(
            "string", "name", "given-name", "family-name", "nick-given-name", "nick-family-name", "note"
        )
        + optional("int", "expiration"),
        offline="io",
    ),
    "updateProfile": Command(
        "UpdateProfileCommand",
        optional("string", "given-name", "family-name", "about", "about-emoji")
        + optional("string", "mobile-coin-address", "avatar")
        + optional("flag", "remove-avatar"),
        offline="io",
    ),
    "updateGroup": Command(
        "UpdateGroupCommand",
        optional("string", "group-id", "name", "description", "avatar", "link")
        + optional("strings", "member", "remove-member", "admin", "remove-admin", "ban", "unban")
        + optional(
            "string",
            "set-permission-add-member",
            "set-permission-edit-details",
            "set-permission-send-messages",
            "member-label-emoji",
            "member-label",
        )
        + optional("flag", "reset-link")
        + optional("int", "expiration"),
        offline="unexpected",
    ),
    "quitGroup": Command(
        "QuitGroupCommand",
        required("string", "group-id") + optional("strings", "admin") + optional("flag", "delete"),
        offline="io",
    ),
    "block": Command("BlockCommand", optional("strings", "recipient", "group-id"), offline="unexpected"),
    "unblock": Command("UnblockCommand", optional("strings", "recipient", "group-id"), offline="unexpected"),
    "listContacts": Command(
        "ListContactsCommand",
        optional("strings", "recipient")
        + optional("string", "name")
        + optional("flag", "all-recipients", "blocked", "detailed", "internal"),
    ),
    "listGroups": Command("ListGroupsCommand", optional("strings", "group-id") + optional("flag", "detailed")),
    "version": Command("VersionCommand"),
    "listIdentities": Command("ListIdentitiesCommand", optional("string", "number")),
    "getUserStatus": Command("GetUserStatusCommand", optional("strings", "recipient", "username"), offline="io"),
}

_RANGE = re.compile(r"\d+:\d+:(.+)", re.DOTALL)
_STYLES = {"NONE", "BOLD", "ITALIC", "SPOILER", "STRIKETHROUGH", "MONOSPACE"}


def check_ranges(kind, values):
    """SendCommand.parseMentions and parseTextStyles. Returns the third parts."""
    targets = []
    for value in values or []:
        match = _RANGE.fullmatch(value)
        if not match:
            raise user_error(f"Invalid {kind} syntax ({value}) expected 'start:length:...'")
        if kind == "textStyle" and match[1] not in _STYLES:
            raise user_error(f"Invalid style: {match[1]}")
        targets.append(match[1])
    return targets
