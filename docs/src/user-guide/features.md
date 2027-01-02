# Features

<!-- Docsite only: siggy-docs.js folds each group below into a
     collapsible section. Keep this above the first group. -->
<div class="siggy-accordion" data-open="1"></div>

## Chatting

Writing, reacting to and managing messages.

### Messaging

Send and receive 1:1 and group messages. Messages sent from your phone (or other
linked devices) sync into the TUI automatically.

### Multi-line input

Press `Alt+Enter` or `Shift+Enter` in Insert mode to insert a newline. Compose
multi-line messages before sending with Enter. A line that is longer than the
input wraps onto the next row between words (a word longer than a whole row is
split), and the input area grows to show those rows (up to half the chat pane).

### Text styling

Signal formatting is rendered in the chat area:

- **Bold** -- displayed with terminal bold
- **Italic** -- displayed with terminal italic
- **Strikethrough** -- displayed with terminal strikethrough
- **Monospace** -- displayed in gray
- **Spoiler** -- hidden behind block characters (`████`); focus the message
  with `j`/`k` in Normal mode to reveal the text while focused

Styles compose correctly with @mentions and link highlighting. Since v1.18.0,
styles are saved with the message and survive a restart. Messages stored by
earlier versions load without their styles.

#### Sending formatted text

Wrap text in markers as you type and siggy converts them to Signal style
ranges on send (the markers are stripped from the delivered message):

| Marker | Style |
|--------|-------|
| `*bold*` | Bold |
| `_italic_` | Italic |
| `~strikethrough~` | Strikethrough |
| `` `monospace` `` | Monospace |
| `\|\|spoiler\|\|` | Spoiler |

Markers only take effect when they wrap text directly (no spaces inside) and
sit on word boundaries, so `snake_case`, `2 * 3`, and URLs containing
underscores are sent unchanged. A marker pair cannot span multiple lines.
Unmatched markers are sent literally. Formatting also applies when editing a
message: starting an edit loads the text with its markers, so the edit keeps
its styles. If a message's styles can't be written as markers (for example,
two styles that overlap), the edit loads the plain text and the status bar
warns that sending may change them.

### @mentions

In group chats, type `@` to open a member autocomplete popup. Filter by name and
press Tab to insert the mention. Works in 1:1 chats too (with the conversation
partner). Incoming mentions are highlighted in cyan+bold.

A mention can be styled as a whole: `_@Bob_` and `*@Bob*` are sent as an
italic or bold mention. Two cases stay plain text and mention no one, both on
your screen and for the recipient:

- a mention inside monospace (`` `@Bob` ``), because monospace is for
  literal text such as code. To mention Bob, put `@Bob` outside the
  backticks.
- a style marker inside the name (`@*Bob*`).

### Emoji shortcodes

Type `:` and at least two letters of a shortcode (`:joy`, `:sweat_smile`) to
open a completion popup. Arrow keys move the selection. Tab or Enter inserts
the emoji and leaves the rest of the message in place, so Enter sends only
once the popup is closed. Esc closes it. From three letters on, the popup also
finds shortcodes that contain them. A finished `:shortcode:` is still replaced
when the message is sent.

A single colon, or a colon inside a word, a time or a URL, doesn't open the
popup. `/emoji` at the start of the line opens the full picker.

### Message reactions

React to any message with `r` in Normal mode to open the emoji picker. Navigate
with `h`/`l` or press `1`-`8` to jump directly, then Enter to send.

Reactions display below messages as compact badges:

```
👍 2  ❤️ 1
```

Selecting the same emoji you already reacted with removes the reaction (toggle
behavior), matching other Signal clients.

Enable "Verbose reactions" in `/settings` to show sender names instead of counts.
To hide reactions entirely, disable "Show reactions" in `/settings`.
Reactions sync across devices and persist in the database.

![Reactions, quote reply, link preview, and poll](../reactions-quotereply-linkpreview-poll.png)

### Reply, edit, and delete

In Normal mode, act on the focused message:

- **`q` -- Quote reply** -- reply with a quoted block showing the original
  message. A reply indicator appears above your input while composing. An
  attachment is quoted by its file name.
- **`e` -- Edit** -- edit your own outgoing messages. The original text is
  loaded into the input buffer with its style markers and mentions. For a
  message with an attachment, only the caption is loaded and the
  `[image: …]` part is kept. The file itself can't be edited. Edited messages
  display "(edited)".
- **`dd` -- Delete** -- delete a message. Outgoing messages offer "delete for
  everyone" (remote delete) or "delete locally". Incoming messages can be
  deleted locally. Deleted messages show as "[deleted]". A message you delete
  for everyone stays until Signal has confirmed it, and is kept if that fails.

All three features sync across devices and persist in the database.

These actions, and the others below, stay with the message you started them on,
even if new messages arrive meanwhile. If that message is gone, siggy does
nothing and says so in the status bar.

