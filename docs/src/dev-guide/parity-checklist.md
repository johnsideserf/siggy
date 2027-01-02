# Parity checklist

siggy can be built with one of two engines: signal-cli, which all releases use,
and native, which is a preview. This page lists what the native build has to do
as well as the signal-cli build before it can become the default, and how to
check it by hand against real Signal servers.

The automated tests cover both builds, but not Signal itself, a phone, or
another person's app.

## Before you start

You need the account under test with its phone, and a second person or account.
Use an account you can afford to lose if the build writes to the account in a
new way.

- Build with `cargo build --no-default-features --features native-backend`.
- `siggy --version` has to end in `(native)`.
- Link into an empty profile: set `XDG_CONFIG_HOME`, `XDG_DATA_HOME`,
  `XDG_STATE_HOME` and `XDG_CACHE_HOME` to an empty folder for this command.
- That folder holds the account's keys. Delete it when you are done, and remove
  the device on the phone.
- Send one message from the phone first and see it arrive before you go on. A
  message that siggy loses is not sent again.

Look at both sides each time. After the last check restart siggy: everything
has to look the same as before.

## Checks

**Last verified** names the version, or the master commit, of the last run that
passed with the native build. A dash means that it was never checked in full
against Signal.

| # | Check | Last verified |
|---|---|---|
| 1 | Link as a new device. Contacts, groups and names appear | - |
| 2 | 1:1 text both ways, also one sent from the phone | - |
| 3 | Bold, italic, spoiler, a mention and a link preview, both ways | - |
| 4 | Group text both ways. The group's name and members are right | - |
| 5 | A photo, a file and a voice message, both ways. Files land in the download folder | - |
| 6 | Reaction: add, change, remove, both ways | - |
| 7 | Reply, both ways, also to a photo | - |
| 8 | Edit, both ways, also the caption of a photo | - |
| 9 | Delete for everyone, both ways | - |
| 10 | Disappearing messages: set the timer on each side. It applies to both | - |
| 11 | Typing, delivered and read, both ways. Reading on the phone clears the unread count | - |
| 12 | Poll: create, vote, end, both ways | - |
| 13 | Pin and unpin, both ways | - |
| 14 | Receive a sticker, a shared contact and a missed call | - |
| 15 | Message request: accept one, delete one. The phone follows | - |
| 16 | Block on the phone: siggy shows it. Block in siggy: nothing more arrives here | - |
| 17 | Delete a chat on the phone: it goes here too, newer messages stay | - |
| 18 | `/verify`: the number is the same as on the other person's phone | - |
| 19 | The other person reinstalls Signal: the notice appears. If they were verified, messages are held until you confirm | - |
| 20 | `/profile` shows name and about as on the phone. Change the about text and emoji: the phone shows them, and name, picture, badges, payments and who can see your number stay as they were | - |
| 21 | Start a chat by username | - |
| 22 | Close siggy, receive 10 messages, start it: all are there, once | - |
| 23 | `kill -9` while messages arrive, start it: all are there, once | - |
| 24 | Lose the network for a minute: siggy reconnects. A message sent meanwhile goes out once or shows as failed | - |
| 25 | `--check`, `--send`, `--receive` and `--watch` | - |
| 26 | `/group`: create a group. The phone shows it, with you as its only member and admin, without a message request, and its link is off | - |
| 27 | Rename that group and set its timer, then turn it off. The phone shows each change once, and everything else in the group stays as it was | - |
| 28 | Leave that group while you are alone in it. The phone shows that you left. In siggy the chat is in the archive, also after a restart, and a message in it fails | - |
| 29 | Leave a group that has another admin. The others see it once, and nobody's role changes. As the only admin among others, siggy refuses | - |
| 30 | Leave a group on the phone, and have an admin remove you from another. Both chats go to the archive, and come back once you are added again | - |

## Known gaps

These work with signal-cli and not in the native build, so they are no failures
of a run:

- Change the name in your profile, and add or remove group members:
  [#999](https://github.com/johnsideserf/siggy/issues/999).
- Decline an invitation to a group. Leaving says to do that on your phone.
- Blocks and verified people from siggy are not passed on to your phone.
- There is no native build for Windows.

## Recording a run

Put the version into the rows that passed. Open an issue for each one that
failed and link it in its row. A row that nobody could check keeps its old
entry.
