"""Polls."""

from records import ALICE, CLUB, message, poll_create


def create_poll(t):
    """A new poll goes out with all its options."""
    t.start()
    t.open_chat(CLUB)
    t.submit('/poll "Where to?" "North wall" "South wall"')
    t.delivered("sendPollCreate", groupId=CLUB.id, question="Where to?", option=["North wall", "South wall"])
    t.sees("Where to?", "North wall", "South wall")


def poll_received(t):
    """A received poll is shown and stored."""
    t.start()
    t.open_chat(CLUB)
    asked = t.timestamp()
    t.receive(message(ALICE, asked, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday")))
    t.xfail(910)
    t.sees("Pizza night?", "Friday", "Saturday")
    t.stored([(CLUB.id,)], "SELECT conversation_id FROM messages WHERE timestamp_ms = ?", asked)


def vote_in_poll(t):
    """A vote reaches the others."""
    t.start()
    t.open_chat(CLUB)
    t.submit('/poll "Snacks?" "Yes" "No"')
    asked = t.delivered("sendPollCreate")["timestamp"]
    t.stored([(asked,)], "SELECT timestamp_ms FROM messages")
    t.normal_mode()
    t.press("Enter")
    t.sees("Actions", "Vote")
    t.press("v")
    t.no_longer_sees("Actions")
    t.press("Space")
    t.press("Enter")
    t.requested("sendPollVote", pollTimestamp=asked)
    t.xfail(912, rejects=["sendPollVote"])
    t.delivered("sendPollVote", groupId=CLUB.id, pollTimestamp=asked, option=[0])