While editing, what you type is always the message text. It is never run as
a command, even if it starts with `/` or is `:q`; press `Esc` to leave the
edit first. Emoji shortcodes already in the message (such as a literal
`:heart:`) stay as written, and only the ones you type during the edit turn
into emoji. Leading and trailing spaces are trimmed, as on a normal send. An
empty edit is cancelled. If the message can't be edited because it is still
being sent, was never sent or has been deleted, the status bar says so and the
edit stays open with your text.

Sometimes siggy can't tell who sent a message. That happens with a group
message that arrived with no sender (shown as "Unknown sender"), or with a
very old message whose sender name matches more than one person. On such a
message, reply, react, pin and vote are refused with a note in the status
bar, so nothing is sent to the wrong person.

Your own messages are shown as "you". Someone whose name is "You" is shown with
part of their number or id, as in "You (+1***0123)". So is anyone called
"Unknown sender".

### Forward messages

Press `f` in Normal mode on a focused message to forward it to another
conversation. A filterable picker overlay lets you choose the destination. The
forwarded message then appears in that chat, like any other you send.

Forwarding a photo or another attachment sends the file itself. The caption of
a received file is a message of its own in siggy, so forward it separately. A
file you sent from siggy goes with its caption.

If the file is no longer on this computer, siggy says so in the status bar and
sends nothing. The same goes for a file you sent from siggy before its last
restart, because siggy doesn't keep where it was.

### Message action menu

Press `Enter` in Normal mode on a focused message to open a contextual action
menu. Available actions depend on the message type:

| Action | Key | Available on |
|---|---|---|
| Reply | `q` | Non-deleted messages |
| Edit | `e` | Your own texts and captions |
| React | `r` | All messages |
| Copy | `y` | All messages |
| Forward | `f` | Non-deleted messages |
| Delete | `d` | Non-deleted messages |
| Resend | `s` | Your own messages that failed to send (`✗`) |

Navigate with `j`/`k`, press Enter to execute, or press the shortcut key
directly. Press `Esc` to close.

### Messages that aren't sent

A message that couldn't be sent is marked `✗`, and the status bar says why. Open
the action menu on it and press `s` to resend it as it was, with its styles,
mentions and file. If the file is no longer where it was, siggy says so and sends
only the text, or nothing if there is none.

If a group message reached only some of the members, the status bar says how many
it missed, whom, and why. Members who are no longer on Signal aren't counted as
missed. If the reason is a changed safety number, check it with `/verify`.

If an edit can't be sent, the old text comes back, because that is what everyone
else still sees. What you typed returns to the input if that is empty, so you can
press Enter to try again.

### Pinned messages

Pin important messages to the top of a conversation. Press `p` in Normal mode
on a focused message (or use the action menu) to pin it. Choose a duration:
forever, 24 hours, 7 days, or 30 days. When the time is up, the pin ends by
itself. Pinned messages show as a banner at the top of the chat area. Press `p`
on an already-pinned message to unpin it. Pin state syncs across all linked
devices.

### Polls

Create polls with `/poll "question" "option1" "option2"`. Add `--single` to
restrict voting to one option. Polls display inline as bar charts showing vote
counts and percentages.

Press Enter on a poll message in Normal mode and choose Vote. Select options
with Space, then press Enter to vote. Vote again to change your choice; the
list opens with your current vote ticked. Your votes sync across devices. If a
vote can't be sent, siggy puts your previous one back and says so in the
status bar.

From v1.18.1, polls that other people create, and polls you create on your
phone, appear in siggy like any other message. Polls that arrived in an
earlier version stay missing. Votes you cast in siggy before v1.18.1 never
reached anyone, although siggy still shows them: vote again to send them.

Up to v1.17.1, every vote received through signal-cli 0.14.x was counted as
the poll author's. From v1.18.0, votes on polls you create in siggy go to the
person who cast them. A poll that got votes before the upgrade can keep one
stale vote, filed under you. It holds the choices of the last person who
voted back then, and it still counts.

Only the person who created a poll can end it.

### Sticker messages

Incoming stickers render as inline images (like photo attachments) when
signal-cli has the sticker pack cached locally, using your configured
`image_mode`. When the pack is not cached, they fall back to a
`[Sticker: emoji]` placeholder (e.g. `[Sticker: 👍]`), or `[Sticker]` when
the sticker has no associated emoji.

### View-once messages

View-once messages display as `[View-once message]` with any attachments
suppressed, respecting the sender's ephemeral intent.

## Reading and history

Unread state, receipts, history and search.

### Persistence

All conversations, messages, and read markers are stored in a SQLite database with
WAL (Write-Ahead Logging) mode for safe concurrent access. Data survives app restarts.

