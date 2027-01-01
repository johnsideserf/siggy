# Changelog

<!-- Docsite only: siggy-docs.js folds each release below into a
     collapsible section, newest open. Keep this above the first entry. -->
<div class="siggy-accordion" data-open="1"></div>

## v1.22.1

Patch release with a security fix: a received message could crash siggy. Please
upgrade.

### Security

- **A received message can no longer crash siggy.** A specially made message could
  close siggy when its chat was open, and again each time you opened that chat.
  Earlier versions are affected too.

### Fixed

- **The chat's right border stays whole** when a line ends in an emoji or another
  wide character.
- **`/block` works after an unblock on your phone.** siggy could say that the chat was
  already blocked and do nothing. Thanks to
  [@JuanMCanchala](https://github.com/JuanMCanchala)
  ([#1046](https://github.com/johnsideserf/siggy/issues/1046),
  [#1049](https://github.com/johnsideserf/siggy/pull/1049)).

### Changed

- **Drawing the chat takes less time**, most of all when you have scrolled far back in
  a long one.

### Upgrading and downgrading

The database stays at schema v25, so you can go back to v1.22.0 at any time, but that
brings the crash back.

## v1.22.0

Minor release: siggy finishes sending before it quits, the composer wraps between
words, and a `/block` followed by `/unblock` always ends as the last one you typed.

### Added

- **The composer wraps long lines between words.** Before, a word at the edge was cut
  in two. Only a word longer than a whole row is still split, and the text you send
  is unchanged. See
  [Multi-line input](https://siggy.chat/user-guide/features.html#multi-line-input).
  Thanks to [@diegoQuinas](https://github.com/diegoQuinas)
  ([#1039](https://github.com/johnsideserf/siggy/pull/1039)).

### Changed

- **Quitting finishes what you just sent.** A message sent right before `/quit` could
  get lost, and so could a block, an edit or a delete. siggy now finishes them first,
  for at most 5 seconds, and says so in the status bar. Quit again to stop right
  away. With nothing left to send, it closes at once as before
  ([#1042](https://github.com/johnsideserf/siggy/issues/1042)).
- **Marking a message as read on your phone is faster in siggy** when a chat has
  thousands of unread messages: 10 ms instead of 18 ms with 7,000
  ([#1020](https://github.com/johnsideserf/siggy/issues/1020)).

### Fixed

- **`/block` and `/unblock` in a row end as the last one.** signal-cli could carry
  them out in the wrong order. Someone could then stay blocked while siggy showed
  them as unblocked, or the other way round, until a restart
  ([#1020](https://github.com/johnsideserf/siggy/issues/1020)).
- **Popups no longer leave pieces of their border in the chat.** This happened with
  emoji such as ❤️ and with newer ones, mostly after closing the emoji picker. Thanks to
  [@diegoQuinas](https://github.com/diegoQuinas), who fixed the first kind and found the cause of the second
  ([#1040](https://github.com/johnsideserf/siggy/pull/1040),
  [#1041](https://github.com/johnsideserf/siggy/pull/1041)).
  The picker leaves out 9 emoji that are new in Unicode 18, until siggy can draw
  them correctly ([#1048](https://github.com/johnsideserf/siggy/pull/1048)).
- **The composer's cursor is in the right place after half-width katakana** such as
  `ｶﾞ`. It was too far to the left
  ([#1048](https://github.com/johnsideserf/siggy/pull/1048)).

### Known issues

- If you unblock a chat on your phone and then type `/block` in siggy, it can say
  that the chat is already blocked and do nothing. Type `/unblock` first
  ([#1046](https://github.com/johnsideserf/siggy/issues/1046)).
- If you close the terminal window instead of quitting siggy, a message that is still
  being sent can get lost.
- A file that takes longer than 5 seconds to upload shows as failed if you quit
  meanwhile. It may have been sent after all.
- If you unblock a chat on your phone while siggy is open, it stays marked until
  siggy reads the contact list again, at the latest when you restart siggy.
- If you block a chat on your phone while siggy is disconnected, it can still get a
  read receipt right after siggy reconnects.

### Upgrading and downgrading

The database stays at schema v25, so you can go back to v1.21.1 at any time.

### Native backend (preview, not in release builds yet)

- It also finishes what you just sent before siggy quits
  ([#1042](https://github.com/johnsideserf/siggy/issues/1042)).

## v1.21.1

Patch release: messages that share a millisecond no longer get stuck, lost or mixed
up, and people you blocked get no read receipts or typing indicators while siggy
starts.

### Changed

- **The downloads contain the licences.** Next to the program, each archive now has
  siggy's own licence and `THIRD-PARTY-LICENSES.txt` for the libraries in it.
  `install.sh` still installs only the program
  ([#1027](https://github.com/johnsideserf/siggy/pull/1027)).

### Fixed

- **A sent message no longer stays on "sending"** when someone else's message has the
  same millisecond. It had gone out, but showed as failed after a restart
  ([#1023](https://github.com/johnsideserf/siggy/pull/1023)).
- **A message sent from your phone no longer gets lost** when siggy is still sending
  one from the same millisecond
  ([#1024](https://github.com/johnsideserf/siggy/issues/1024)).
- **Both photos of a message show.** The first one stayed blank, and siggy kept
  trying to draw it
  ([#1024](https://github.com/johnsideserf/siggy/issues/1024)).
- **A failed message no longer shows as sent after a restart** when you sent two in
  the same millisecond
  ([#1024](https://github.com/johnsideserf/siggy/issues/1024)).
- **Enter on a search result goes to that message**, also when another one has the
  same millisecond
  ([#1024](https://github.com/johnsideserf/siggy/issues/1024)).
- **No read receipts or typing before siggy knows who is blocked.** If you opened a
  chat right after the start, someone you had blocked on your phone could see that
  you read or typed. siggy now waits for the block list, for up to a minute after
  connecting. See
  [Block and unblock](https://siggy.chat/user-guide/features.html#block-and-unblock)
  ([#1025](https://github.com/johnsideserf/siggy/pull/1025)).
- **An archived chat stays archived when siggy learns the person's phone number**
  ([#1022](https://github.com/johnsideserf/siggy/pull/1022)).
- **A call you answered on your phone no longer shows as missed** when siggy starts
  without a connection for more than 90 seconds
  ([#1022](https://github.com/johnsideserf/siggy/pull/1022)).

### Known issues

- If you unblock a chat on your phone while siggy is open, it stays marked until
  siggy reads the contact list again, at the latest when you restart siggy.
- If you block a chat on your phone while siggy is disconnected, it can still get a
  read receipt right after siggy reconnects.

### Upgrading and downgrading

The database stays at schema v25, so you can go back to v1.21.0 at any time.

### Native backend (preview, not in release builds yet)

- It leaves your account's settings alone. Each connect used to turn off the
  registration lock and make your number findable
  ([#1031](https://github.com/johnsideserf/siggy/pull/1031)).
- Sending no longer interrupts receiving, messages no longer get lost when siggy
  sends and receives at the same moment, and the first message to a chat no longer
  switches its disappearing messages off
  ([#1031](https://github.com/johnsideserf/siggy/pull/1031)).
- A message is kept if siggy closes while its files are still loading, and view-once
  photos are no longer shown or saved
  ([#1030](https://github.com/johnsideserf/siggy/pull/1030)).
- It says when siggy was unlinked on the phone and when a message couldn't be
  decrypted ([#1033](https://github.com/johnsideserf/siggy/pull/1033)).
- A delivered message no longer shows as failed
  ([#1015](https://github.com/johnsideserf/siggy/issues/1015)).

## v1.21.0

Minor release: chats you blocked on your phone show as blocked, switching between
chats with images is faster in Kitty and Ghostty, and a chat keeps its settings
when siggy learns the person's phone number.

### Added

- **Chats blocked on your phone show as blocked in siggy**, with a red `x` in the
  sidebar. Before, they only looked quiet. `/block` and `/unblock` count for all
  your devices, so you can also unblock such a chat here. See
  [Block and unblock](https://siggy.chat/user-guide/features.html#block-and-unblock)
  ([#895](https://github.com/johnsideserf/siggy/issues/895)).

### Changed

- **Images stay in Kitty and Ghostty when you switch chats.** siggy used to send
  every visible image again. Going back to a chat with three photos now sends
  about 21 KB instead of 506 KB, which helps most over SSH. Inside tmux they are
  still sent again, as tmux can drop them
  ([#768](https://github.com/johnsideserf/siggy/issues/768)).
- **`siggy --version` names the engine**, e.g. `siggy 1.21.0 (signal-cli)`. The
  version is still the second word. Check scripts that compare the whole line
  ([#1014](https://github.com/johnsideserf/siggy/pull/1014)).

### Fixed

- **A chat keeps its settings when siggy learns the person's phone number.** The
  chat lost its mute or its block and dropped to the bottom of the list. The unread
  divider was gone, and some older messages couldn't be reached until a restart
  ([#1016](https://github.com/johnsideserf/siggy/pull/1016),
  [#895](https://github.com/johnsideserf/siggy/issues/895)).
- **A delete prompt no longer deletes more than it was opened on.** If siggy learned
  the person's number while a message request or the `/delete` question was open, the
  chat could become part of a longer one with the same person, and confirming deleted
  all of it. The prompt now closes
  ([#1019](https://github.com/johnsideserf/siggy/pull/1019)).
- **Poll votes stay when two chats with one person are merged.** They were gone after
  a restart ([#1019](https://github.com/johnsideserf/siggy/pull/1019)).
- **A call that ends while siggy is closed gets its line.** If you quit while it was
  still ringing, siggy never mentioned it
  ([#994](https://github.com/johnsideserf/siggy/issues/994)).
- **A caption added to a file later no longer counts as an unread message.** Counts
  that were already wrong are right after the update
  ([#993](https://github.com/johnsideserf/siggy/issues/993)).

### Security

- **`zbus` is updated for
  [RUSTSEC-2026-0740](https://rustsec.org/advisories/RUSTSEC-2026-0740).** siggy uses
  it for desktop notifications on Linux. Another program of the same user could have
  crashed siggy or filled its memory. Messages were not at risk
  ([#1011](https://github.com/johnsideserf/siggy/pull/1011)).

### Known issues

- If you unblock a chat on your phone while siggy is open, it stays marked until
  siggy reads the contact list again, at the latest when you restart siggy.
- A call that you answered on your phone while siggy was closed can show as missed, if
  siggy then starts without a connection for more than 90 seconds.

### Upgrading and downgrading

**Check your blocked chats after the update.** siggy now goes by the block list of your
Signal account. Before v1.18.1, a `/block` that failed could still show as blocked in
siggy. Such a chat now shows as not blocked, and the person can see again when you read
or type. Use `/block` to block them.

The database moves to schema v25, which remembers calls that are still ringing.
Going back to v1.20.0 works: it opens the upgraded database with your full history.

### Native backend (preview, not in release builds yet)

- It receives polls, pins, stickers, shared contacts, payments, calls and messages
  deleted by a group admin, and can send pins, votes and polls
  ([#999](https://github.com/johnsideserf/siggy/issues/999)).
- `/verify` shows safety numbers, and `/profile` shows your profile. When a safety
  number changes, the chat says so. Messages to people you had verified are held
  until you confirm
  ([#999](https://github.com/johnsideserf/siggy/issues/999),
  [#1012](https://github.com/johnsideserf/siggy/issues/1012)).
- Messages and chats that you delete for yourself on your phone go here too
  ([#860](https://github.com/johnsideserf/siggy/issues/860)).
- Only members can write to a group
  ([#1002](https://github.com/johnsideserf/siggy/pull/1002)).
- A message that goes out late, or misses somebody in a group, no longer shows as
  failed
  ([#1006](https://github.com/johnsideserf/siggy/issues/1006),
  [#1008](https://github.com/johnsideserf/siggy/issues/1008)).

## v1.20.0

Minor release: mostly fixes. Linking siggy again no longer brings back an old
username, shared contacts and payments show up, timed pins end, and read and
delivery receipts no longer get lost along the way.

**If you link siggy again**, press `y` when it says that there is still data of an
earlier link. See the first item under "Changed".

### Added

- **Shared contacts and payments show in the chat**, as
  `[Contact: name, number, email]` and `[Payment: note]`. Before, siggy showed
  nothing at all for them
  ([#922](https://github.com/johnsideserf/siggy/issues/922)).
- **Timed pins end when their time is up**, both yours and other people's
  ([#932](https://github.com/johnsideserf/siggy/issues/932)).
- **Captions added or removed on a phone show up in siggy**
  ([#880](https://github.com/johnsideserf/siggy/issues/880)).

### Changed

- **siggy always asks before it links on top of old data.** signal-cli keeps its
  data when a device is unlinked. Linking again on top of it could send a username
  you no longer have back to your phone, which then warned that "something went
  wrong with your username". `siggy --setup` already offered to clear that data,
  but Enter kept it, and a normal start didn't ask. Now both ask, and you choose
  with `y` or `n`. Your chats in siggy are kept. If signal-cli can't tell whether
  the link still works, for example offline, siggy shows the reason and doesn't
  offer to clear anything. See
  [Troubleshooting](https://siggy.chat/user-guide/troubleshooting.html#signal-warns-about-your-username-after-linking-again)
  ([#991](https://github.com/johnsideserf/siggy/pull/991),
  [#995](https://github.com/johnsideserf/siggy/pull/995)).
- **`--receive` and `--watch` exit with 1 when signal-cli stops with an error**,
  and print its reason. They used to exit with 0, so check scripts that restart
  them. `--watch` prints a reply once it is sent, and reports one that failed
  ([#930](https://github.com/johnsideserf/siggy/issues/930)).
- **Calls get one line when they end.** "Missed voice call" now only appears if
  nobody took the call. If you answered or declined it on your phone, the line
  says so
  ([#923](https://github.com/johnsideserf/siggy/issues/923)).
- **Groups you leave go to the archive** with their messages, and no longer come
  back after a restart
  ([#924](https://github.com/johnsideserf/siggy/issues/924)).

### Fixed

- **Receipts reach the right message.** Messages stayed on "sent" if they were
  older than the newest 100 of a chat, or if you had sent them from your phone.
  Read receipts are no longer lost while signal-cli is down or starting
  ([#928](https://github.com/johnsideserf/siggy/issues/928),
  [#946](https://github.com/johnsideserf/siggy/issues/946)).
- **`--send` no longer swallows new messages** that arrive while it runs. It also
  takes the ids that `--list` prints for people without a visible number
  ([#930](https://github.com/johnsideserf/siggy/issues/930)).
- **Contacts appear right after linking**, without a restart
  ([#925](https://github.com/johnsideserf/siggy/issues/925)).
- **Unread counts are the same after a restart.** A message with text and files
  counts once
  ([#931](https://github.com/johnsideserf/siggy/issues/931)).
- **Quotes, reactions and stickers show without a restart**: the quote of a reply
  that is only a file, a reaction that arrives before its message, and the first
  sticker of a new pack
  ([#931](https://github.com/johnsideserf/siggy/issues/931)).
- **Your first message in a chat with a disappearing timer disappears here too**
  ([#929](https://github.com/johnsideserf/siggy/issues/929)).
- **Reactions go away with a deleted message** and stay away after a restart
  ([#942](https://github.com/johnsideserf/siggy/issues/942)).
- **A message to someone whose phone number siggy learns meanwhile** no longer
  stays on "sending" or shows as failed
  ([#972](https://github.com/johnsideserf/siggy/issues/972)).
- **A resent disappearing message gets its full time again**
  ([#972](https://github.com/johnsideserf/siggy/issues/972)).
- **Triggers answer a contact whose message arrives before the contact list**
  ([#972](https://github.com/johnsideserf/siggy/issues/972)).
- **Pins, edits and deletes only touch their own author's message.** That now also
  holds for messages from the same millisecond, and for rows from siggy v0.5.0 and
  older, which have no sender id
  ([#872](https://github.com/johnsideserf/siggy/issues/872),
  [#906](https://github.com/johnsideserf/siggy/issues/906)).
- **Smaller things:** a contact's story no longer causes an error, "Loading
  identities…" no longer lingers after the start, voice notes keep a sensible file
  name, and long messages no longer come with an extra text file
  ([#933](https://github.com/johnsideserf/siggy/issues/933)).

### Known issues

- A caption added to a file later can count as an extra unread message after a
  restart. Opening the chat clears it
  ([#993](https://github.com/johnsideserf/siggy/issues/993)).
- A missed call leaves no line if you quit siggy while it is still ringing
  ([#994](https://github.com/johnsideserf/siggy/issues/994)).

### Upgrading and downgrading

The database moves to schema v24, which remembers when a pin ends. Going back to
v1.19.0 works: it opens the upgraded database and shows your full history, but
timed pins stay until someone unpins them.

Messages that were already stuck on "sent" stay that way, and pins from before the
upgrade have no end.

## v1.19.0

Minor release: resend a failed message, write long messages on several lines and
complete emoji shortcodes as you type. siggy now says who a message didn't reach
and why, and works properly with contacts whose phone number you can't see.

**If you use triggers**, check your rules after upgrading: they no longer answer
strangers unless you allow it (see "Changed").

### Added

- **Resend a failed message.** Open the action menu on a message marked `✗` and
  choose Resend, or press `s` there. It goes out as it was, with its styles,
  mentions and file. If the file is no longer where it was, siggy says so and
  sends only the text. See
  [Message action menu](https://siggy.chat/user-guide/features.html#message-action-menu)
  ([#812](https://github.com/johnsideserf/siggy/issues/812)).
- **Long messages wrap in the input.** The input grows with them, up to half the
  chat pane. Before, a long line scrolled sideways, and the cursor could end up
  on the border. See
  [Multi-line input](https://siggy.chat/user-guide/features.html#multi-line-input)
  ([#804](https://github.com/johnsideserf/siggy/issues/804),
  [#810](https://github.com/johnsideserf/siggy/issues/810)).
- **Emoji shortcodes complete as you type.** Type `:` and at least two letters
  anywhere in a message to get suggestions. See
  [Emoji shortcodes](https://siggy.chat/user-guide/features.html#emoji-shortcodes)
  ([#805](https://github.com/johnsideserf/siggy/issues/805)).
- **`/exit` closes siggy**, like `/quit`
  ([#809](https://github.com/johnsideserf/siggy/issues/809)).
- **A warning when signal-cli is outdated.** Versions before 0.14.5 can lose
  messages without an error, because Signal's servers have changed since. siggy
  tells you at startup and in `siggy --check`. See
  [Troubleshooting](https://siggy.chat/user-guide/troubleshooting.html#status-bar-says-signal-cli-is-outdated).

Resend, wrapping, shortcode completion and `/exit` were all suggested and written
by [@diegoQuinas](https://github.com/diegoQuinas). Thank you!

### Changed

- **Triggers no longer answer strangers.** An answer tells a stranger that your
  account is active, so rules now wait until you accept the message request. To
  answer strangers as before, add `strangers = true` to the rule. A rule whose
  `from` or `conversation` is the person's number or id still answers them.
  Rules also skip people you blocked, and messages their sender has already
  deleted. See
  [Message triggers](https://siggy.chat/user-guide/features.html#message-triggers)
  ([#945](https://github.com/johnsideserf/siggy/issues/945)).
- **After scrolling, actions apply to a message on the screen.** After Page Up,
  `Ctrl+U`, `gg` or the mouse wheel, siggy highlights the newest message you can
  see, and reply, react, edit or delete use that one. They used to go to the
  newest message in the chat, even when it was out of view
  ([#949](https://github.com/johnsideserf/siggy/issues/949)).
- **The vote menu opens with your current vote ticked.**
- **`/profile` asks before it drops unsaved changes**, and shows
  `not saved yet` while there are any.

### Fixed

- **siggy says who a message didn't reach, and why.** A group message that missed
  some members looked fully sent, and a failed one only said "send failed". The
  status bar now names the reason, such as a changed safety number, a rate limit
  or no connection
  ([#927](https://github.com/johnsideserf/siggy/issues/927)).
- **A failed edit is undone.** siggy kept showing the new text although nobody
  else had it. The old text now comes back, and what you typed returns to the
  input if that is empty
  ([#856](https://github.com/johnsideserf/siggy/issues/856)).
- **Forwarded messages appear in the chat they went to.** If a forward fails, it
  is marked there and you can resend it
  ([#919](https://github.com/johnsideserf/siggy/issues/919)).
- **Contacts whose phone number you can't see work everywhere.** They were
  missing from group member lists, mentions and `/verify`, quotes of their
  messages were dropped, and read receipts to them failed
  ([#920](https://github.com/johnsideserf/siggy/issues/920)).
- **Read receipts no longer go missing.** In a chat you had already
  read before, new messages often counted as read before you opened it. The
  sender got no receipt, your phone kept showing the chat as unread, and the
  "new messages" line was missing. If you turned receipts off, they stay off.
- **Delivered messages no longer show as failed.** This happened when a send took
  over a minute, for example with a large file, and when you answered someone
  whose clock is ahead of yours
  ([#926](https://github.com/johnsideserf/siggy/issues/926),
  [#948](https://github.com/johnsideserf/siggy/issues/948)).

### Upgrading and downgrading

The database moves to schema v23, which remembers the file of a message that
isn't sent yet. Going back to v1.18.1 works: it opens the upgraded database and
shows your full history. It has no Resend, and it ignores `strangers`, so
triggers answer strangers again.

## v1.18.1

Patch release with security and privacy fixes: we recommend that everyone
upgrades. Poll votes, received polls and messages from your phone no longer get
lost, actions hit the message you picked, and siggy no longer shows a change as
done when it failed.

After upgrading, please do two things:

- **Vote again** in polls where you voted in siggy. Those votes never reached
  anyone.
- **Check your Signal profile** if you ever saved it with `/profile`. That may
  have cleared your last name, about text or emoji.

### Security and privacy

- **Files are read only from real attachments.** siggy now shows and opens only
  files that you received as attachments or sent yourself.
- **Only a poll's author can end it.** siggy used to accept that from other
  people too.
- **A contact named "you" can't be mistaken for you.** They are now shown with
  part of their number or id, as in "You (+1***0123)", and their messages never
  count as yours.
- **One member's message can't change a group's disappearing timer.** siggy now
  takes the timer from the group itself. If yours was wrong, it is corrected
  when siggy starts.
- **Forwards and replies to files no longer contain a path on your computer.**
  Forwarding a received photo or file used to send its path as text, which can
  include your user name. Replies quoted the start of it. siggy now sends the
  file itself, and replies name only the file. siggy doesn't show the messages
  you forwarded, but you can find and delete them on your phone.
- **Desktop notifications on Linux use a patched `zbus`**
  ([RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724)). A
  crafted message on the local message bus could cut siggy off from it.

### Fixed

- **Your poll votes now reach the others.** signal-cli refused every vote cast
  in siggy, but siggy showed it as counted. A vote that can't be sent is now
  undone, and the status bar says why
  ([#912](https://github.com/johnsideserf/siggy/issues/912)).
- **Delete, react and the other actions hit the message you picked.** If a
  message arrived while the delete box, the reaction picker or the action menu
  was open, siggy could act on the wrong message. The delete box now also shows
  which message it is about. If that message is gone when you confirm, siggy
  does nothing and says so
  ([#944](https://github.com/johnsideserf/siggy/issues/944)).
- **Received polls appear in the chat.** Polls from other people, and polls you
  create on your phone, were never shown. They now arrive like any other
  message, with unread badge and notification. See
  [Polls](https://siggy.chat/user-guide/features.html#polls)
  ([#910](https://github.com/johnsideserf/siggy/issues/910)).
- **Messages you send from your phone no longer go missing.** This affected
  chats with contacts whose phone number you can't see. Edits and deletes made
  on the phone were lost too, and reactions and timer changes were filed under
  your own chat
  ([#913](https://github.com/johnsideserf/siggy/issues/913)).
- **Reading a group on your phone marks the right chat as read.** If you also
  had a direct chat with the sender, siggy marked that one as read and left the
  group unread ([#914](https://github.com/johnsideserf/siggy/issues/914)).
- **`/profile` changes only what you edit.** It opened with empty fields and
  sent them all, which cleared every field you didn't retype. It now shows your
  current profile and sends only your changes. To clear a field, press `x`. See
  [Profile editor](https://siggy.chat/user-guide/features.html#profile-editor)
  ([#917](https://github.com/johnsideserf/siggy/issues/917)).
- **A failed "delete for everyone" keeps your copy.** siggy deleted the message
  here before Signal had confirmed it, so after a failure everyone had it except
  you. Timer changes, group renames and leaving a group now wait for the
  confirmation too. Reactions, pins, blocks and ended polls still show at once,
  but are undone if they fail
  ([#916](https://github.com/johnsideserf/siggy/issues/916)).
- **Second and later edits are applied.** After a first edit, siggy ignored
  edits that referred to it, so you could be left with an outdated text.
  Deletes, reactions, receipts and replies that referred to an edit had the same
  problem. An older edit that arrives late no longer replaces a newer one
  ([#915](https://github.com/johnsideserf/siggy/issues/915)).
- **Messages removed by a group admin disappear.** siggy kept showing them.
  Thanks to [@ysfce](https://github.com/ysfce) for the fix
  ([#921](https://github.com/johnsideserf/siggy/issues/921),
  [#950](https://github.com/johnsideserf/siggy/pull/950)).
- **siggy says so when signal-cli can't stay up.** It restarted signal-cli about
  once a second and still showed "connected". It now shows the reason, waits
  longer after each attempt, and then keeps trying every minute. Starting siggy
  offline no longer opens the linking screen; siggy connects once the network
  is back. Messages you type meanwhile are marked as failed, not left
  as "sending". See
  [Troubleshooting](https://siggy.chat/user-guide/troubleshooting.html#status-bar-says-reconnecting-or-signal-cli-stopped)
  ([#918](https://github.com/johnsideserf/siggy/issues/918)).

### Changed

- **Edit and "delete for everyone" are refused while a message is still being
  sent.** Other people's apps couldn't have matched them to the message. If you
  were editing, your text stays in the input
  ([#915](https://github.com/johnsideserf/siggy/issues/915),
  [#916](https://github.com/johnsideserf/siggy/issues/916)).
- **`--receive`, `--watch` and triggers include polls**, with the text
  `📊 <question>`
  ([#910](https://github.com/johnsideserf/siggy/issues/910)).
- **Forwarding a file needs the file.** If it is no longer on your computer, or
  if you sent it from siggy before the last restart, siggy says so and sends
  nothing. See
  [Forward messages](https://siggy.chat/user-guide/features.html#forward-messages).
- **Images received before you changed `download_dir` show only their names**
  after a restart. The files stay where they are.
- **File links in plain text are no longer clickable.** Web links and
  attachments still are.
- **A changed group timer shows as "Group updated"**, without the new time. The
  chat's title shows the timer.

### Upgrading and downgrading

The database moves to schema v22, which stores the time of each edit.

The upgrade can't bring back what earlier versions lost:

- Messages sent from your phone and polls that siggy missed stay missing here.
  Your phone still has them.
- Reactions and timers filed under your own chat stay there. If your own chat
  got a timer that way, turn it off with `/disappearing off`.
- Edits that siggy ignored stay ignored. A message edited before the upgrade can
  also miss later edits, if they refer to one of those earlier edits.

Going back to v1.18.0 works: it opens the upgraded database without a warning
and shows your full history, with the latest text of edited messages. The
problems above come back with it, including those under "Security and privacy".
Two effects remain when you return to v1.18.1:

- What v1.18.0 missed stays missing, and edits that refer to an edit made while
  you were on v1.18.0 may not apply.
- If you voted in a poll with v1.18.0, other people's apps may ignore your next
  votes in that poll.

### Native backend (preview, not in release builds yet)

- **What the engine can't send is no longer shown as done.** The change is
  undone and the status bar says why
  ([#916](https://github.com/johnsideserf/siggy/issues/916)). `/profile` says
  that it can't read or change your profile yet
  ([#917](https://github.com/johnsideserf/siggy/issues/917)).

## v1.18.0

Minor release: a security update to the bundled SQLite, stricter message
requests, poll votes credited to the right person, edits that keep their
styles, mentions and attachments, and replies, reactions, pins and votes that
always go to the message's real author. The native backend preview also makes
a lot of progress.

### Security

- **Bundled SQLite updated to 3.54.1** (rusqlite 0.41), for
  RUSTSEC-2026-0459 (CVE-2026-119375). Older SQLite could return
  uninitialised memory when it opened a database together with a crafted
  `-wal` file. The risk was low: siggy only opens its own database, and
  anyone who can write files there already has your account. The update also
  fixes a SQLite 3.51.1 deadlock when two connections to one file close at
  the same time. Release builds never hit it, because they keep only one
  connection open; the native backend preview could freeze at shutdown
  ([#776](https://github.com/johnsideserf/siggy/issues/776),
  [#791](https://github.com/johnsideserf/siggy/issues/791)).

### Changed

- **Message requests follow your contact list.** A new 1:1 chat is now a
  message request unless the person is in your Signal contact list or you
  accepted a chat with them on another device. Before, any sender whose name
  signal-cli knew skipped the request, which could include a stranger's own
  profile name. Strangers' names are still shown. If you add someone on your
  phone while siggy runs and they message you, siggy reads your contact list
  again (at most once a minute) and moves the chat out of requests, with one
  notification for what arrived meanwhile. The contact pickers (`/contacts`,
  adding a group member, `/join`) now list only contacts. Conversations you
  already have keep their state. See
  [Message requests](https://siggy.chat/user-guide/features.html#message-requests)
  ([#887](https://github.com/johnsideserf/siggy/issues/887)).
- **A stranger's timer change, missed call or safety-number change opens a
  request.** Before, these created an accepted chat that skipped the request
  ([#892](https://github.com/johnsideserf/siggy/issues/892)).
- **Mentions and style markers are read the same way on screen and on the
  wire.** A mention inside monospace (`` `@Bob` ``) is now sent as plain
  monospace text, with no mention and no notification for Bob; put `@Bob`
  outside the backticks to mention him. `@*Bob*` (a marker inside the name)
  stays text too. Before, both were highlighted as mentions on your screen,
  but only `` `@Bob` `` was actually sent as one. See
  [@mentions](https://siggy.chat/user-guide/features.html#mentions)
  ([#882](https://github.com/johnsideserf/siggy/issues/882)).

### Fixed

- **Votes on your polls go to the right person.** With signal-cli 0.14.x,
  every vote was counted as the poll author's, so polls you created in
  siggy showed other people's votes as yours. A vote cast before v1.18.0
  can stay as one stale vote under you. Received polls are now read with
  their options too, but they still don't appear in the chat on signal-cli
  0.14.x: that's a known issue, fixed in a later release. See
  [Polls](https://siggy.chat/user-guide/features.html#polls)
  ([#902](https://github.com/johnsideserf/siggy/issues/902),
  [#903](https://github.com/johnsideserf/siggy/issues/903),
  [#910](https://github.com/johnsideserf/siggy/issues/910)).
- **Edits keep styles, mentions and attachments.** Starting an edit now
  loads the text with its style markers and mentions. For a message with an
  attachment, only the caption is loaded and the `[image: …]` part is kept.
  If the styles can't be written as markers, the text loads plain and the
  status bar warns you. An empty edit is cancelled. Incoming edits keep their
  styles and mentions instead of showing a raw placeholder character
  ([#868](https://github.com/johnsideserf/siggy/issues/868),
  [#875](https://github.com/johnsideserf/siggy/issues/875),
  [#880](https://github.com/johnsideserf/siggy/issues/880)).
- **An edit is never run as a command.** Editing a message that starts with
  `/` or is `:q` sends it as the new text, and command completion stays
  closed while you edit. Shortcodes already in the message, such as a literal
  `:heart:`, stay as written; only the ones you type convert to emoji. See
  [Reply, edit, and delete](https://siggy.chat/user-guide/features.html#reply-edit-and-delete)
  ([#881](https://github.com/johnsideserf/siggy/issues/881),
  [#883](https://github.com/johnsideserf/siggy/issues/883)).
- **Text styles and mention highlights survive a restart.** Bold, italic,
  strikethrough, monospace and spoilers used to vanish after a restart. They
  are now saved with each message from v1.18.0 on. Mentions that resolve to a
  name later no longer move styles onto the wrong text, mark the message as
  edited, undo an edit, or drop an attachment's `[image: …]` prefix
  ([#852](https://github.com/johnsideserf/siggy/issues/852),
  [#867](https://github.com/johnsideserf/siggy/issues/867)).
- **Mentions in the composer bind correctly.** `_@Bob_` is sent as an italic
  mention instead of plain text, and a picked `@Al` no longer binds inside
  `@Alice` ([#876](https://github.com/johnsideserf/siggy/issues/876),
  [#882](https://github.com/johnsideserf/siggy/issues/882)). A mention id
  with non-ASCII characters can no longer crash siggy
  ([#877](https://github.com/johnsideserf/siggy/issues/877)).
- **Replies, reactions, pins and votes go to the real author.** siggy now
  uses the author's Signal id, not their display name. Before, if two
  contacts shared a name, a reaction could go to the wrong one, and a
  reaction to a group member who isn't a contact failed to send. A reply,
  pin or vote on a very old message (stored by v0.5.0 or earlier) named you
  as its author. When siggy can't tell who wrote a message, it now refuses
  the action instead of guessing. Your own reaction, made on your phone and
  again in siggy, now counts once
  ([#854](https://github.com/johnsideserf/siggy/issues/854),
  [#907](https://github.com/johnsideserf/siggy/pull/907)).
- **Only the author can edit or delete a message.** A group member with the
  same display name as the author could rewrite or delete that author's
  message in siggy. An edit or delete could also hit the wrong message when
  two people sent in the same millisecond, or change an attachment row
  instead of the text
  ([#862](https://github.com/johnsideserf/siggy/issues/862),
  [#866](https://github.com/johnsideserf/siggy/issues/866)).
- **No more chats named "unknown".** An event with no sender, such as a
  safety-number change or a missed call, created a chat called "unknown".
  These events are now dropped. A group message with no sender is kept and
  shown as "Unknown sender", and replying, reacting, pinning or voting on it
  is refused. Existing "unknown" chats are left alone; remove them with
  `/delete`
  ([#896](https://github.com/johnsideserf/siggy/issues/896),
  [#904](https://github.com/johnsideserf/siggy/pull/904)).
- **A group saved as a 1:1 chat is corrected** when the group list arrives,
  so messages to it go to the group again
  ([#897](https://github.com/johnsideserf/siggy/issues/897)).
- **Request chats keep their name after a restart.** A chat that held only a
  missed call or a timer change lost its name on restart and showed as a
  bare `?` in the sidebar. Names already lost this way are restored
  ([#911](https://github.com/johnsideserf/siggy/pull/911)).

### Upgrading and downgrading

The database moves to schema v21: v20 stores text styles, and v21 marks
attachment rows so edits and mention updates reach only the text row.

Going back to v1.17.x works: it opens the upgraded database without a
warning and shows your full history. Messages it stores in the meantime
are saved without text styles and without the attachment marker, so after
you return to v1.18.0, an edit to one of them (or a mention in it being
re-resolved) can replace its image or file entry with the text. Messages
from before the downgrade aren't affected. If you might go back, copy
`siggy.db` first and restore that copy instead.

### Native backend (preview, not in release builds yet)

- **Sending is close to complete:** mentions, text styles, quotes, link
  previews, reactions, edits and remote delete (1:1 and group); typing
  indicators, read and delivery receipts; 1:1 disappearing timers; accepting
  or deleting message requests; and read syncs to your phone
  ([#853](https://github.com/johnsideserf/siggy/pull/853),
  [#855](https://github.com/johnsideserf/siggy/pull/855),
  [#857](https://github.com/johnsideserf/siggy/pull/857),
  [#864](https://github.com/johnsideserf/siggy/pull/864),
  [#870](https://github.com/johnsideserf/siggy/pull/870),
  [#873](https://github.com/johnsideserf/siggy/pull/873),
  [#861](https://github.com/johnsideserf/siggy/issues/861), part of
  [#643](https://github.com/johnsideserf/siggy/issues/643)).
- **Receiving:** messages you send from your phone (including Note to Self)
  no longer go missing, non-contacts show their profile names, a message
  deleted "for me" on the phone is deleted in siggy too, and `/block` drops
  blocked traffic (this device only for now)
  ([#858](https://github.com/johnsideserf/siggy/issues/858),
  [#878](https://github.com/johnsideserf/siggy/issues/878),
  [#860](https://github.com/johnsideserf/siggy/issues/860),
  [#873](https://github.com/johnsideserf/siggy/pull/873)).
- **Hardening:** sync messages are accepted only from your own account, a
  phone-side unblock is picked up at every session start, and presage moves
  to upstream main, which clears the libcrux advisories, so `cargo audit`
  passes with no ignored advisories. Building it needs Rust 1.94 and
  `protoc`
  ([#891](https://github.com/johnsideserf/siggy/pull/891),
  [#895](https://github.com/johnsideserf/siggy/issues/895),
  [#777](https://github.com/johnsideserf/siggy/issues/777),
  [#900](https://github.com/johnsideserf/siggy/pull/900)).

## v1.17.1

Patch release: jumping to a quoted message works for older messages, a send
that fails very quickly no longer gets stuck as "sending", the help and
keybindings screens show every key correctly, and the docsite gets a new look.

### Fixed

- **Jumping to a quote reaches older messages.** Pressing `Q` on a reply
  whose quoted message is older than the loaded history now loads older
  messages until it finds it, instead of saying "Quoted message not in loaded
  history". `Ctrl+O` jumps back to the right place afterwards. If the quoted
  message isn't stored at all, the status bar says so and nothing moves
  ([#829](https://github.com/johnsideserf/siggy/pull/829)).
- **A send that fails right away is marked as failed.** If signal-cli
  rejected a message within moments, siggy could miss the error and show the
  message as sending (◌) forever. It now always turns into a failed send (✗)
  ([#844](https://github.com/johnsideserf/siggy/issues/844)).
- **The help and keybindings screens show every key.** Help showed `?` for
  the default `gg` (top of messages) and `dd` (delete message) keys, and the
  keybindings screen showed `?` for actions with no key bound. They now show
  `gg` / `dd`, and a dimmed `unbound`. The help screen also no longer cuts off
  long descriptions. With the Emacs profile, the keybindings screen showed
  `dd` instead of the real `Alt+d` for deleting a message
  ([#848](https://github.com/johnsideserf/siggy/issues/848)).
- **Demo mode shows group names with a single `#`.** `siggy --demo` showed
  `##Rust Devs`, and some of its sample formatting started or stopped
  mid-word ([#838](https://github.com/johnsideserf/siggy/pull/838)).

### Changed

- **New docsite theme.** [siggy.chat](https://siggy.chat) has a redesigned
  look with self-hosted fonts (no Google Fonts requests), a softer light
  mode, collapsible feature, changelog and roadmap sections, and WCAG 2.2 AA
  accessibility fixes
  ([#826](https://github.com/johnsideserf/siggy/pull/826),
  [#833](https://github.com/johnsideserf/siggy/pull/833),
  [#835](https://github.com/johnsideserf/siggy/pull/835),
  [#836](https://github.com/johnsideserf/siggy/pull/836),
  [#837](https://github.com/johnsideserf/siggy/pull/837)).
- **Docs: copying text with mouse support on.** The user guide and FAQ now
  explain how to copy text while siggy captures the mouse: `y` / `Y` on a
  message, or holding `Shift` (`Option` in iTerm2) while dragging. See
  [Mouse support](https://siggy.chat/user-guide/features.html#mouse-support).
  Reported by [@diegoQuinas](https://github.com/diegoQuinas)
  ([#839](https://github.com/johnsideserf/siggy/issues/839)).
- **More docs fixes.** The real minimum Rust version (1.90) is stated
  everywhere ([#827](https://github.com/johnsideserf/siggy/pull/827)), the
  `--receive` scripting example works for direct messages
  ([#828](https://github.com/johnsideserf/siggy/pull/828)), 11 more README
  translations ([#834](https://github.com/johnsideserf/siggy/pull/834)), and
  refreshed screenshots
  ([#847](https://github.com/johnsideserf/siggy/pull/847)).
- **Dependency updates:** ureq 3.6, tokio, chrono, serde and notify-rust.
  ureq is only used for the update check and link previews (never for Signal
  traffic); its TLS now uses aws-lc-rs with post-quantum hybrid key exchange.
  The x86_64 Linux binary still runs on older CPUs such as Ivy Bridge.

### Native backend (preview, not in release builds yet)

- **Attachments send and receive natively,** saved to `download_dir` the
  same way as with signal-cli
  ([#690](https://github.com/johnsideserf/siggy/pull/690), part of
  [#643](https://github.com/johnsideserf/siggy/issues/643)).

## v1.17.0

Minor release: a display privacy mode, an on-disk thumbnail cache, attachments
removed with their disappearing or deleted messages, per-config keybindings,
faster image loading, and a batch of fixes from new contributors, including
search results that now jump to older messages and a clear error when siggy
is already running.

### Added

- **Display privacy mode.** Press `F12` (new default binding) to scramble the
  screen at once, or set `privacy_timeout_seconds` to scramble it after a
  period without a keypress. The first keypress only reveals the screen.
  While scrambled, siggy hides links, images and the unread count in the
  window title, and holds back notifications and bells. Message text is
  untouched in memory and the database. Off by default; see
  [Display privacy mode](https://siggy.chat/user-guide/security.html#display-privacy-mode).
  Thanks [@Blotr](https://github.com/Blotr)
  ([#709](https://github.com/johnsideserf/siggy/pull/709)).
- **Image thumbnails are cached on disk.** After a restart, photos load from a
  small downscaled copy instead of being decoded again from the full-size
  file. On by default, capped at 200 MB (`image_cache`,
  `image_cache_max_mb`, a toggle in `/settings`), and `/clearcache` empties
  it. The cache lives in your user cache directory, per account, and never
  includes your phone number in its path. See
  [Image thumbnail cache](https://siggy.chat/user-guide/features.html#image-thumbnail-cache)
  ([#788](https://github.com/johnsideserf/siggy/issues/788)).
- **Ctrl+C clears a draft before it quits.** With text in the composer,
  Ctrl+C now warns first, the second press clears the draft, and the third
  quits. An empty composer still quits on the first press, and any other key
  cancels the warning. Reported and contributed by
  [@diegoQuinas](https://github.com/diegoQuinas)
  ([#808](https://github.com/johnsideserf/siggy/issues/808)).

### Changed

- **Downloaded attachments are deleted with their message.** When a
  disappearing message expires, or its sender deletes it for everyone, siggy
  now also deletes the files it saved for that message in `download_dir`,
  including messages that expired while siggy was closed. siggy only deletes
  files it recorded saving itself, never a file of yours that happens to share
  a name. "Delete for me" and deleting a conversation leave files alone, as
  before, and attachments downloaded by older versions are never deleted. See
  [Disappearing and deleted messages](https://siggy.chat/user-guide/security.html#disappearing-and-deleted-messages)
  ([#787](https://github.com/johnsideserf/siggy/issues/787)).
- **Keybinding changes are saved per config file.** With `-c work.toml`,
  rebinds now go to `work.keybindings.toml` next to it, instead of one shared
  `keybindings.toml` that every config read and could delete. The default
  `config.toml` keeps using `keybindings.toml`. If you use `-c` and had
  rebinds, copy them over once; see
  [Multiple accounts](https://siggy.chat/user-guide/configuration.html#multiple-accounts)
  ([#758](https://github.com/johnsideserf/siggy/issues/758)).
- **siggy refuses to start twice on the same account.** A second siggy (TUI,
  `--send`, `--receive` or `--watch`) now exits straight away with "another
  siggy instance (pid N) is using this account - close it and try again".
  Before, it started normally and then every send failed, because signal-cli
  allows only one process per account. `--check` and `--list` still work
  while siggy is open. Reported by
  [@diegoQuinas](https://github.com/diegoQuinas)
  ([#814](https://github.com/johnsideserf/siggy/issues/814)).
- **Images load faster and no longer push the chat around.** Each photo is
  decoded once, the ones on screen render first, and the space a photo needs
  is reserved before it renders, so messages below it stay put
  ([#767](https://github.com/johnsideserf/siggy/issues/767)).
- **Typing stays responsive while a backlog syncs.** siggy handles incoming
  events in short slices between keypresses instead of all at once
  ([#769](https://github.com/johnsideserf/siggy/issues/769)).

### Fixed

- **Search jumps to older messages.** Pressing Enter on a search result older
  than the most recent 100 messages of a chat just closed the search. siggy
  now loads the older history and jumps to the message. Reported by
  [@Stez827](https://github.com/Stez827)
  ([#821](https://github.com/johnsideserf/siggy/issues/821)).
- **Two attachments with the same filename no longer share one file.** A
  second, different photo called `image.jpg` showed and opened the first
  one's content, or a file of yours with that name. It is now saved under a
  new name, and identical files are still reused
  ([#793](https://github.com/johnsideserf/siggy/issues/793)).
- **Photos are shown the right way up.** siggy now follows the camera's
  rotation flag (EXIF orientation), so portrait photos no longer appear
  sideways ([#792](https://github.com/johnsideserf/siggy/issues/792)).
- **The help screen scrolls.** On normal-size terminals the bottom of the
  help was cut off. It now scrolls with `j`/`k`, the arrow keys, PgUp/PgDn and
  the mouse wheel, and any other key still closes it
  ([#798](https://github.com/johnsideserf/siggy/issues/798)).
- **Ctrl+Backspace deletes the previous word** instead of typing an `h`.
  Reported and contributed by [@diegoQuinas](https://github.com/diegoQuinas)
  ([#816](https://github.com/johnsideserf/siggy/issues/816)).
- **The delete-message prompt shows in full.** "(n)o" was cut off. Reported
  and contributed by [@diegoQuinas](https://github.com/diegoQuinas)
  ([#819](https://github.com/johnsideserf/siggy/issues/819)).

### Security

- **serde_json updated** for RUSTSEC-2026-0649, RUSTSEC-2026-0650 and
  RUSTSEC-2026-0659. siggy parses signal-cli's JSON output with it
  ([#822](https://github.com/johnsideserf/siggy/pull/822)).
- `cargo audit` now runs in CI on every dependency change and weekly
  ([#778](https://github.com/johnsideserf/siggy/issues/778)).

### Upgrading and downgrading

The database moves to schema v19 (new tables for attachment files and the
thumbnail cache). v1.16.1 still opens a v19 database and ignores the new
tables, so you can go back. Attachments received while running an older
version are not tracked, so they are not deleted when their message expires.

<!-- no-credit: vodkachoda already credited in v1.16.1, where the #783 fix shipped -->

## v1.16.1

Patch release: the prebuilt x86_64 Linux binary runs on older CPUs again
([#783](https://github.com/johnsideserf/siggy/issues/783)), plus a
dependency refresh that clears 13 security advisories
([#775](https://github.com/johnsideserf/siggy/issues/775)).

### Fixed

- **The x86_64 Linux release binary starts on pre-Haswell CPUs again.**
  The v1.15.1 and v1.16.0 binaries crashed at launch with "illegal
  instruction" (SIGILL) on CPUs without BMI1, such as Ivy Bridge. GitHub's
  build machines moved to Ubuntu 26.04, whose C compiler targets newer CPUs
  by default, and that leaked into the bundled SQLite. Release builds now
  pin the plain x86-64 baseline, and the release fails if the binary
  contains the offending instructions. macOS, Windows, crates.io and
  self-built binaries were not affected. Reported by
  [@vodkachoda](https://github.com/vodkachoda)
  ([#783](https://github.com/johnsideserf/siggy/issues/783)).

### Security

- **13 RustSec advisories cleared by a lockfile refresh.** Only one of them
  reached the release binary: `ctutils` (RUSTSEC-2026-0385, a comparison
  that wasn't constant-time). The rest were in build-time tools, the
  native backend preview (not in release builds) or crates siggy doesn't
  build (`quick-xml`, `url`, `crossbeam-epoch`, `quinn-proto`,
  `quinn-udp`). No `Cargo.toml` changes
  ([#775](https://github.com/johnsideserf/siggy/issues/775)).

## v1.16.0

Minor release: the account moves out of `config.toml` into its own
`secrets.toml` ([#719](https://github.com/johnsideserf/siggy/issues/719)),
plus a manual "Check for updates" action
([#753](https://github.com/johnsideserf/siggy/issues/753)) and fixes for
the emoji picker, `--config` saves and UI freezes while syncing photos.

### Added

- **Your phone number now lives in `secrets.toml`, not `config.toml`.**
  `config.toml` can go into a public dotfiles repo: the account moves to a
  separate `secrets.toml` (owner-only, `0600` on Unix), paths under your
  home directory are written as `~/...`, and the default download directory
  is no longer written out, so your system username stays out too. Existing
  configs keep working, and the account moves over the next time siggy
  saves settings. A config with another name gets its own file
  (`work.toml` → `work.secrets.toml`), and `-a` / `SIGGY_ACCOUNT` are never
  written to disk. After the move, v1.15.1 and older open the setup wizard;
  see [Configuration](https://siggy.chat/user-guide/configuration.html#account-and-secretstoml)
  for how to go back. Reported by
  [@aleabodo](https://github.com/aleabodo)
  ([#719](https://github.com/johnsideserf/siggy/issues/719)).
- **Check for updates, only when you ask.** Press `u` in the About overlay
  or run `/update` to see whether a newer release is out, with the upgrade
  command for how you installed siggy. It sends a single request to
  GitHub's releases API and nothing else, and never runs on its own. Distro
  packagers can hide it with `update_check = false`
  ([#753](https://github.com/johnsideserf/siggy/issues/753)).

### Fixed

- **The emoji picker closes on Esc and Tab cycles its categories.** Esc and
  picking an emoji left the picker on screen, and Tab switched
  conversations behind it. Reported by [@iabraham](https://github.com/iabraham)
  ([#733](https://github.com/johnsideserf/siggy/issues/733)).
- **Settings save to the file you started with.** With `-c work.toml`,
  settings changes went to the default `config.toml` instead, which broke
  the multiple-accounts setup
  ([#754](https://github.com/johnsideserf/siggy/issues/754)).
- **No more freezes while syncing a backlog with photos.** Received and
  sent images were decoded on the UI thread, about 95 ms per photo, so a
  sync after time away could lock up keys for seconds. They now render in
  the background, only once they're on screen
  ([#762](https://github.com/johnsideserf/siggy/issues/762)).
- **siggy no longer leaves an empty `siggy-paste-*` folder in your temp
  directory on every run.** It's created on the first pasted image and
  removed on exit ([#750](https://github.com/johnsideserf/siggy/issues/750)).
- **Sending in `--demo` no longer shows a "FOREIGN KEY constraint failed"
  error** ([#748](https://github.com/johnsideserf/siggy/issues/748)).

### Changed

- `cargo test` no longer leaves about 530 temp folders behind, and CI now
  fails if a test run leaves anything in a fresh temp dir. Thanks
  [@MikeFTV](https://github.com/MikeFTV)
  ([#761](https://github.com/johnsideserf/siggy/issues/761),
  [#765](https://github.com/johnsideserf/siggy/pull/765)).
- Releases now fail CI unless the changelog entry and contributor credits
  are complete.

### Native backend (preview, not in release builds yet)

- Native store tests no longer touch the real data directory
  ([#759](https://github.com/johnsideserf/siggy/issues/759)).

## v1.15.1

Patch release for a false "signal-cli looks outdated" hint
([#732](https://github.com/johnsideserf/siggy/issues/732)), plus a
composer fix for tiny terminals and dependency updates.

### Fixed

- **No more "update signal-cli" hint on an up-to-date signal-cli.** siggy
  sent typing indicators with a JSON-RPC method name signal-cli doesn't
  have (`sendTypingIndicator` instead of `sendTyping`), so every typing
  burst failed with "Method not implemented" and siggy wrongly blamed an
  outdated signal-cli. Typing indicators now actually reach your contacts,
  and a new test checks every RPC method siggy sends against signal-cli's
  command list. Reported by [@Stez69](https://github.com/Stez69) and
  [@neuthral](https://github.com/neuthral).
- **The composer no longer underflows on terminals two rows tall or
  smaller** (including the 0x0 size a pty opened without a window size
  reports), which could panic and leave the terminal in the alternate
  screen ([#699](https://github.com/johnsideserf/siggy/issues/699)).

### Changed

- `argon2` updated to 0.6. Session-lock passphrases set with earlier
  versions keep working; a regression test pins this.
- Routine dependency updates (`emojis`, `tokio`, `uuid`, `ureq`, `toml`,
  `arboard`, `icy_sixel` and others).

### Native backend (preview, not in release builds yet)

- The native store now has a single-instance lock, so two siggy processes
  can no longer fight over one account
  ([#685](https://github.com/johnsideserf/siggy/issues/685)).
- `--send`, `--receive` and `--watch` use the native engine in native
  builds instead of shelling out to signal-cli
  ([#686](https://github.com/johnsideserf/siggy/issues/686)).

## v1.15.0

Minor release adding Omarchy desktop theme integration
([#697](https://github.com/johnsideserf/siggy/issues/697)).

### Added

- **siggy follows the Omarchy desktop theme by default.** On
  [Omarchy](https://omarchy.org), a fresh install opens already wearing
  the active desktop theme, and `omarchy theme set` retints a running
  siggy without a restart - within about 10 seconds via a filesystem
  check, or instantly if you install the optional one-line
  `theme-set.d` hook. Pick any other theme from `/theme` to pin it
  instead. siggy never writes into `~/.config/omarchy/`; it only reads.

  The palette is derived from Omarchy's own `colors.toml`, reproducing
  the resolution cascade of `omarchy-theme-color` (short-name aliases,
  legacy `colorN` fallbacks, derived shades, and the light/dark mode
  precedence chain), so sparse and third-party themes resolve exactly as
  Omarchy resolves them. Status-bar and selected-message colours are
  chosen by WCAG contrast ratio, and every one of Omarchy's stock themes
  is verified to clear WCAG AA. Theme authors can override siggy's
  derived colours by shipping a `siggy.toml` beside their `colors.toml`.

  Nothing changes on non-Omarchy systems, and any existing config with an
  explicit `theme` key keeps the theme it names.

## v1.14.3

Patch release for the emoji picker swallowing motion characters
([#691](https://github.com/johnsideserf/siggy/issues/691)).

### Fixed

- **Motion characters (`h`/`j`/`k`/`l`) now work in the emoji search
  filter.** The picker matched them as grid navigation before the
  type-to-filter fallthrough, so emoji names containing them ("joy",
  "shark", "heart") were untypeable - typing "shark" filtered on "sar".
  Grid navigation is arrows-only now (Tab/Shift-Tab still cycle
  categories); every printable character goes to the filter. Reported by
  [@juhamust](https://github.com/juhamust).

## v1.14.2

Patch release for `cargo install siggy` failing on Rust toolchains older
than 1.95 ([#668](https://github.com/johnsideserf/siggy/issues/668)).

### Fixed

- **`cargo install siggy` no longer requires a bleeding-edge Rust
  toolchain.** v1.14.1 depended on rusqlite 0.40, whose libsqlite3-sys
  0.38.1 build script uses the `cfg_select!` macro stabilized only in
  Rust 1.95 (April 2026), failing on older toolchains with an opaque
  `E0658` error. siggy now builds against rusqlite 0.38 / libsqlite3-sys
  0.36, and declares an explicit `rust-version = "1.90"` (verified in CI)
  so a too-old toolchain gets a clear, actionable error from cargo
  instead.

## v1.14.1

Patch release for the broken proxy config
([#656](https://github.com/johnsideserf/siggy/issues/656)).

### Fixed

- **Removed the `proxy` config field; siggy now refuses to start while it
  is set.** The field was passed to signal-cli as `--proxy`, a flag that
  does not exist in any signal-cli version, so it never worked: with a
  proxy configured the message process died at startup (no messages,
  spurious relink prompts), while linking and `--check` probes connected
  to Signal directly, unproxied. signal-cli has no proxy support of any
  kind, so the field is gone; if you had it set, siggy exits with an
  explanation and pointers to OS-level alternatives (JVM proxy properties
  via `JAVA_TOOL_OPTIONS`, proxychains). If you relied on this setting
  for privacy, be aware your traffic was never proxied. Reported by
  [@biennvops](https://github.com/biennvops).

## v1.14.0

The foundation release for the native backend epic
([#637](https://github.com/johnsideserf/siggy/issues/637)): an internal
backend-boundary refactor with no intended user-facing changes beyond the
items below. This release soaks before any native engine code merges, so
anything odd is worth [reporting](https://github.com/johnsideserf/siggy/issues).

### Changed

- **License: GPL-3.0 to AGPL-3.0-only.** The planned native Signal engine
  builds on presage and Signal's libsignal (both AGPL), and the relicense
  lands ahead of that code. AGPL keeps every GPL obligation and adds the
  network-source clause.
- **`siggy --check` now actually checks.** It previously reported ready
  without verifying registration; it now probes the account's link state,
  prints the backend engine and a `link:` line, and exits nonzero with a
  pointer to `siggy --setup` when the account is not linked.
- **Replay protection.** Incoming messages are deduplicated at the
  database level (new `entry_seq` schema column and unique index), so
  replayed envelopes after a reconnect can no longer duplicate messages,
  inflate unread counts, unarchive conversations, or re-fire
  notifications and message triggers.

### Internal

- The messaging engine now lives behind a `Backend` trait in
  `src/backend/` (signal-cli adapter, demo adapter, test mock), selected
  at compile time by mutually exclusive Cargo features
  (`signal-cli-backend`, the default, and the not-yet-implemented
  `native-backend`).
- Send correlation, link state, connection events, and sync completion
  are backend-neutral vocabulary types; linking, startup registration
  checks, and reconnect supervision route through the boundary.
- 30 characterization tests lock the signal-cli backend's observable
  behavior as the refactor's regression gate.
- Schema migration to v16 (entry_seq backfill + dedup index), verified
  against a real database copy before shipping.
- +89 tests since v1.13.0 (1,146 total).

---

## v1.13.0

The automation and identity release: scriptable message triggers with a
headless watch mode, and Signal username (@handle) support.

### New features

- **Message triggers** -- declarative rules in `triggers.toml` (next to
  `config.toml`) fire on incoming messages: auto-`reply` with a canned
  text, or `run` an external command that receives the message as JSON on
  stdin. Matching is dependency-free (case-insensitive `substring`,
  `exact`, or `prefix`), rules can be scoped by sender and conversation,
  and `/triggers` reloads the file live. Safety rails: `run` commands are
  argv arrays spawned without a shell and require a top-level
  `allow_run = true` opt-in, message content only ever reaches the child
  as JSON (injection-proof), history replayed during initial sync never
  fires, your own messages never fire, and a per-rule per-conversation
  rate limit (default 30s) guards against auto-responder loops
  (closes #615).
- **Headless watch mode** -- `siggy --watch` runs the same trigger rules
  as a standalone bot with no TUI, logging one line per firing. Note
  signal-cli allows one process per account, so `--watch` and the TUI are
  mutually exclusive.
- **Signal usernames** -- @handle contacts are now first-class: username-
  only contacts (no shared phone number) appear in the contacts overlay as
  `@handle` instead of being dropped, `/join @name.123` resolves unknown
  handles through the server, the chat header shows `Name (@handle)`
  behind a new **Show usernames** setting, and `siggy --send @name.123`
  works from the CLI (closes #612).

### Internal

- New `trigger` module (engine, TOML rules, evaluation rails) shared by
  the TUI and `--watch` hosts.
- `Contact.number` is now optional; conversations for username-only
  contacts key by ACI uuid, consistent with the existing envelope
  fallback.
- +37 tests since v1.12.0 (1,057 total).

---

## v1.12.0

The power-user release: a fuzzy command palette, sender-generated link
previews, voice playback progress, inline stickers, and the long-awaited
Sixel tuning contribution.

### New features

- **Command palette** -- `Ctrl+P` opens a fuzzy finder over conversations
  and slash commands in one list. Type to filter (fuzzy subsequence
  matching, so names containing `j`/`k` stay typeable; navigate with
  Up/Down), Enter jumps to the conversation, runs argument-less commands
  immediately, or prefills the composer for commands that take arguments.
  Bound in the Default and Minimal profiles; bindable as `command_palette`
  in Emacs, where `Ctrl+P` stays line-up (closes #614).
- **Outgoing link previews** -- `/preview <url>` fetches the page in the
  background, extracts Open Graph metadata (title, description, thumbnail),
  and attaches the preview card to your next message; `/preview` with no
  argument discards it. Previews are never fetched automatically while
  typing: fetching a URL reveals your IP to that site, so it only happens
  on the explicit command (closes #267).
- **Voice playback progress** -- voice labels show the note's length
  (`[voice ▶ name 0:12]`, parsed from the Ogg Opus container with no
  decoder dependency), the status bar ticks live progress while playing,
  pressing `o` on the playing message stops it, and quitting siggy kills
  the player (closes #618).
- **Inline stickers** -- stickers render as inline images through the
  regular image pipeline when signal-cli has the pack cached locally,
  falling back to the `[Sticker: emoji]` placeholder otherwise. Wire-
  controlled pack ids are hex-validated as a path-traversal guard
  (closes #610).
- **Sixel image tuning** -- image sizing config (`image_max_width`,
  `preview_image_max_width`, `image_max_height`) with a no-upscale clamp
  against the actual pane width, plus Sixel encode options
  (`sixel_max_colors`, `sixel_diffusion`) and browser-terminal flicker
  improvements. A blank guard row below each Sixel image keeps sub-row
  pixel overflow from bleeding into the next text line. Thanks to
  [@justinledwards](https://github.com/justinledwards) for this
  contribution (closes #520).

### Internal

- New dependency: `ureq` (minimal HTTP client) for `/preview` fetches.
- New shared fuzzy scorer in `list_overlay`; the loose sidebar-filter
  fields moved into a `domain` sub-struct.
- +100 tests since v1.11.0 (1,020 total).

---

## v1.11.0

The messaging-parity release: voice messages play inline, you can compose
formatted text, exports come in three formats, spoilers reveal on focus, and
conversations can be archived or flipped back to unread.

### New features

- **Voice message playback** -- audio attachments show as `[voice ▶ name]`;
  press `o` on the focused message to play inline through a detected CLI
  player (`mpv`, `ffplay`, `afplay`, `cvlc`, `paplay`, or `aplay`). A new
  `audio_player` config option overrides autodetection (e.g.
  `audio_player = "mpv --no-config"`). Falls back to the OS default app when
  no player is installed (closes #199, #619).
- **Compose text formatting** -- WhatsApp-style markers convert to Signal
  style ranges on send: `*bold*`, `_italic_`, `~strikethrough~`,
  `` `monospace` ``, `||spoiler||`. Boundary rules keep `snake_case`,
  `2 * 3`, and URLs with underscores untouched; works for edits too
  (closes #609).
- **Export formats** -- `/export [txt|md|json] [n]` exports the active
  conversation as plain text (default), Markdown, or JSON for scripting.
  Reactions are now included in all formats (closes #613).
- **Spoiler reveal on focus** -- spoiler text stays masked behind block
  characters until you focus the message with `J`/`K`; moving focus away
  re-masks it (closes #616).
- **Archive** -- `/archive` hides the current conversation from the sidebar;
  any new message unarchives it, the sidebar filter (`/_`) lists archived
  conversations, and a footer row shows the hidden count (closes #611).
- **Mark as unread** -- `/unread` flips a read conversation back to unread
  (badge + persisted read marker) and closes it (closes #611).

### Bug fixes

- **Sidebar click alignment** -- clicking a conversation below a hidden
  (stale or archived) entry no longer selects the wrong chat; clicks now map
  to the exact rendered list.

### Docs

- The docsite caught up with reality: seven missing changelog entries,
  refreshed roadmap, keybinding command actions documented, database schema
  through v15, and a rewritten module reference.

---

## v1.10.0

The automation-and-hardening release: a non-interactive CLI for scripting,
supervised signal-cli reconnect, auto-lock, custom theme files, and the
completion of the deep-review sweep (#492-#504) that finished moving every
key handler out of `app.rs`.

### New features

- **Non-interactive CLI** -- `--version`, `--check` (setup health report),
  `--send` (one-shot send), `--list` (conversations), and `--receive`
  (streaming JSON) run without the TUI for scripts and automation (closes
  #257). Companion docs cover scheduling messages via the OS scheduler
  (closes #259), and the repo ships a Claude Code skill for the CLI
  (closes #258).
- **Supervised signal-cli reconnect** -- if the signal-cli child exits,
  siggy now emits an explicit Disconnected state, fails in-flight sends
  instead of leaving them stuck in Sending, and respawns the process with
  backoff (closes #497).
- **Auto-lock idle timer** -- new `lock_timeout` config locks the session
  after N minutes of keyboard inactivity, rounding out the v1.8.0 session
  lock (closes #438).
- **Custom theme template** -- drop a `*.toml` in the themes directory and
  it appears in `/theme`; the repo ships a fully-commented
  `themes/custom-theme-template.toml` starting point (closes #476).
- **Bindable command actions** -- `open_contacts`, `open_settings`,
  `open_help`, `toggle_sidebar`, and `attach` are exposed as keybinding
  actions (unbound by default) so overlay opens can be driven from custom
  keys (closes #202).
- **Side-by-side accounts** -- new `db_path` config override lets a second
  config file point at its own message database (closes #260).
- **Clearer signal-cli failure hints** -- outdated or failing signal-cli
  now produces actionable errors, device-link failures surface signal-cli's
  stderr, and a 409 "device limit / relink conflict" gets step-by-step
  recovery guidance.

### Bug fixes

- **Control-character sanitization** -- exports, the debug log, and desktop
  notifications strip terminal escape sequences from remote-controlled text
  (message bodies, names) so a malicious message cannot inject escapes.
- **Startup spinner hang** -- the "Loading identities..." phase can no
  longer spin forever; a 20s watchdog surfaces the app with a warning
  instead. The splash-screen composer hint no longer suggests messaging
  before a conversation is open.
- **CLI lock contention** -- `--send`/`--receive` report "another instance
  is using this account" instead of timing out when the TUI is running.
- **Black-square image diagnosis** -- transparency mapping in the halfblock
  renderer is pinned by tests and `--debug` logs each image's transparency
  ratio to make the favicon black-square report (#443) diagnosable.

### Performance

- Message-pane line heights cached across frames, per-tick image viewport
  scans gated behind a signature, image encode caches bounded, off-window
  `image_lines` evicted, message search debounced, and composer input
  history capped (#490, #492).

### Refactors and internal

- Every remaining overlay, mode, and global key handler moved from `app.rs`
  into `handlers/keys.rs`, and the inline test module split into
  `app_tests.rs` (#494). `domain/` made a leaf layer (#495). The
  `ui::draw()` mutation contract documented (#496).
- New test coverage on the setup-wizard seams, the client stdout reader, DB
  migration upgrade paths on populated databases, scrolled-state render
  snapshots, and two new fuzz targets (cursor helpers, theme TOML) (#503).

---

## v1.9.1

Patch release: `install.sh` now locates the signal-cli binary in the native
tarball root (fixes fresh installs), and the release workflow supports manual
dispatch with a tag input.

---

## v1.9.0

A correctness-and-integrity release driven by a structured review sweep, plus
README translations.

### Bug fixes

- **Send-status integrity** -- failed sends can no longer display as sent;
  status transitions are guarded to be monotonic.
- **Author verification** -- incoming edits and remote-deletes are applied
  only when the sender is the original author.
- **Receipt and read-marker integrity** -- a cluster of fixes around receipt
  matching and read markers.
- **Poll routing and buffering** -- poll events route to the correct
  conversation and buffer correctly during sync.
- **Scrollback pagination** -- stopped a pagination runaway and made older
  history reachable again.
- **Message ordering** -- messages re-sort after the server-timestamp
  rewrite on send confirmation.
- **Attachment-open vetting** -- `o` (open attachment) validates the target
  path before shell-opening it.
- **Theme parsing** -- multibyte hex colors in theme files are rejected
  instead of panicking.
- **Composer state** -- edit/reply targets clear when switching
  conversations.
- **Expiry sweep** -- positional indices shift correctly when disappearing
  messages are removed.

### Performance

- SQLite `synchronous=NORMAL` plus batched drain-loop transactions
  eliminate per-message fsyncs during sync bursts.

### Docs

- README translated into 11 languages under `translations/`.

---

## v1.8.0

A maintenance-and-cleanup release: one big new feature (session lock + boss key), one notable contributor PR (native inline images inside tmux), substantial idle-CPU and image-decode fixes, plus a deep tech-debt sweep across the codebase.

### New features

- **Session lock + boss key** -- `Ctrl-L` or `/lock` blanks the chat behind an
  argon2-hashed passphrase prompt. `/lock-reset` changes the passphrase from
  inside the app (requires the current one). A new `siggy --reset-lock` CLI
  flag deletes the stored hash for forgotten-passphrase recovery (closes
  #261, #442).
- **Native inline images inside tmux** -- Kitty and iTerm2 image escapes are
  now wrapped in tmux's DCS passthrough envelope so attachments render as
  actual pixels rather than halfblock approximations. New
  `SIGGY_IMAGE_PROTOCOL` env override (`kitty` / `iterm2` / `sixel` /
  `halfblock`) covers the case where tmux hides the outer terminal from
  auto-detection. Requires tmux 3.3+ with `set -g allow-passthrough on`
  (closes #466). Thanks to [@cultlead3r](https://github.com/cultlead3r) for
  this contribution.
- **Conversation delete** -- new `/delete` command removes the current
  conversation locally and declines pending message requests so the sender
  stops appearing (closes #312).

### Bug fixes

- **Idle CPU pinning** -- skip per-tick housekeeping on bare mouse motion,
  cache the `SetTitle` payload, and drop unrecognised events without going
  around the loop. Resolves the "100% core idle" report on Alacritty + qtile
  + X11 (closes #408).
- **Image-decode hang** -- defensive 8192-pixel cap before decode (via
  `image::Limits`) plus start/done diagnostics so pathological link-preview
  images can no longer pin a background thread (closes #408).
- **send_rpc ordering** -- register the pending RPC entry after the stdin
  write succeeds, not before. Eliminates a 60s-TTL leak when serialize or
  channel-send fails (REL-001), and recovers from a poisoned mutex instead
  of silently dropping the registration (REL-002). Closes #434.
- **Welcome spinner freeze** -- the spinner counter now advances on the 80
  ms wall-clock cadence whenever the app is loading, regardless of sync
  state. Previously paused entirely during the initial sync burst, which
  looked like a hung process on slow hardware (closes #426).
- **rand 0.8.6** -- patches GHSA-cq8v-f236-94qc (build-time only impact for
  siggy, but bumping anyway to clear the advisory).

### Diagnostics

- **Slow-decode warning** -- `render_image` now writes a `WARN:` line to the
  debug log file when any single decode exceeds 5000 ms, regardless of
  whether `--debug` was passed. Future "my CPU is pinned" reports land with
  the offending file path already on disk (closes #444).
- **Loop-rate digest** -- under `--debug`, the event loop emits a 5-second
  `loop 5s: iter=N render=N term_ev=N sig_ev=N bg_in_flight=N` summary that
  pinpoints whether CPU is going to terminal events, signal events, redraws,
  or background image decodes (#408 / #414).
- **Wire-format snapshot tests** -- the 5 special-shape send_* RPCs (bare
  recipient vs. wrapped array) now have JSON-shape regression tests so a
  future "tidy-up" refactor can't silently break sends (closes #433).

### Refactors

The codebase landed a substantial structural cleanup. None of these change
behaviour for users; they make future feature work cheaper.

- **handlers/ extraction** -- `handle_signal_event` and friends extracted
  out of `app.rs` into `handlers/signal.rs`, `handlers/input.rs`,
  `handlers/keys.rs` (closes #399, #415, #417, #454).
- **signal/ split** -- `signal/client.rs` split along the parser seam,
  26 `send_*` methods deduped via a shared `send_rpc` helper, and
  `signal/parse.rs` (2758 LOC) split into a 5-file submodule (closes
  #400, #435, #455).
- **Data-driven tables** -- db schema migrations and the three keybinding
  profiles converted from imperative builders to static tables (closes
  #402 items B and C).
- **App field-count ratchet** -- new `SettingsOverlayState` consolidates the
  last loose overlay fields; baseline dropped 67 -> 65 (#352).
- **Typed enums replace stringly-typed fields** -- `notification_preview`
  and `image_mode` config fields, the `"you"` sender sentinel, and the
  action-menu key-hint are now compiler-enforced enums (closes #401, #453,
  #458).
- **SignalMessage::default** -- collapses 14 test fixtures from ~12 lines
  each to one or two non-default fields plus `..Default::default()`.
- **action_menu key handlers, list-overlay nav** -- shared helpers replace
  the copy-pasted Up/Down/FilterPush/FilterPop arms across 5 overlays, also
  fixing a latent empty-list underflow risk (closes #456).
- **Wire-quote dedup** -- quotes persisted only on the body row, not also
  on attachment rows (closes #423).
- **push_resolved decomposition** -- 185-line god function split into a
  thin orchestrator + 6 focused helpers (closes #454).

### Internal

- **+25 tests** since v1.7.1 (576 total -> 579 with #466). New coverage on
  send_rpc ordering edge cases, wire-format snapshots, 12 previously-
  untested SignalEvent dispatch paths, list-overlay nav, and the lock
  state machine.
- **Module docstrings backfilled** across `src/domain/` (closes #361).
- **Dependency bumps** -- tokio, tempfile, emojis, open, notify-rust, plus
  the rand security bump above.

### Acknowledgements

Thanks to:

- [@cultlead3r](https://github.com/cultlead3r) for #466 (native inline
  images inside tmux). First-time contributor and a meaty PR.
- [@pcrockett](https://github.com/pcrockett) for the detailed CPU-pinning
  report, debug logs, and confirmation testing on #408. The diagnostics
  this drove (loop-rate digest + slow-decode warning) will pay off long
  after the original incident.
- [@shwoop](https://github.com/shwoop) for the passphrase-recovery review
  feedback on #437 that led directly to the `--reset-lock` flag.

---

## v1.7.1

Patch release: the setup wizard verifies the signal-cli path is actually
spawnable before advancing, instead of failing later with a confusing error.

---

## v1.7.0

### New features

- **Settings categories** -- the settings overlay groups toggles under
  section headers instead of one flat list.
- **Newline rendering** -- multi-line message bodies render their line
  breaks (closes #318), and Shift+Enter newline input is documented
  (closes #334).

### Bug fixes

- **UUID-only contacts** -- messages route correctly to contacts that have
  no phone number visible (closes #315).
- **@mention re-resolution** -- mentions re-resolve when the contact/group
  list arrives after the message (closes #283).
- **Viewport stability** -- the message viewport no longer jumps around
  during the initial sync burst.
- **Native image placement** -- aligned with Paragraph's actual word wrap,
  fixing images drawn at the wrong row.

### Performance

- PNG pre-encoding moved to a background thread for all native image
  protocols.

### Internal

- `ConversationStore` extracted from the `App` god object -- thanks to
  [@Dowsley](https://github.com/Dowsley) for this contribution.
- Rust toolchain pinned (1.95.0) and `cargo fmt` enforced in CI.

---

## v1.6.0

### New features

- **Sixel image protocol** -- native inline images on Windows Terminal and
  other Sixel-capable terminals (closes #272).
- **Open attachments and URLs from the action menu** -- `o` on a focused
  message opens the attachment or link (closes #188).
- **Multiple concurrent typing indicators** -- group chats show every
  member currently typing, not just one (closes #218).
- **Enhanced emoji support** -- broader shortcode coverage -- thanks to
  [@shwoop](https://github.com/shwoop).
- **Sidebar width persistence** -- the sidebar width setting survives
  restarts.
- **Stale conversation filtering** -- empty groups and unresolvable
  contacts are hidden from the default sidebar view.

### Bug fixes

- **Wayland clipboard** -- enabled the data-control backend so copy works
  on Wayland without a focused window -- thanks to
  [@clinta](https://github.com/clinta).
- **Vim normal-mode keybindings** -- a cluster of navigation fixes
  (closes #288, #289, #290, #291).
- **Redundant redraws** -- mouse-move events no longer trigger full
  redraws (closes #281).
- **JVM spawn** -- eliminated a redundant signal-cli JVM spawn on startup.
- **Native image caches** -- preserved across conversation switches.

### Internal

- Began extracting domain state structs from the `App` god object; shared
  list-overlay helpers introduced.

---

## v1.5.1

Patch release: fixed the signal-cli native archive naming in `install.sh`
(fresh installs failed to download signal-cli), plus major dependency bumps
(ratatui 0.30, crossterm 0.29, rusqlite 0.38, toml 1.0).

---

## v1.5.0

### New features

- **Sidebar filter** -- press `s` in Normal mode to type-to-filter conversations
  in the sidebar. Filter text shows in the sidebar title. Enter selects the first
  match, Esc cancels. Tab/Shift-Tab and mouse clicks clear the filter (#184)
- **Unread count in sidebar** -- conversations with unread messages now show the
  count as `(N)` next to the name, alongside the existing unread dot (#185)
- **Jump to quoted message** -- press `Q` in Normal mode on a message with a quote
  to jump to the original message. Press `Ctrl+O` to jump back. Supports a stack
  for multiple jumps (#187)
- **Export chat history** -- `/export` dumps the active conversation to a plain
  text file in your Downloads directory. `/export 100` exports only the last 100
  messages. Output includes timestamps, senders, edited labels, and quoted
  replies (#191)
- **Hide reactions** -- new "Show reactions" toggle in `/settings` (default: on).
  When disabled, reaction summary lines are hidden from messages (#211)
- **Emoji-to-text mode** -- new "Emoji to text" toggle in `/settings` (default:
  off). Converts emoji to text emoticons (:) <3 +1) or :shortcodes: at render
  time. Display-only -- stored messages keep original emoji (#213)

### Bug fixes

- **Reaction undo** -- selecting the same emoji you already reacted with now
  removes the reaction instead of being a no-op, matching other Signal clients
  (#216)

### Internal

- **Integration snapshot tests** -- 16 insta-based snapshot tests render the full
  UI via ratatui's TestBackend and compare against committed .snap files. Covers
  sidebar layout, chat messages, overlays, message features, and edge cases (#230)
- **Search dedup** -- extracted `SearchState::open()` method and
  `dispatch_search_action()` to remove duplicated match arms (#238)
- **Typing state extraction** -- moved typing indicator state and logic from App
  into `domain::TypingState` (#239)
- **Snapshot timezone fix** -- demo timestamps built via Local timezone so
  snapshots display stable hours across timezones (#238)

Thanks to [@Dowsley](https://github.com/Dowsley) for #238 and #239,
and [@shwoop](https://github.com/shwoop) for reporting #216.

---

## v1.4.2

### Bug fixes

- **Paste attachment deleted before send** - `/paste` images were deleted
  immediately after dispatching the RPC, before signal-cli could read the file.
  Now defers cleanup until signal-cli confirms or fails the send (#229)

### Internal

- **Unified event loop** - consolidated `run_app` and `run_demo_app` into a
  single function using a `MessagingBackend` enum. Demo mode now inherits all
  main loop features (#214)
- **File picker extraction** - moved file picker state and logic out of the App
  god object into `domain::FilePickerState`, the first step toward #221 (#226)
- **Dead code cleanup** - marked `find_settings_profile` as test-only with
  `#[cfg(test)]` (#225)

### Infrastructure

- **Homebrew tap** - `brew tap johnsideserf/siggy && brew install siggy` now
  works on macOS. Formula auto-updates on each release (#227)
- **Mermaid diagrams** - added interactive architecture, data flow, and module
  dependency diagrams to the developer guide

Thanks to [@Dowsley](https://github.com/Dowsley) for #214 and #226,
[@shwoop](https://github.com/shwoop) for #227 and #229,
and [@zamadye](https://github.com/zamadye) for #225.

---

## v1.4.1

### New features

- **Clipboard paste** -- `/paste` (alias `/pa`) pastes clipboard contents directly
  into a conversation. Images (e.g. screenshots) are saved as a temp PNG and staged
  as an attachment with inline preview. Text pastes into the input buffer (#217)

### Bug fixes

- **Typing indicator bleed** -- group typing events were keyed by sender phone
  number instead of group ID, causing indicators to appear in unrelated
  conversations. Now correctly scoped to the conversation they belong to (#215)

### Enhancements

- **Outgoing image preview** -- sending an image attachment now renders an inline
  preview in the chat area immediately, matching the behavior of received images
  (#217)

Thanks to [@shwoop](https://github.com/shwoop) for both changes in this release.

---

## v1.4.0

### New features

- **Settings profiles** -- predefined profiles (Default, Compact, Minimal) that
  apply a set of display settings at once. Select from `/settings` > Profile (#210)
- **Date separators** -- day-boundary separator lines between messages showing
  "Today", "Yesterday", or full date. Toggle via `/settings` (#210)
- **Background image** -- set a background image for the chat area via
  `background_image` in config.toml. Renders as dimmed halfblock art behind
  messages (#210)
- **Startup spinner** -- shows a spinner with status messages (syncing, loading
  contacts/groups/identities) during startup instead of a blank screen (#196)
- **Quit confirmation** -- prompts before quitting if there's unsent text in the
  input buffer (#203)

### Bug fixes

- **Disappearing message icon clipping** -- the timer icon was overlapping the
  timestamp on narrow windows. Now properly spaced (#201)
- **iTerm2 image squishing** -- images squished vertically when the chat was
  partially scrolled. Fixed pixel-level offset calculation (#198)

### Enhancements

- **Kitty Unicode Placeholders** -- native image rendering now uses Kitty's
  Unicode placeholder method for flicker-free, properly composited images (#195)
- **Settings hints** -- settings menu items now show a brief description of what
  each toggle does (#193)
- **Sidebar reorder on activity** -- the sidebar now reorders conversations to
  the top when messages are sent or received, keeping active chats visible (#205,
  #212)

Thanks to [@Dowsley](https://github.com/Dowsley) for #195, #198, and #205.

---

## v1.3.3

### Bug fixes

- **Kitty image ghosting** -- images that scrolled out of view persisted on
  screen. Now deletes all Kitty placements before each redraw (#180)
- **Kitty image stretching** -- partially visible images were scaled into fewer
  rows instead of being cropped. Now uses Kitty source-rect params to crop at
  the pixel level (#180)
- **Kitty image flickering** -- images were deleted and re-transmitted every
  frame even when unchanged. Now tracks the previous frame's visible images
  and skips redundant redraws (#180)
- **Native image cache consistency** -- the first visible height would win in
  the cache, producing wrong results at different sizes. Images are now always
  encoded at full dimensions and cropped at display time (#180)

### Enhancements

- **Synchronized updates** -- the entire render cycle (clear + text draw +
  image overlay) is now wrapped in a synchronized update, eliminating flash
  on conversation switch and during scroll (#180)
- **Suppressed Kitty responses** -- added `q=2` to Kitty graphics commands to
  prevent response bytes from leaking into stdin (#180)

Thanks to [@Dowsley](https://github.com/Dowsley) for this release.

---

## v1.3.2

### Bug fixes

- **Cursor blink fix** -- the event loop was redrawing every 50ms regardless of
  state changes, resetting the terminal's cursor blink timer. Now frames are only
  drawn when state actually changes (#177)

### Enhancements

- **Proxy config** -- added a `proxy` field to `config.toml` for Signal TLS
  proxy URLs, passed through to signal-cli as `--proxy`. Useful for connecting
  in censored regions (#178)

### Developer

- **Fuzz testing** -- added `cargo-fuzz` harnesses for JSON-RPC parsing, UTF-8
  cursor operations, keybinding parsing, and slash command parsing (#179)

---

## v1.3.1

### Bug fixes

- **Image attachments** -- fixed image attachments not rendering after restart on
  Unix (#175)
- **Quit aliases** -- added `:q` and `:quit` as aliases for `/quit` (#174)

---

## v1.3.0

### Bug fixes

- **Unicode input crash** -- typing accented characters (á, ã, ó, é) caused a
  panic due to cursor arithmetic assuming single-byte characters. All cursor
  movement, insertion, and deletion now correctly handle multi-byte UTF-8
  characters (#166)

### Security

- **SQLite secure_delete** -- added `PRAGMA secure_delete = ON` so deleted
  message content is zeroed in database free pages rather than left recoverable
  (#161)
- **Debug log PII redaction** -- `--debug` now masks phone numbers and message
  bodies in log output. Use `--debug-full` for unredacted output when needed
  (#163)
- **Security documentation** -- added a comprehensive security page to the
  docsite covering trust model, credential storage, encryption at rest, and
  privacy features (#164)

### Enhancements

- **Notification preview in settings** -- the `notification_preview` setting
  ("full", "sender", "minimal") is now accessible as a cycle toggle in the
  `/settings` overlay (#162)

---

## v1.2.2

### Bug fixes

- **Uppercase keybindings broken** -- Shift+J/K (focus next/prev message),
  G (scroll to bottom), N (prev search), Y (copy all), and other uppercase
  bindings stopped working after the keybindings refactor. crossterm sends
  uppercase chars with a SHIFT modifier that the lookup didn't account for
- **j/k scroll snapping back** -- pressing j/k to scroll would briefly shift
  the viewport then immediately snap back to the bottom. The draw code was
  deriving a focus index that triggered a "keep focused message visible"
  adjustment on the next frame

---

## v1.2.1

### Bug fixes

- **Autocomplete popup crash** -- fixed a panic when opening the autocomplete
  popup (`/` commands, `@` mentions) in a small terminal window. The popup
  now clamps to available space and skips rendering if the terminal is too small

---

## v1.2.0

### New features

- **Configurable keybindings** -- keybindings are now fully configurable via
  three built-in profiles (Default, Emacs, Minimal), custom TOML profiles in
  `~/.config/siggy/keybindings/`, and per-key overrides in
  `~/.config/siggy/keybindings.toml`. Switch profiles and rebind keys live in
  the new `/keybindings` overlay. The help overlay dynamically reflects active
  bindings (#138)
- **Message history pagination** -- scrolling to the top of a conversation
  automatically loads older messages from the database, with a loading indicator
  while fetching (#158)
- **Multi-line message input** -- press Alt+Enter (or Shift+Enter) to insert
  newlines in your message before sending (#157)

---

## v1.1.0

### New features

- **Forward messages** -- press `f` in Normal mode to forward a message to
  another conversation via a filterable picker overlay (#139)
- **Scroll position memory** -- switching between conversations now remembers
  and restores your scroll position (#137)
- **Notification preview levels** -- new `notification_preview` config option
  with three levels: `"full"` (default), `"sender"`, or `"minimal"` (#132)
- **Clipboard auto-clear** -- clipboard is automatically cleared 30 seconds
  after copying a message. Configurable via `clipboard_clear_seconds` (#131)
- **Tree-style connectors** -- quotes and link previews now use curved Unicode
  box-drawing characters (`╭`, `├`, `╰`) for visual clarity (#141)

### Security

- **Identity verification fix** -- `/verify` now uses `verifiedSafetyNumber`
  instead of `trustAllKnownKeys`, requiring explicit safety number confirmation
  before trusting a contact's identity key (#144)
- **Secure debug log** -- debug log moved from CWD to `~/.cache/siggy/debug.log`
  with 10MB rotation and a startup warning (#134)
- **Incognito attachment isolation** -- `--incognito` mode now redirects
  attachment downloads to a temp directory that is auto-deleted on exit (#133)

---

## v1.0.1

### Security

- **OSC 8 escape injection fix** -- URLs in messages are now sanitized before
  being embedded in terminal hyperlink escape sequences, preventing crafted
  URLs from manipulating terminal state (title, colors, screen)
- **Attachment path traversal fix** -- attachment filenames from signal-cli are
  now sanitized by replacing path separators and `..` traversal sequences,
  preventing writes outside the configured download directory

---

## v1.0.0

### Rename to siggy

- **Renamed from signal-tui to siggy** -- the binary, package, config paths,
  data paths, and database filename are all now "siggy" (#127)
- **Automatic migration** -- existing config directories, data directories,
  and database files are seamlessly migrated from the old "signal-tui" paths
  on first launch. No manual action required
- **Published to crates.io** -- install with `cargo install siggy` (closes #11)

### Docsite

- **Brand theme** -- docsite color palette updated from gray mIRC to siggy's
  navy-blue brand colors in both light and dark modes (#128)
- **Logo integration** -- siggy logo and favicon added to the docsite intro
  page and menu bar

### Repo hygiene

- **Cargo.lock tracked** -- binary crate now correctly tracks its lockfile
- **.gitignore cleanup** -- added IDE directories and platform artifacts

---

## v0.9.0

### Pinned messages

- **Pin and unpin messages** -- press `p` in Normal mode or use the action menu
  to pin a message. Choose a pin duration (forever, 24h, 7d, 30d). Pinned
  messages show a banner at the top of the chat area. Unpin by pressing `p`
  again. Pin state syncs across devices (closes #65)

### Link previews

- **URL preview display** -- messages containing URLs now show link preview
  cards with title, description, and thumbnail image (when available). Toggle
  via `/settings` > "Link previews" (closes #63)

### Polls

- **Create polls** -- use `/poll "question" "opt1" "opt2"` to create a poll.
  Add `--single` to restrict to single-select. Polls display as inline bar
  charts showing vote counts and percentages
- **Vote in polls** -- press Enter on a poll message to open the vote overlay.
  Select options with Space, confirm with Enter. Multi-select polls allow
  toggling multiple options (closes #64)

### Identity verification

- **`/verify` command** -- verify the identity keys of your contacts. In 1:1
  chats, shows the safety number and trust level. In groups, browse members
  and verify individually. Trust/untrust identity keys directly from the
  overlay (closes #70)

### Profile editor

- **`/profile` command** -- edit your Signal profile directly from the TUI.
  Change your given name, family name, about text, and about emoji. Navigate
  with j/k, Enter to edit fields inline, and Save to push changes via
  `updateProfile` RPC (closes #69)

### About overlay

- **`/about` command** -- shows app version, description, author, license,
  and repository link. Press any key to close

### Sidebar position

- **Left/right sidebar** -- new setting to place the sidebar on the right
  side instead of the default left. Toggle via `/settings` > "Sidebar on
  right" (closes #125)

### Bug fixes

- **Mouse selection** -- fixed mouse click positioning in the input bar,
  right-click paste, and slow Ctrl+V behavior (#124)
- **Poll vote counting** -- votes now correctly use `vote_count` as a
  multiplier instead of always counting as 1 (#122)
- **Mention parsing** -- fixed mention field names to match signal-cli's
  actual protocol (#108)

### Internal

- **Test coverage** -- added unit tests for UI helpers and event handlers,
  migrated to rstest parameterized tests (#109, #113, #120)
- **Robustness** -- removed unsafe unwraps, surfaced DB errors in status bar,
  used binary search for message insertion (#118, #119)

---

## v0.8.0

### Disappearing messages

- **Timer support** -- siggy now honors disappearing message timers.
  Messages auto-expire after the configured duration, with a countdown shown
  in the chat area. Set the timer with `/disappearing <duration>` (alias `/dm`)
  using values like `30s`, `5m`, `1h`, `1d`, `1w`, or `off` (closes #61)

### Group management

- **`/group` command** -- manage groups directly from the TUI (alias `/g`).
  Opens a menu with options to view members, add/remove members, rename the
  group, create a new group, or leave a group. Add/remove members use a
  type-to-filter contact picker (closes #26)

### Message requests

- **Unknown sender detection** -- messages from unknown senders (not in your
  contacts) are now flagged as message requests. A banner appears with options
  to accept (start chatting) or delete the conversation. Unaccepted
  conversations do not trigger notifications or send read receipts (closes #62)

### Block and unblock

- **`/block` and `/unblock` commands** -- block or unblock the current
  conversation's contact or group. Blocked conversations do not trigger
  notifications, read receipts, or typing indicators (closes #60)

### Mouse support

- **Clickable sidebar** -- click conversations in the sidebar to switch
- **Scrollable messages** -- scroll wheel in the chat area
- **Overlay navigation** -- scroll wheel navigates lists in overlays
- **Click to position cursor** -- click in the input bar to place the cursor
- Configurable via `/settings` > "Mouse support" (default: on) (closes #17)

### Color themes

- **Selectable themes** -- open the theme picker with `/theme` (alias `/t`)
  or from `/settings` > Theme. Includes built-in themes with customizable
  sidebar, chat, status bar, and accent colors (closes #18)

### Desktop notifications

- **OS-level notifications** -- cross-platform desktop notifications using
  `notify-rust` (Linux D-Bus, macOS NSNotification, Windows WinRT toast).
  Shows sender name and message preview. Toggle via `/settings` > "Desktop
  notifications" (default: off) (closes #19)

### Bug fixes

- **Mouse capture on Windows** -- mouse support no longer breaks after
  signal-cli starts on Windows. Spawning `signal-cli.bat` (cmd.exe) was
  resetting console input mode flags (#105)

### Database

- **Migration v7** -- adds `expiration_timer` to `conversations` and
  `expires_in_seconds`, `expiration_start_ms` to `messages` (disappearing
  messages)
- **Migration v8** -- adds `accepted` column to `conversations` (message
  requests)
- **Migration v9** -- adds `blocked` column to `conversations` (block/unblock)

---

## v0.7.0

### Text styling

- **Rich text rendering** -- messages with Signal formatting now display with
  proper styling: **bold**, *italic*, ~~strikethrough~~, `monospace`, and spoiler
  text. Spoiler content is hidden behind block characters (closes #66)

### Sticker messages

- **Sticker display** -- incoming stickers are now shown as `[Sticker: emoji]`
  in the chat area instead of being silently dropped (closes #67)

### View-once messages

- **View-once handling** -- view-once messages display as `[View-once message]`
  with attachments suppressed, respecting the ephemeral intent (closes #68)

### Cross-device read sync

- **Read state sync** -- when you read messages on your phone or another linked
  device, siggy marks those conversations as read and updates unread counts
  automatically (closes #71)

### System messages

- **Missed calls** -- missed voice and video calls now show as system messages
- **Safety number changes** -- a warning appears when a contact's safety number
  changes
- **Group updates** -- group metadata changes (member adds/removes) display as
  system messages
- **Disappearing message timer** -- changes to the expiration timer show a
  human-readable message (e.g. "Disappearing messages set to 1 day")

### Message action menu

- **Enter key menu** -- press Enter in Normal mode on a focused message to open
  a contextual action menu. Available actions (shown with key hints): Reply (q),
  Edit (e), React (r), Copy (y), Delete (d). Navigate with j/k, press Enter to
  execute, or use the shortcut key directly (closes #85)

### Bug fixes

- **"New messages" bar** -- the unread separator no longer persists after viewing
  a conversation with new messages (#90)

---

## v0.6.1

### Bug fixes

- **j/k scroll fixed** -- viewport no longer gets stuck when scrolling with
  `j`/`k`. The root cause was the message window expanding in lockstep with
  scroll offset, keeping the viewport position constant (#84)
- **J/K navigation in short conversations** -- `J`/`K` message jumping now
  works even when all messages fit the viewport (no scroll offset needed) (#84)
- **Edit preserves quotes** -- editing a quoted message no longer strips the
  original quote on remote clients. The wire-format phone number is now
  preserved through display name resolution (#84)
- **Contact names no longer revert to phone numbers** -- conversations would
  permanently show phone numbers in the sidebar when messages arrived before
  the contact list synced. Fixed by preventing phone-number fallback names
  from overwriting real display names in the database (#84)
- **Contact name recovery on startup** -- 1:1 conversations still named as
  phone numbers (e.g. when signal-cli's contact list has no cached profile
  name) now recover the correct name from stored message sender fields (#86)
- **Reaction sender names after reload** -- reaction senders no longer revert
  to phone numbers after restarting the app (#80)
- **Non-contact name resolution** -- display names for non-contacts in
  reactions and quotes are now resolved correctly (#83)
- **Mention placeholders in quotes** -- U+FFFC placeholder characters from
  @mentions are now stripped from quoted text (#79)

### Improvements

- **Loading screen** -- a loading indicator now appears during startup while
  contacts and groups sync from signal-cli (#81, #82)
- **Install scripts updated** -- Windows and macOS install scripts now
  reference Java 25+ (required by signal-cli 0.14). The Windows script
  checks the actual Java version before installing signal-cli (#87)

---

## v0.6.0

### Reply, edit, and delete messages

- **Quote reply** -- press `q` in Normal mode on any message to reply with a
  quote. A reply indicator appears above the input box, and the sent message
  includes a quoted block showing the original author and text (closes #15)
- **Edit messages** -- press `e` on your own outgoing message to edit it.
  The original text is loaded into the input buffer for modification. Edited
  messages display an "(edited)" label. Edits sync across devices (closes #24)
- **Delete messages** -- press `d` on any message to open a delete confirmation.
  Outgoing messages offer "delete for everyone" (remote delete) or "delete
  locally". Incoming messages can be deleted locally. Deleted messages show as
  "[deleted]" (closes #23)

### Message search

- **`/search` command** -- search across all conversations with `/search <query>`
  (alias: `/s`). Results appear in a scrollable overlay showing sender, message
  snippet, and conversation name. Press Enter to jump directly to the message in
  context. Use `n`/`N` in Normal mode to cycle through matches (closes #14)
- **Highlight matches** -- search terms are highlighted in the result snippets

### File attachments

- **`/attach` command** -- send files with `/attach` to open a file browser
  overlay. Navigate with `j`/`k`, Enter to select, Backspace to go up a
  directory. The selected file attaches to your next message, shown as a
  pending indicator in the input area (closes #54)

### /join autocomplete

- **Contact and group autocomplete** -- `/join` now offers Tab-completable
  suggestions from your contacts and groups. Type `/join ` and see matching
  names, or keep typing to filter. Groups and contacts are distinguished by
  color (closes #21)

### Send typing indicators

- **Outbound typing** -- siggy now sends typing indicators to your
  conversation partner while you type. Typing state starts on the first
  keypress, auto-stops after 5 seconds of inactivity, and stops immediately
  when you send or switch conversations (closes #58)

### Send read receipts

- **Read receipt sending** -- when you view a conversation, read receipts are
  automatically sent to message senders, letting them know you've read their
  messages. Controlled by the "Send read receipts" toggle in `/settings`
  (closes #59)

### Welcome screen

- **Getting started hints** -- the welcome screen now shows useful commands
  and navigation tips including Tab/Shift+Tab for cycling conversations

### Bug fixes

- **Out-of-order messages** -- messages with delayed delivery timestamps are
  now inserted in correct chronological order (#56)
- **Link highlight** -- fixed background color bleeding on highlighted links
  and J/K message navigation edge cases (#55)

### Database

- **Migration v5** -- adds index on `messages(conversation_id, timestamp_ms)`
  for faster search queries
- **Migration v6** -- adds `is_edited`, `is_deleted`, `quote_author`,
  `quote_body`, `quote_ts_ms`, and `sender_id` columns to the messages table

---

## v0.5.0

### Message reactions

- **Emoji reactions** -- react to any message with `r` in Normal mode to
  open the reaction picker. Navigate with `h`/`l` or `1`-`8`, press
  Enter to send. Reactions display below messages as compact emoji
  badges (e.g. `👍 2 ❤️ 1`) with an optional verbose mode showing
  sender names (closes #16)
- **Reaction sync** -- incoming reactions, sync reactions from other
  devices, and reaction removals are all handled in real time
- **Persistence** -- reactions are stored in the database (migration v4)
  and restored on startup

### @mentions

- **Mention autocomplete** -- type `@` in group chats to open a member
  autocomplete popup. Filter by name, press Tab to insert the mention.
  Works in 1:1 chats too (with the conversation partner)
- **Mention display** -- incoming mentions are highlighted in cyan+bold
  in the chat area

### Visible message selection

- **Focus highlight** -- when scrolling in Normal mode, the focused
  message gets a subtle dark background highlight so you can see exactly
  which message reactions and copy will target
- **`J`/`K` navigation** -- Shift+j and Shift+k jump between actual
  messages, skipping date separators and system messages

### Startup error handling

- **stderr capture** -- signal-cli startup errors (missing Java, bad
  config, etc.) are now captured and displayed in a TUI error screen
  instead of silently failing

### Internal

- Major refactoring across four PRs (#45-#48): extracted shared key
  handlers, data-driven settings system, split `parse_receive_event`
  into sub-functions, modernized test helpers, added persistent debug
  log and pending_requests TTL

---

## v0.4.0

### Contact list

- **`/contacts` command** -- new overlay for browsing all synced contacts,
  with j/k navigation, type-to-filter by name or number, and Enter to
  open a conversation (alias: `/c`) (closes #22)

### Clipboard

- **Copy to clipboard** -- in Normal mode, `y` copies the selected
  message body and `Y` copies the full formatted line
  (`[HH:MM] <sender> body`) to the system clipboard (closes #28)

### Navigation

- **Full timestamp on scroll** -- when scrolling through messages in
  Normal mode, the status bar now shows the full date and time of the
  focused message (e.g. "Sun Mar 01, 2026 12:34:56 PM") (closes #27)

---

## v0.3.3

### Bug fixes

- **Settings persistence** -- changes made in `/settings` are now saved
  to the config file and persist between sessions (fixes #40)
- **Input box scrolling** -- long messages no longer disappear when
  typing past the edge of the input box; text now scrolls horizontally
  to keep the cursor visible (fixes #39)
- **Image preview refresh** -- toggling "Inline image previews" in
  `/settings` now immediately re-renders or clears previews on existing
  messages (fixes #41)

### Settings

- **Tab to toggle** -- Tab key now toggles settings items in the
  `/settings` overlay, alongside Space and Enter

---

## v0.3.2

### Read receipts and delivery status

- **Message status indicators** -- outgoing messages now show delivery
  lifecycle symbols: `◌` Sending → `○` Sent → `✓` Delivered → `●` Read
  → `◉` Viewed
- **Real-time updates** -- status symbols update live as recipients
  receive and read your messages
- **Group receipt support** -- delivery and read receipts work correctly
  in group conversations
- **Race condition handling** -- receipts that arrive before the server
  confirms the send are buffered and replayed automatically
- **Persistent status** -- message status is stored in the database and
  restored on reload (stale "Sending" messages are promoted to "Sent")
- **Nerd Font icons** -- optional Nerd Font glyphs available via
  `/settings` > "Nerd Font icons"
- **Configurable** -- three new settings toggles: "Show read receipts" (on/off),
  "Receipt colors" (colored/monochrome), "Nerd Font icons" (unicode/nerd)

### Debug logging

- **`--debug` flag** -- opt-in protocol logging to `siggy-debug.log`
  for diagnosing signal-cli communication issues

### Database

- **Migration v3** -- adds `status` and `timestamp_ms` columns to the
  messages table (automatic on first run)

---

## v0.3.1

### Image attachments

- **Embedded file links** -- attachment URIs are now hidden behind clickable
  bracket text (e.g. `[image: photo.jpg]`) instead of showing the raw
  `file:///` path
- **Double extension fix** -- filenames like `photo.jpg.jpg` are stripped to
  `photo.jpg` when signal-cli duplicates the extension
- **Improved halfblock previews** -- increased height cap from 20 to 30
  cell-rows for better inline image quality
- **Native image protocols** -- experimental support for Kitty and iTerm2
  inline image rendering, off by default. Enable via `/settings` >
  "Native images (experimental)"
- **Pre-resized encoding** -- native protocol images are resized and cached
  as PNG before sending to the terminal, avoiding multi-megabyte raw file
  transfers every frame

### Attachment lookup

- **MSYS/WSL path fix** -- `find_signal_cli_attachment` now checks both
  platform-native data dirs (`AppData/Roaming`) and POSIX-style
  (`~/.local/share`) where signal-cli stores files under MSYS or WSL.
  Fixes outgoing images sent from Signal desktop not displaying in the TUI.

### Platform

- **Windows Ctrl+C fix** -- suppress the `STATUS_CONTROL_C_EXIT` error on
  exit by disabling the default Windows console handler (crossterm already
  captures Ctrl+C as a key event in raw mode)

### Documentation

- mdBook documentation site with custom mIRC/Win95 light theme and dark mode
  toggle

---

## v0.3.0

Initial public release.

- Terminal Signal client wrapping signal-cli via JSON-RPC
- Vim-style modal input (Normal/Insert modes)
- Sidebar with conversation list, unread counts, typing indicators
- Inline halfblock image previews
- OSC 8 clickable hyperlinks
- SQLite persistence with WAL mode
- Incognito mode (`--incognito`)
- Demo mode (`--demo`)
- First-run setup wizard with QR device linking
- Slash commands: `/join`, `/part`, `/quit`, `/sidebar`, `/help`, `/settings`,
  `/mute`, `/notify`, `/bell`
- Input history (Up/Down recall)
- Autocomplete popup for commands and @mentions
- Configurable notifications (direct/group) with terminal bell
- Cross-platform: Linux, macOS, Windows
