"""Polls."""

from records import ALICE, BOB, CAROL, CLUB, message, phone_sent, poll_create, poll_terminate, poll_vote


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
    t.sees("Pizza night?", "Friday", "Saturday")
    t.stored([(CLUB.id,)], "SELECT conversation_id FROM messages WHERE timestamp_ms = ?", asked)


CLOSED = "SELECT json_extract(poll_data, '$.closed') FROM messages WHERE timestamp_ms = ?"


def poll_ended_by_its_author(t):
    """A poll ends when its author ends it, also from the phone."""
    t.start()
    t.open_chat(CLUB)
    for author in (ALICE, CAROL):
        asked = t.timestamp()
        t.receive(message(author, asked, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday")))
        t.stored([(0,)], CLOSED, asked)
        t.receive(message(author, t.timestamp(), group=CLUB, **poll_terminate(asked)))
        t.stored([(1,)], CLOSED, asked)
    t.submit('/poll "Snacks?" "Yes" "No"')
    ours = t.delivered("sendPollCreate")["timestamp"]
    t.stored([(0,)], CLOSED, ours)
    t.receive(phone_sent(CLUB, t.timestamp(), **poll_terminate(ours)))
    t.stored([(1,)], CLOSED, ours)


def poll_end_from_another_member(t):
    """A poll stays open when another member's end for it arrives."""
    t.start()
    t.open_chat(CLUB)
    t.submit('/poll "Snacks?" "Yes" "No"')
    ours = t.delivered("sendPollCreate")["timestamp"]
    t.stored([(0,)], CLOSED, ours)
    theirs = t.timestamp()
    end = [message(BOB, t.timestamp(), group=CLUB, **poll_terminate(asked)) for asked in (theirs, ours)]
    # The first one comes before its poll.
    t.receive(end[0])
    t.receive(message(ALICE, theirs, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday")))
    t.receive(*end)
    t.catch_up(CLUB)
    t.stored([(0,)], CLOSED, ours)
    t.stored([(0,)], CLOSED, theirs)
    t.restart()
    t.stored([(0,)], CLOSED, ours)
    t.stored([(0,)], CLOSED, theirs)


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
    t.delivered("sendPollVote", groupId=CLUB.id, pollTimestamp=asked, option=[0], voteCount=1)


def _vote(t, *keys):
    """Vote on the selected poll; `keys` move and tick in the overlay."""
    _open_vote_menu(t)
    t.press(*keys)
    t.press("Enter")


def vote_menu_shows_my_vote(t):
    """The vote menu opens with my current vote ticked, also one from my phone."""
    t.start()
    t.open_chat(CLUB)
    asked = t.timestamp()
    t.receive(message(ALICE, asked, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday", multiple=False)))
    t.sees("Pizza night?", "Friday", "Saturday")
    t.normal_mode()
    _open_vote_menu(t)
    t.sees("[ ] Friday", "[ ] Saturday")
    t.press("Enter")
    t.sees("Pick an option with Space first", "[ ] Friday")
    t.press("j", "Space")
    t.press("Enter")
    t.delivered("sendPollVote", pollTimestamp=asked, option=[1], voteCount=1)

    t.restart()
    t.open_chat(CLUB)
    t.normal_mode()
    _open_vote_menu(t)
    t.sees("[ ] Friday", "[x] Saturday")
    # The same vote can be sent again: before v1.18.1 none reached anyone.
    t.press("Enter")
    t.delivered("sendPollVote", pollTimestamp=asked, option=[1], voteCount=2)

    _vote(t, "Space")
    t.delivered("sendPollVote", pollTimestamp=asked, option=[0], voteCount=3)
    t.receive(phone_sent(CLUB, t.timestamp(), **poll_vote(ALICE, asked, [1], 4)))
    t.stored([("[1]",)], "SELECT option_indexes FROM poll_votes WHERE poll_timestamp = ?", asked)
    _open_vote_menu(t)
    t.sees("[ ] Friday", "[x] Saturday")


def _open_vote_menu(t):
    t.press("Enter")
    t.sees("Actions", "Vote")
    t.press("v")
    t.no_longer_sees("Actions")


def vote_while_signal_cli_is_down(t):
    """A vote that signal-cli never takes is undone; a later one counts."""
    votes = "SELECT option_indexes FROM poll_votes WHERE poll_timestamp = ?"
    t.start()
    t.open_chat(CLUB)
    asked = t.timestamp()
    t.receive(message(ALICE, asked, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday")))
    t.sees("Pizza night?", "Friday", "Saturday")
    t.normal_mode()
    t.signal_cli_exits_on_start(after=2.5, stderr="Connection closed!", times=2)
    t.kill_signal_cli(stderr="Connection closed!")
    t.sees("● reconnecting (1/6)")
    _vote(t, "Space")
    t.stored([("[0]",)], votes, asked)
    t.sees("retrying in 2s (2/6)")
    t.stored([], votes, asked)
    t.sees("retrying in 4s (3/6)")
    _vote(t, "Space")
    t.sees("Vote not sent, so it was undone: signal-cli is not running")
    t.stored([], votes, asked)
    t.sees("● connected")
    _vote(t, "j", "Space")
    t.delivered("sendPollVote", pollTimestamp=asked, option=[1])
    t.stored([("[1]",)], votes, asked)
    assert len(t.rpc("request", "sendPollVote")) == 1


def failed_vote_on_received_poll(t):
    """A changed vote counts up; one that fails puts the previous one back."""
    votes = "SELECT option_indexes FROM poll_votes WHERE poll_timestamp = ?"
    t.start()
    t.open_chat(CLUB)
    asked = t.timestamp()
    t.receive(message(ALICE, asked, group=CLUB, **poll_create("Pizza night?", "Friday", "Saturday")))
    t.sees("Pizza night?", "Friday", "Saturday")
    t.normal_mode()
    _vote(t, "Space")
    t.delivered("sendPollVote", pollAuthor=ALICE.number, pollTimestamp=asked, option=[0], voteCount=1)
    t.stored([("[0]",)], votes, asked)
    t.rules({"method": "sendPollVote", "fail": "network"})
    _vote(t, "Space", "j", "Space")
    t.requested("sendPollVote", pollTimestamp=asked, voteCount=2)
    t.sees("Vote not sent")
    t.stored([("[0]",)], votes, asked)
    t.restart()
    t.open_chat(CLUB)
    t.sees_line("✓", "Friday")
    t.stored([("[0]",)], votes, asked)