The database is stored in your data directory, unless `db_path` in the config
says otherwise:
- **Linux:** `~/.local/share/siggy/siggy.db`
- **macOS:** `~/Library/Application Support/siggy/siggy.db`
- **Windows:** `%APPDATA%\siggy\siggy.db`

### Message history pagination

Scrolling to the top of a conversation automatically loads older messages from
the database. A loading indicator appears briefly while fetching. This lets you
browse your full message history without loading everything upfront.

### Date separators

Day-boundary separator lines appear between messages from different days,
showing "Today", "Yesterday", or the full date (e.g. "Mar 12, 2026"). Toggle
via `/settings` > "Date separators" (enabled by default).

### Unread tracking

The sidebar shows unread counts (e.g. `(3)`) next to each conversation with a
colored dot indicator. When you open a conversation, a "new messages" separator
line marks where you left off. Read markers persist across restarts.

Conversations automatically reorder to the top of the sidebar when messages
are sent or received, so your most active chats are always visible.

Use `/unread` to flip a read conversation back to unread: the newest incoming
message counts as unread again, the conversation closes, and the sidebar shows
a badge. The marker persists across restarts.

### Read receipts

siggy sends read receipts to message senders when you view a conversation,
letting them know you've read their messages. This can be toggled off via
`/settings` > "Send read receipts".

### Cross-device read sync

When you read messages on your phone or another linked device, siggy marks the
same messages as read, in the chat they belong to. Unread counts update
automatically.

### Typing indicators

When someone is typing, their name appears below the chat area. Contact name
resolution is used where available. siggy also sends typing indicators to
your conversation partners while you type, so they can see when you're composing
a message.

### System messages

Certain Signal events display as system messages (dimmed, centered) in the chat:

- **Calls** -- one line when a call to you ends: "Missed voice call" if nobody
  took it, or "Incoming voice call, answered on another device" or "declined on
  another device". The same goes for video calls
- **Safety number changes** -- warning when a contact's safety number changes.
  The native backend preview also shows it in the groups you share with them, with
  their names, and tells you at the next start what changed in between
- **Group updates** -- "Group updated" when a member changes the group, such as
  its members or its disappearing message timer
- **Disappearing message timer** -- in 1:1 chats, e.g. "Disappearing messages
  set to 1 day"

### Visible message selection

![Focused message](../focussed-message.png)

When scrolling in Normal mode, the focused message gets a subtle dark background
highlight. This makes it clear which message `r` (react), `y`/`Y` (copy) and the
other message keys will target. Use `k`/`j` to move to the previous or next
message, skipping date separators and system messages. The first press highlights
the newest message.

After scrolling with `Page Up`, `Ctrl+U`, `gg` or the mouse wheel, the newest
message on the screen is highlighted, and `k`/`j` move on from there.

### Jump to quoted message

When a message contains a quoted reply, press `Q` in Normal mode to jump to the
original quoted message. The viewport scrolls to show the original in context.
Press `Ctrl+O` to jump back to where you were. Multiple jumps stack, so you can
follow a chain of quotes and unwind them all.

If the quoted message is older than the messages loaded so far, siggy loads
older history until it reaches it. If it isn't in siggy's history at all (it
was deleted, or arrived before this device was linked), the status bar says
"Quoted message not found in history".

### Message search

Use `/search <query>` (alias `/s`) to search across all conversations. Results
appear in a scrollable overlay with sender, snippet, and conversation name.
Press Enter to jump to the message in context.

After searching, use `n`/`N` in Normal mode to cycle through matches without
re-opening the overlay.

### Export chat history

Use `/export` to save the active conversation's messages to a file in your
Downloads directory as `siggy-export-<name>-<date>.<ext>`. Three formats are
available:

- `/export` or `/export txt` - plain text in a simple IRC-style format
- `/export md` - Markdown, nicer for reading and sharing
- `/export json` - structured output for scripting (pipe through `jq`)

Add a number to export only the last N messages, in either order:
`/export md 100` or `/export 100 md`.

All formats include timestamps, sender names, message bodies, "(edited)"
labels, quoted replies, and reactions. JSON additionally carries sender IDs,
millisecond timestamps, and deleted/system flags.

## Attachments and links

Images, files, links and previews.

### Attachments

- **Images** -- rendered inline based on the `image_mode` setting:
  - `halfblock` (default) -- Unicode halfblock art, universal fallback
  - `native` -- Kitty / iTerm2 / Sixel graphics protocols for higher-fidelity
    pixel rendering with proper cropping and flicker-free scrolling
  - `none` -- skip image rendering entirely
- **Native images inside tmux** -- Kitty and iTerm2 escapes are wrapped in
  tmux's DCS passthrough envelope so attachments still render as actual pixels.
  Requires tmux 3.3+ with `set -g allow-passthrough on` plus the
  `SIGGY_IMAGE_PROTOCOL` env var to name the outer terminal (auto-detection
  cannot see through tmux). See the Troubleshooting page.
- **Voice messages** -- audio attachments show as `[voice ▶ name 0:12]` (the
  duration is read from the Ogg Opus file). Press `o` (open) on the focused
  message to play it inline through a detected command-line player (`mpv`,
  `ffplay`, `afplay`, `cvlc`, `paplay`, or `aplay`, in that order); the status
  bar shows live progress (`playing name 0:05 / 0:12`) and pressing `o` again
  stops playback. Set `audio_player` in the config to use a specific command
  instead (see [Configuration](configuration.md)). If no player is available
  it falls back to opening the file in your OS default app.
- **Other files** -- shown as `[attachment: filename]`, linked to the saved file
- **Send files** -- use `/attach` to open a file browser and attach a file to
  your next message
- **Clipboard paste** -- use `/paste` to send images directly from your clipboard
  (e.g. screenshots). Text clipboard contents are inserted into the input buffer

Received attachments are saved to the `download_dir` configured in your config file
(default: `~/signal-downloads/`). If a different file of the same name is already
there, the new one is saved as `name-<id>.ext` (e.g. `photo-a1b2c3d4.jpg`) and shown
under that name.

siggy shows received files from the current `download_dir` and from signal-cli's own
storage. If you point the setting at another directory, files you received before
stay where they are, and after a restart siggy shows only their names.

#### Image thumbnail cache

siggy keeps a small PNG copy of each image it shows (received, sent and
link-preview images) in your cache directory (`~/.cache/siggy/thumbs/` on
Linux), one folder per account, so images appear quickly again after a restart
instead of being decoded from the full-size photo. The cache is capped at
`image_cache_max_mb` (200 MB by default) and drops the least recently used
thumbnails first. It is never used in incognito mode, and a thumbnail is
deleted together with its message when the message expires or is deleted.
Turn it off with **Image cache** in `/settings` (`image_cache = false`); that
keeps the existing files, and `/clearcache` deletes them. See
[Security](security.md#files-on-disk).

### Clickable links

Web links in messages and the names of attachments are rendered as
[OSC 8 hyperlinks](https://gist.github.com/egmontkob/eb114294efbcd5adb1944c9f3cb5feda).
In supported terminals (Windows Terminal, iTerm2, Kitty, etc.), you can click them
to open them. A file path in the text of a message is not a link.

### Link previews

Incoming messages containing URLs display link preview cards with the page
title, description, and thumbnail image (when available). Toggle via
`/settings` > "Link previews" (enabled by default).

#### Sending previews

Signal previews are generated by the sender, so to send one, run:

```
/preview https://example.com/article
```

siggy fetches the page in the background, extracts the Open Graph metadata
(title, description, thumbnail), and shows `preview: <title>` on the composer.
Your next message in any conversation carries the preview card; if your text
does not contain the URL, siggy appends it (Signal requires the URL in the
message body). Run `/preview` with no argument to discard a pending preview.

Previews are never fetched automatically while you type: fetching a URL
reveals your IP address to that site, so it only happens on the explicit
command.

## Conversations and contacts

Chats, groups and the people in them.

### Archive

Use `/archive` to hide the current conversation from the sidebar. Archived
conversations behave like the official app:

- Any new message (sent or received) automatically unarchives.
- The sidebar footer shows `· N archived` when anything is hidden.
- The sidebar filter (`/_`) lists every conversation including archived ones
  (marked with a muted `a`); open one and run `/archive` again to unarchive.

The archived flag persists in the local database.

### Contact resolution

On startup, siggy requests your contact list and group list from signal-cli.
Names from your Signal address book are used throughout the sidebar, chat area,
and typing indicators.

### Group management

Use `/group` (alias `/g`) to manage groups directly from the TUI:

- **View members** -- see all group members
- **Add member** -- type-to-filter contact picker to add members
- **Remove member** -- type-to-filter member picker to remove members, with
  confirmation
- **Rename** -- change the group name
- **Create** -- create a new group (available from any conversation)
- **Leave** -- leave the group with confirmation. Its chat moves to the archive
  with the messages you have

The native backend preview can create, rename and leave groups and set their
disappearing-message timer. It can't add or remove members yet: the menu says
so, and you do it on your phone. A new group has only you in it. Your phone
learns of it from a message that siggy sends to your own devices. If that
message fails, siggy says so, and your phone shows the group after the next
message you send in it.

If you are the only admin and others are still in the group, siggy doesn't let
you leave: Signal would make all of them admins. Make somebody else an admin on
your phone first. An invitation that you haven't accepted is also declined on
your phone. If you leave on your phone, or an admin removes you, the chat moves
to the archive once siggy hears of it, and comes back when you are added again.

### Message requests

A new 1:1 conversation started by someone who isn't in your Signal contact
list is a message request. This applies to their messages, and also to a
disappearing-timer change, a missed call or a safety-number change from them.
Their profile name is shown, but having one doesn't make them a contact. A
chat you accepted on another device counts as accepted. A banner appears at
the top of the conversation with options to accept or delete. Unaccepted
conversations do not trigger notifications or send read receipts.

If you add someone as a contact on your phone while siggy is running and they
then message you, siggy reads your contact list again (at most once a
minute). It then moves the chat out of requests and sends one notification
for the messages that arrived in the meantime. For the same reason, a
contact's very first message can show as a request for a moment at startup,
until the contact list has loaded.

The contact pickers (`/contacts`, adding a group member, `/join` completion)
list only your contacts, not message-request senders or group members you
haven't added.

### Block and unblock

Use `/block` to block the current conversation's contact or group, and
`/unblock` to unblock. Blocked conversations do not trigger notifications,
read receipts, or typing indicators. They have a red `x` in the sidebar.

A contact or group that you blocked on your phone shows as blocked in siggy too:

- With signal-cli, blocks go both ways. `/block` and `/unblock` count for all
  your devices, also for a chat that you blocked on the phone. A block made on
  the phone shows in siggy right away. An unblock shows once siggy reads the
  contact list again, at the latest when you restart siggy. If you unblock a
  chat on your phone and siggy still shows it as blocked, use `/block` to send
  the block again.
- The native backend preview can't change blocks on your phone yet. `/block` and
  `/unblock` only count in siggy on this device. siggy tells you if a chat is
  blocked on your phone, and you have to unblock it there.

After a start siggy first has to load who is blocked. Until then it sends no
typing indicators and holds read receipts back. If the list doesn't come within
a minute of connecting, it goes on without it.

### Profile editor

Use `/profile` to edit your Signal profile: given name, family name, about
text, and about emoji. Navigate fields with `j`/`k` and press Enter to edit
inline. Press `x` to clear a field, and `x` again to take that back. The given
name can't be empty.

siggy loads your current profile when the editor opens. A field shows
`(unchanged)` while its value is loading or can't be loaded, and `(empty)` only
if it really is empty. In an `(unchanged)` field, `x` is the only way to clear:
leaving the input empty changes nothing.

Enter in a field only confirms what you typed there. Nothing is sent until you
move down to Save and press Enter; until then the editor shows `not saved yet`.
If you press Esc with unsaved changes, siggy asks: Enter saves them, Esc
discards them, and any other key goes back to the editor.

Save sends only the fields you changed. The editor closes once signal-cli
confirms the update. If it fails, the editor keeps what you typed, so you can
save again.

Two things to know before you save:

- **Donor badges:** saving can hide them on your profile, whichever field you
  change, because signal-cli doesn't send them along. They aren't lost: show
  them again in the Signal app on your phone.
- **Name, if your phone is an iPhone:** it may change your name back after a
  moment. Change it on the phone instead.

Versions before v1.18.1 sent all four fields, always starting out empty. Saving
there cleared every field you didn't retype, so check your profile if you used
`/profile` with an older version.

The native backend preview can change the about text and the about emoji, but not
your name yet. Change your name on your phone. Everything else in your profile
stays as it is. If siggy can't read your current profile completely, it saves
nothing and says so. Don't change your profile on your phone at the same moment:
the later save wins. If siggy can't get the profile from Signal when the editor
opens, it shows the last one it has and says that it may be out of date.

## Privacy and security

Keeping what's on screen and on disk private.

### Incognito mode

```sh
siggy --incognito
```

Uses an in-memory database instead of on-disk SQLite. No messages, conversations,
or read markers are written to disk. The status bar shows a bold magenta
**incognito** indicator. When you exit, everything is gone.

### Session lock + boss key

`Ctrl-L` (or `/lock`) blanks the visible chat behind a passphrase prompt --
think "boss key" for terminal sessions. The passphrase is stored as an
argon2 PHC hash, never as plaintext. While locked, terminal bells and
desktop notifications are suppressed and the window title is clamped to
bare `siggy` so no unread count leaks. Unlock by typing the passphrase
followed by Enter.

The first time you `/lock`, you set the passphrase. After that, lock is
instant. Use `/lock-reset` (from inside the app, requires the current
passphrase) to change it.

**Forgot the passphrase?** Quit siggy and run:

```sh
siggy --reset-lock
```

This deletes the stored hash file (`{config_dir}/lock_hash`) and prints the
path it removed. The next `/lock` sets a fresh passphrase. By design there
is no in-app recovery -- the lock is a casual-snooping deterrent, not a
defence against filesystem access.

### Disappearing messages

siggy honors Signal's disappearing message timers. When a conversation has
a timer set, messages auto-expire after the configured duration. Set the timer
with `/disappearing <duration>` (alias `/dm`):

- `30s`, `5m`, `1h`, `1d`, `1w` -- set the timer
- `off` -- disable disappearing messages

The timer changes once Signal has confirmed it; the status bar says so, or why
it failed. Timer changes from other devices sync automatically. A group has one
timer for everybody: siggy takes it from the group itself, and shows "Group
updated" when a member changes it.

### Identity verification

Use `/verify` to verify the identity keys of your contacts. In 1:1 chats, the
overlay shows the contact's safety number and current trust level. In group
chats, browse members and verify individually. You can trust or untrust
identity keys directly from the overlay.

The native backend preview shows the same safety numbers, with some limits:

- Verifying someone counts on this device only. siggy doesn't tell your phone, so
  your other devices don't show it. It is lost when you link siggy again or use
  `--reset-account`.
- What you verified on your phone shows in siggy too, once siggy has read the
  phone's contact list: at startup and when the phone says that it changed. If the
  phone has a key as not verified, siggy can't verify it, so do that on the phone.
- Someone is only verified with the key you compared. With a new key they show as
  `untrusted` until you compare the numbers again.
- If the safety number of someone you verified changes, siggy holds what you send
  to them, and to groups they are in: messages, edits, files, polls, votes,
  reactions and pins fail, and the status bar names the person. Typing indicators
  and read receipts aren't sent to them either. Deleting a message for everyone
  still works, and you still get what they write.
- To go on, open `/verify` in that chat. Compare the new number and press `v`
  twice, or press `s` and then a capital `Y` to send without comparing. The
  question names everybody it is for (up to eight at a time). Then resend the
  message from its action menu. Nothing goes out by itself.
- Sending without comparing doesn't verify anyone. It counts for this one key,
  also after a restart, and the next change holds your messages again.
- People you never verified are not held. Their chat shows that the number has
  changed, and your messages go to the new key.
- If the file with what you verified (`identity-trust.json`, beside the account
  data) is damaged, siggy can't tell whom you had verified. It then holds messages
  to everybody it knew until you confirm them.
- `siggy --send` can't ask. It ends with an error if the message is held.

## Navigation and layout

Getting around the TUI.

### Command palette

Press `Ctrl+P` to open a fuzzy finder over everything: conversations and
slash commands in one list. Type to filter (fuzzy subsequence matching, so
`arc` finds `/archive` and `jke` finds `Jake`), navigate with `Up`/`Down`,
and press Enter to:

- **jump to a conversation**, or
- **run a command** -- argument-less commands (like `/help` or `/settings`)
  execute immediately; commands that take arguments (like `/join` or
  `/export`) prefill the composer so you can finish typing them.

With an empty query, your conversations are listed first (in sidebar order)
followed by all commands. `Ctrl+P` is bound in the Default and Minimal
keybinding profiles; in Emacs it is left unbound (`Ctrl+P` is line-up there)
but can be bound via `command_palette` in a keybindings override.

### Sidebar filter

Press `s` in Normal mode to activate the sidebar filter. Type to narrow
conversations by name -- the sidebar title changes to show your filter text
(e.g. `/ali`). Press Enter to jump to the first match, or Esc to cancel.
Backspacing to empty also cancels. Tab/Shift-Tab conversation switching and
mouse clicks automatically clear the filter.

### Responsive layout

The sidebar auto-hides on narrow terminals (less than 60 columns). Use
`Ctrl+Left` / `Ctrl+Right` to resize it, or `/sidebar` to toggle it.

### Sidebar position

The sidebar can be placed on the left (default) or right side of the screen.
Toggle via `/settings` > "Sidebar on right".

### Mouse support

Mouse support is enabled by default. Toggle via `/settings` > "Mouse support".

- **Click sidebar** -- switch conversations by clicking
- **Scroll messages** -- scroll wheel in the chat area
- **Click input bar** -- position the cursor by clicking
- **Overlay scroll** -- scroll wheel navigates lists in overlays

**Selecting and copying text.** While mouse support is on, siggy receives
mouse events, so a plain click-and-drag doesn't select text in your terminal.
Ways to copy:

- **Copy a message** -- in Normal mode, move to a message (`k`/`j`) and press
  `y` to copy its text, or `Y` for the full line with time and sender. Insert
  mode uses `Alt+y`. The action menu (`Enter`) has Copy too. This copies just
  the message, without the sidebar or borders.
- **Terminal selection** -- hold a modifier while you drag and the terminal
  selects as usual: `Shift` in most terminals (kitty, Alacritty, foot,
  WezTerm, Ghostty, GNOME Terminal, Windows Terminal), `Option` in iTerm2,
  `Fn` in macOS Terminal. The selection is plain screen text, so it can include
  the sidebar (`/sidebar` hides it) and box borders.
- **Turn mouse support off** in `/settings` and plain drag selects again.

## Customization

Making siggy look and behave your way.

### Color themes

Open the theme picker with `/theme` (alias `/t`) or from `/settings` > Theme.
Choose from built-in themes with customizable sidebar, chat, status bar, and
accent colors.

#### Custom themes

Drop a `*.toml` theme file in your themes directory and it appears in the picker:

- **Linux / macOS:** `~/.config/siggy/themes/`
- **Windows:** `%APPDATA%\siggy\themes\`

The repo ships a fully-commented starting point at
[`themes/custom-theme-template.toml`](https://github.com/johnsideserf/siggy/blob/master/themes/custom-theme-template.toml):
copy it in, edit the colors (named 16-color values, `#rrggbb` hex, or
`indexed(N)` 256-color), set a unique `name`, and pick it via `/theme`.

### Configurable keybindings

![Keybindings overlay](../keybinds-menu.png)

All keybindings are fully configurable. Choose from three built-in profiles
(Default, Emacs, Minimal) or create your own. Override individual keys via
`~/.config/siggy/keybindings.toml` (`<name>.keybindings.toml` when started
with `-c <name>.toml`), or rebind keys live in the app with `/keybindings`
(alias `/kb`).

See [Keybindings](keybindings.md) for full details on profiles, customization,
and the TOML format.

### Notifications

Terminal bell notifications fire when new messages arrive in background
conversations. Configure them per type:

- `notify_direct` -- 1:1 messages (default: on)
- `notify_group` -- group messages (default: on)
- `desktop_notifications` -- OS-level desktop notifications (default: off)
- `/mute` -- per-conversation mute (persists in the database)
- `/bell` -- toggle notification types at runtime

Desktop notifications use `notify-rust` for cross-platform support (Linux D-Bus,
macOS NSNotification, Windows WinRT toast). They show the sender name and a
message preview, and respect the same mute/block/accept conditions as bell
notifications.

### Emoji-to-text mode

Enable "Emoji to text" in `/settings` to convert emoji to text representations
at render time. Common emoji get classic emoticons (:) :( ;) :D <3 +1 etc.),
while all other emoji get Discord/Slack-style :shortcodes: (e.g. :fire: :wave:).

This is display-only -- stored messages keep the original emoji. Applies to
message bodies, quoted replies, system messages, and reaction summaries.

## Updates, demo and automation

Everything else.

### About

Use `/about` to see the app version, description, author, license, and
repository link.

### Checking for updates

Press `u` in the About overlay, or run `/update` (which opens About for you),
to check whether a newer siggy release exists. The result shows in About and
on the status bar:

- "You're up to date (vX.Y.Z)" or "vA.B.C available (you have vX.Y.Z)"
- a link to the release page
- how siggy thinks it was installed, and why (for example
  `Detected: Homebrew (binary at /opt/homebrew/Cellar/siggy/...)`)
- the upgrade command for that install method. Press `c` to copy it to the
  clipboard (or the release link, when there is no single command).

**Update check: one request to GitHub when you press it, nothing else.
Install detection is local only.** siggy never checks at startup or in the
background. The check is a single `GET` of
`https://api.github.com/repos/johnsideserf/siggy/releases/latest` with a
generic `siggy/<version>` user agent, the same for every user; it does not
include your install method or anything else about you. siggy does not run
the upgrade for you.

Install detection looks only at where the running binary lives:

| Binary location | Detected as | Upgrade hint |
|---|---|---|
| `.../Cellar/siggy/<ver>/...` | Homebrew | `brew upgrade siggy` |
| `$CARGO_HOME/bin` (default `~/.cargo/bin`), and siggy is listed in `$CARGO_HOME/.crates2.json` | cargo | `cargo install siggy --locked` |
| `/usr/bin` or `/usr/local/bin` | system package (e.g. AUR `siggy-bin`) | update it with your package manager |
| `~/.local/bin` | install.sh (a best guess) | the `install.sh` one-liner from the README |
| `%LOCALAPPDATA%\siggy\siggy.exe` | install.ps1 | the `install.ps1` one-liner from the README |
| anywhere else | unknown | the release page and the README install options |

If the guess is wrong, set `install_method` in the config (`"brew"`,
`"cargo"` or `"manual"`) to skip detection. Packagers who want their package
manager to own updates can set `update_check = false`, which removes the `u`
key and the `/update` command. See [Configuration](configuration.md).

### Demo mode

```sh
siggy --demo
```

Launches with dummy conversations and messages. No signal-cli process is spawned.
Useful for testing the UI, exploring keybindings, and taking screenshots.

### Automation and scheduling

siggy exposes a small non-interactive CLI (no TUI) for scripting. See the CLI
flags table in [Configuration](configuration.md) for the full list; the
automation-relevant ones are `--check` (guard), `--send`, `--list`,
`--receive` and `--watch`. Output is plain or tab-separated stdout with
scriptable exit codes.

```sh
# guard, then send
siggy --check && siggy --send +15551234567 "build passed"

# stream incoming messages as tab-separated rows (ts, sender, group-id, body)
siggy --receive | while IFS= read -r line; do
  # group-id is empty for direct messages; bash's `read` merges empty
  # tab-separated fields, so split on a non-whitespace separator instead
  IFS=$'\x1f' read -r ts from group body <<< "${line//$'\t'/$'\x1f'}"
  printf '%s: %s\n' "$from" "$body" >> ~/signal.log
done
```

`--receive` and `--watch` don't store messages. Signal delivers each message to
siggy once, so what they handle doesn't show up in the TUI later. It is still on
your phone. A native build keeps these messages for the TUI, once you have used
it. `--send` leaves incoming messages alone: they arrive the next time you open
siggy.

If signal-cli stops with an error, all three exit with code 1 and print the
reason to stderr.

To reply automatically, use [message triggers](#message-triggers) with
`siggy --watch` rather than calling `siggy --send` from a `--receive` loop:
the `--send` would need the account that `--receive` is already using, so it
is refused (see below).

> **One instance per account.** Only one siggy can use an account at a time:
> the TUI, `--send`, `--receive` and `--watch` each take the account. Starting
> a second one exits straight away with "another siggy instance (pid N) is
> using this account - close it and try again", so you know which process to
> close. A separate `signal-cli` you run yourself is reported as "another siggy
> or signal-cli instance is using this account". `--check` and `--list` are
> unaffected: `--check` only queries the signal-cli version (no account lock)
> and `--list` reads the cached database.

#### Message triggers

Rules in `triggers.toml` (next to `config.toml`) auto-respond to incoming
messages: "on a message matching X from Y, reply Z and/or run a command".
The same rules fire in two places: inside the TUI while you chat, and in a
headless `siggy --watch` mode for always-on bots (remember: one signal-cli
process per account, so `--watch` and the TUI cannot run simultaneously).

```toml
# Any run rule stays dormant without this explicit opt-in.
allow_run = true

[[trigger]]
match = "ping"              # case-insensitive; also: match_mode = "exact" | "prefix"
match_mode = "exact"
from = "+15551234567"       # optional sender filter (recommended)
reply = "pong"

[[trigger]]
match = "garage"
conversation = "Home"       # conversation id or exact name
run = ["C:/scripts/garage.ps1"]   # argv array - never a shell string
rate_limit_secs = 60        # per rule per conversation (default 30)

[[trigger]]
match = "opening hours"
reply = "We're open 9 to 5."
strangers = true            # also answer people you haven't accepted
```

Safety rails, because message bodies are controlled by whoever messages you:

- `run` commands are spawned directly from the argv array (no shell), and
  the message arrives as JSON on stdin - message content can never become
  command arguments. `run` rules require the top-level `allow_run = true`.
- Rules never fire on your own messages, nor on history replayed by the
  initial sync (only messages newer than engine start).
- Each rule is rate limited per conversation, so two auto-responders cannot
  reply to each other forever.
- Since v1.19.0, rules don't answer strangers: they wait until you have accepted the sender's
  message request, because an answer shows that your account is active. A rule
  answers a stranger only if its `from` or `conversation` is their number or
  id, or if it sets `strangers = true`. In `--watch` mode, the people in your
  contact list count as accepted, and so does every group.
- Rules never answer someone you blocked.
- Rules with no `from`/`conversation` filter load with a warning.

A received poll counts as a message with the text `📊 <question>`, so an
`exact` or `prefix` rule needs the `📊 ` too.

In the TUI, `/triggers` reloads the file and reports the rule count;
warnings go to the debug log. In `--watch` mode, each firing logs a
tab-separated line to stdout: a command when it starts, a reply once it is
sent. A failed reply is reported on stderr.

#### Scheduled messages

There is no built-in scheduler; use your OS scheduler with `siggy --send`, which
keeps siggy dependency-free and reuses the scheduler you already trust.

**cron (Linux / macOS)** - send a reminder every weekday at 9am:

```cron
0 9 * * 1-5  siggy --send +15551234567 "standup in 5"
```

**systemd timer (Linux)** - a `siggy-reminder.service` running
`ExecStart=siggy --send +15551234567 "standup in 5"`, paired with a
`siggy-reminder.timer` (`OnCalendar=Mon..Fri 09:00`).

**Task Scheduler (Windows)** - schedule a task whose action runs
`siggy.exe --send +15551234567 "standup in 5"`.

`--send` exits 0 only once the message is confirmed sent, so a wrapping script
can detect and retry failures. The recipient is a phone number, a username
(`@name.123`) or any id that `--list` prints. The account must already be linked (check with
`siggy --check`). A scheduled `--send` also fails, with exit code 1, if the
TUI or `--watch` is running on the same account at that moment, so retry
later or schedule it for when siggy is closed.
