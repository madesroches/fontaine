# Android app

Your sessions in your pocket, from anywhere: check in on a long run, approve a prompt or stop a turn
without going back to your desk.

The Android app is a [remote control](remote.md) controller for your phone. It scans the QR code a
Fontaine host shows, pairs through the confirmation in the host terminal, and then sessions bound to it
connect to it while it is open. It drives them: it shows the transcript, sends prompts and slash lines, answers approvals and questions,
sets the permission mode and interrupts a turn. It is a sideloaded APK; there is no store listing.

## Install

Download `fontaine-android.apk` and `fontaine-android.apk.minisig` from a tagged release, or the latest
dev build of `main` from
`https://github.com/madesroches/fontaine/releases/download/dev/fontaine-android.apk`, verify the
signature as described in [Verifying releases](verifying-releases.md#verify-the-android-app), then open
the APK on the phone and allow your browser or file manager to install apps from unknown sources
when Android asks. The app needs Android 8 (API 26) or newer, an arm64 phone and OpenGL ES 3.

Android's own install signature only lets the system install and update the package. The minisign
signature is what proves who made the file.

Dev and release APKs are signed with different Android keys, so Android refuses to install one over the
other; uninstall the app first to switch. Dev builds are signed with one stable key and each has a
higher version code, so they update in place.

## Pair

1. On the host, run `/remote-control-session` to control one session, or `/remote-control-project`
   to control every session in a project (see [Bind a project](remote.md#bind-a-project)). A QR code
   appears in the ticket dialog. `fontaine --remote` shows one too, and binds the phone to that
   session only.
2. Open the app and tap **Connect a new project** (**Scan a QR code** on first launch), then point
   the camera at the code, or scan it with the system camera: Android offers to open Fontaine and
   asks to pair. The system camera only works when the app is not already running; a link opened
   while it runs is ignored, so use the in-app scanner or paste instead.
3. The app shows "Pair with `<host id>`?". Nothing connects until you agree.
4. The host terminal asks you to confirm the device, and says whether it is for this session or for
   every session in the project. Press `y` there. The app stores a binding (public key only) and shows
   "Waiting for `<host>` to connect…" until the session dials it, then opens that session.

Pairing with an older Fontaine fails with "this host is too old; update Fontaine". A host with
`[remote] relay = "disabled"` refuses a controller pairing, and the app says so: bindings need the
default relay.

The code carries a `fontaine://pair/…` link. A link only asks to pair: any app or web page can open
it, and the ticket inside is a secret. Only the confirmation in the host terminal authorizes the
phone, so decline a pairing prompt you did not start. The app does not keep the link after reading it.
The phone's name on the confirmation line is its model name.

The scan view keeps clear of the status bar, the display cutout and the keyboard. It has a **Back**
button (the system Back key works too) that returns to the home screen, and shows a card with the
live camera image behind a "Scanning" label while the camera is live, and "Camera access is off"
with an "Allow camera" button when it is not, then a paste field. The camera runs only on this
view, never on the home screen. The image is grayscale, taken from the same frames the QR
decoder reads, kept upright when the phone rotates, and cropped to fill the square. Frames are held
in memory only until the next one replaces them; nothing is stored.

If the camera is off or denied, copy the link, the prefixed ticket or the bare ticket text, hold the
field on the scan view and tap Paste, then "Use this". The camera permission is requested when you tap "Allow camera" on the scan view.

## Sessions and bindings

The app is reachable only while it is open: it starts listening when the activity comes to the
foreground and stops when it goes to the background, with no background service and no
notification. The image picker's pause keeps the link up: the controller and its sessions stay
connected while the picker is open, for up to a minute in the background, after which the link
stops as on any background pause. A session that holds a binding dials the app for as long as
it runs and connects within about 16 seconds of the app opening; a session started in a bound
project turns remote control on by itself. Close the app and its sessions wait again.

The app opens on the **home screen**: one card per binding, titled by the computer and the project
folder, such as `laptop · fontaine`, and tagged `project` or `this session only`. Cards keep the
order the bindings were made in and rows keep the order sessions came up, so nothing moves under
your finger. Each card lists its sessions as one-tap rows: tap one to open it. The app keeps every
live session's transcript current in the background, so switching needs no reload, and a session
that dials in while home is open appears on its own. Leave a session with the drawer's Leave tile,
the system Back, or by swiping left on its transcript: it returns to home and stays live in its card.
Back on home sends the app to the background.

A row's label is the session's friendly name without the card title: when two sessions of a project
would read the same, the session's name (from `--name` or `/rename`) or a line from its first prompt
is added, and a `#1`, `#2` when even that does not tell them apart; a session with nothing to add
reads "Session". Until a session's first status arrives it is named by the binding's host and
project. Each row ends with its state, in words as well as colour: **live** (green), **connecting**
(it dialed in and the host has not sent its first status yet) or **reconnecting** (the connection
dropped; amber). A card with no session says why: "Waiting for the session to connect…" for about
26 seconds after the app opens, then "No session running". A reconnecting row whose session ended
while the app was away disappears after the same 26 seconds and its card reads "No session running"
if it has no other session.

With nothing paired, home shows how to pair and a **Scan a QR code** button instead.
**Connect a new project** at the foot of home opens the scan view.

Tap **Manage** to show a **Forget** button on each card, and **Done** to hide them again. Forgetting
a binding deletes it from the app; its sessions are rejected from then on (the host notices and says
so in its status bar) until you pair again. A session binding is also removed when its session says
goodbye, and after 7 days without a connection.

## Editing the message field

The paste field on the scan view and the message field in a session are edited in place:

- Tap the text to put the cursor there; typing and Backspace act at the cursor, and the left and right
  D-pad keys of a hardware keyboard move it, and Delete deletes forward.
- Hold a word to select it, or hold and then drag to select a range; the selection follows your
  finger across wrapped lines. Typing replaces the selection.
- Releasing a hold opens a menu: **Cut** and **Copy** when something is selected, **Paste** and
  **Select all** always. Paste in a session inserts the clipboard text at the cursor, over the
  selection; in the scan view's paste field it replaces the whole field with the trimmed text.
  Cut and Copy put the selection on the system clipboard.

The keyboard is a full editor for the field: swipe typing, word suggestions and autocorrect work,
and dragging the spacebar moves the cursor. The word the keyboard is still working on is underlined
until it commits. The keyboard's Send key submits the field, like Enter.

## In a session

The transcript fills the whole screen. Nothing is a permanent bar: a few controls float over it, and
the rest sit in a drawer you pull down.

- Swipe left across the transcript to leave the session, as the drawer's **Leave** tile does; it stays
  live in its card. The swipe works while the composer and the drawer are closed. On a transcript
  scrolled sideways, a drag scrolls it until it reaches its right edge; lift, then swipe again to
  leave.
- The **status pill** at the top shows the mode, the agent on screen and, as `! 2`, how many agents
  wait on a dialog. While the link is down it reads "reconnecting". A host notice shows as
  a short line under it for a few seconds, then goes away. **Touch the pill to pull the drawer
  down from the top**; that is the only way to open it. Touch the pill again, the handle at the
  drawer's foot or the dimmed transcript, or press Back, to close it.
- The **drawer** spans the full width and is as tall as its contents, up to 85% of the screen; when
  its contents are taller than that, drag to scroll them (the pill stays put). It holds the
  session's full friendly name, model and branch with the chips for the goal, running agents,
  scheduled work and background shells and monitors; the **mode** dropdown; the **agent**
  dropdown; **Todos**, **Commands** and **Leave** tiles; the **Wrap lines** switch; and the
  messages queued behind the running turn.
- The **mode** dropdown's closed box shows the current mode in its color, and its list has the
  modes the host offers, in Shift+Tab order. Picking one asks the host, which applies it as
  Shift+Tab does, so the same refusals hold; the drawer stays open, and the box moves when the host
  confirms and follows a change made at the terminal too. Against an older host the mode is shown
  and not settable.
- The **agent** dropdown appears when the session has subagents. Its closed box shows the agent on
  screen, and its list has main and every agent with its status, running ones first, then failed,
  then the rest. Picking one shows that agent's transcript, live, and closes the drawer. The closed
  box is marked `!` when an approval or a question waits on another agent, and the list marks the
  agent that waits. The view you pick is yours alone and never moves the host's. The composer then
  writes to that agent, and a slash line or a `!` line is refused with "switch to main to run
  commands". The
  agent stays viewable after it leaves the list.
- **Todos** opens the host's todo list, read-only, in place. **Commands** lists the slash commands
  the host runs for a device, and the host's skills too; a tap closes the drawer and opens the
  composer with the line in it.
  **Leave** leaves the session.
- The **message button**, bottom right, opens the composer on the keyboard; a dot on it marks a draft
  left in the field. The **stop button** beside it appears while the agent on screen runs: it
  interrupts the main turn, or stops a subagent.
- The **composer** shows only while you type, docked on the keyboard with a round send button. It
  sends a line, and the host classifies it as its terminal does: a `/` line is a command or a skill
  and runs unless it is one of the [exceptions](remote.md#what-stays-at-the-host), a `!` line is a shell command the
  host runs as you (marked with the phone's name in the host's transcript), and anything else is a
  message. A host too old to classify lines gets the text as a prompt or a
  slash line, and the app refuses a `!` line for it. A message is at most 8 KiB. A send while the
  link is down keeps the draft, text and images alike, with a notice saying to try again in a
  moment.
  While the field holds only `/` and a name or part of one, the matching commands and skills list above it
  (up to six, fewer on a short screen); a tap fills the line, and the list closes once the line
  holds a space. There is no list while a subagent is on screen.
  Closing the keyboard or pressing Back closes the composer and keeps the draft; touching the
  status pill hides the keyboard, keeps the draft and opens the drawer.
- Back closes the drawer or the composer first. With neither open it leaves the session, as **Leave**
  does; on a phone with gesture navigation, the back swipe from the screen edge does the same.
- An approval or question docks as a card at the bottom, above the floating buttons, which move up
  by its height, and above the composer when that is open. It is never hidden. It shows the tool, the
  call's summary, its first six argument rows (with `… N more rows` when cut), the reason and any
  diff, with the choices the host offered: allow once, allow for the session, deny.
  "Always allow" is never offered, because it writes a permanent rule on the host. A question takes
  one option; a multi-select question is answered at the host. Elicitations, the pairing
  confirmation and other host-only dialogs show "the host is waiting on ...".
- Transcript lines are not wrapped by default: a line wider than the screen runs off the right edge
  and the transcript scrolls sideways as well as up and down. With **Wrap lines** on in the drawer,
  every line wraps at the screen width and the transcript scrolls only up and down. The switch takes
  effect at once, keeps your reading position and is kept across restarts. Drag the transcript to
  scroll it; a drag that is mostly vertical keeps to vertical and a mostly horizontal one to
  horizontal, and a flick keeps coasting on the axis it started on until it slows to a stop, reaches
  an edge or you touch it. The scroll bars still work; with **Wrap lines** on only the vertical one
  exists. The composer and the docked card do wrap.
- Pinch the transcript with two fingers to change its text size, between about 60% and 250% of the
  default: spreading the fingers enlarges it and the text under them stays under them. Only the
  transcript scales; the pill, drawer, composer and buttons keep their size. The size is kept
  across restarts. A pinch must start on the transcript with the drawer closed.
- Hold a block of the transcript for half a second to select it: a message paragraph, a fenced code
  block, a tool call with its output, a shell command with its output, a notice, an error, or a
  reasoning card whether folded or expanded. Keep the finger down and drag to extend the selection
  across neighbouring blocks, or drag the round handle at either end afterwards; near the top or
  bottom edge of the transcript it scrolls so the selection can reach blocks off screen. Selection
  is by whole block, not by character. A drag that starts before the half second still scrolls.
- While blocks are selected a bar at the bottom offers **Copy** and **Clear**. Copy puts the blocks
  on the system clipboard, in order and separated by a blank line, and clears the selection; a
  fenced code block is copied without its fence lines, and a card copies as shown: every row it
  draws, the `… +N rows` markers and the `… clipped` note included. Tapping the transcript or
  switching agents clears the selection; a tap on a card with a selection active only clears the
  selection, and a long press on a card selects it.
- Bare `http`/`https` URLs throughout the transcript and markdown `[text](https://…)` links in
  assistant text are drawn underlined in the link colour, and a tap opens them in the phone's
  browser. GitHub issue and PR references in prose — assistant text, user messages and notices —
  are links too: `owner/repo#123` opens `https://github.com/owner/repo/issues/123` and a bare `#123`
  opens the project's repository when the host reports one from its `origin` remote, staying plain
  text otherwise; references in tool and shell output stay plain. Only `http` and `https` addresses
  open; a link that cannot be opened shows a notice, and host file paths stay plain. A tap on a link
  inside a folding card opens the link instead of folding the card; a tap while blocks are selected
  only clears the selection, and a long press selects the block with its link text copied as shown.
- A tool call's block shows the first six of the call's other arguments as dim `key: value` rows
  under the call line, and its first six output lines, each with `… +N rows` when more were hidden;
  they are drawn and copied with the call. When the card hides rows or its output is clipped, a
  triangle beside it marks it and a tap expands it to every argument row and the whole output the
  host kept, with a `… clipped` note when the host clipped the output; a card showing only its rail
  is already complete and ignores taps.
- A `job_output` that waits on a subagent shows that agent's last five rows, dimmed, under the
  pending call while it waits, folded or expanded. They are drawn but not copied with the call.
- A reasoning card has no label: a rail in the left gutter marks its extent and a triangle beside
  its first row says it can be expanded. It shows its first five rows with `… +N rows` when more
  were hidden; while reasoning streams its last five rows show with the rail in the accent colour.
  When it hides rows or its text is clipped, a tap on the card expands it to the kept text, with a
  `… clipped` note when the host kept only its ends; a card showing only its rail is already
  complete and ignores taps. A reasoning block whose text is only whitespace draws nothing. Shell
  commands fold the same way, showing their first five output rows. Shell lines and attachments are shown.
- While the connection is down the app shows that it is reconnecting and resumes without a new
  pairing. A dropped connection never answers a dialog.

### Attaching images

When the host supports it, the message field has an attach button on its left. It opens the
phone's picker (up to 4 images at once, 4 in a message); no storage permission is needed. Each
picked image shows as a thumbnail above the field with an × to remove it. Send with the Send button
or the keyboard, with or without text. Images go with a plain message, not a command: a line that
starts with `/` or `!` is refused with a notice and keeps the images. In a subagent's view, or on a host
without image support, a message goes as text alone and the images stay attached. A session that has
not reported its status yet behaves the same for a message with text; an images-only send (no text)
is refused with a notice to wait for the session to connect, rather than that the host cannot take
images. Leaving a session drops the images attached in it, and images are never moved to another
session. Pausing the app does not drop them: after the app returns, opening
the same session shows them again with their text. A send while the link is down keeps the images
and the text with a notice.

The app resizes each image to at most 1568 px on its long edge and sends it as JPEG, so a large
photo is small on the wire. While the images are on their way they are dimmed and cannot be changed.
They leave the field only when the host accepts the message; if the host refuses it or the link
drops first, they stay, the text returns to the field, and a notice says to check the transcript
before sending again. The host shows the message as `[remote <phone>] …` followed by
`[image attached: …]`. An older host without image support shows no attach button.

The app sends the same messages as `fontaine attach`, plus messages with images, so the host's floor, guardian, device command
list and attribution by node id apply unchanged, and the ledger records the phone's node id.

## Text and symbols

Text is drawn with a font chain compiled into the app: DejaVu Sans Mono as the base face, DejaVu
Sans merged over it, and Noto Emoji merged last as monochrome outlines. Between them they cover
Latin, Greek and Cyrillic, box drawing and block elements, arrows, math symbols, braille,
combining marks and emoji. The phone's system symbol and math fonts (`NotoSansSymbols*`,
`NotoSansMath`) and its CJK font (`NotoSansCJK-Regular.ttc`, with `DroidSansFallback*.ttf` as
fallbacks) are read from `/system/fonts` and merged between the two, so Han, kana and Hangul draw
at their wide advance. A character no loaded face covers shows `?`.

Combining marks are drawn at the base letter's advance: text is not shaped, so a letter followed
by a combining mark draws the mark over the letter's unshifted glyph. Emoji are monochrome, and a
multi-character emoji sequence draws as its parts (zero-width joiners and variation selectors take
no space and show no `?`). Text is not bidi-reordered, so right-to-left scripts are not loaded.

## Limits

- The app has no TalkBack or other accessibility support.
- The device key lives in the app's private storage, readable only by the app. It is not wrapped by
  the Android Keystore.
- The app is reachable only while it is open; there is no push notification or LAN-only mode.
- Bindings need the host's `[remote] relay = "default"`.
- Questions allow one option each; typed answers and multi-select answers happen at the host.
- The app reads what the host publishes leniently: an entry kind the app does not know is skipped.
- What stays at the host, and why, is listed in
  [what stays at the host](remote.md#what-stays-at-the-host).
- Emoji are drawn as monochrome outlines; there is no colour emoji.
- Text is neither shaped nor bidi-reordered, so Arabic, Hebrew and Indic scripts are not loaded and
  show `?`.
- A character no loaded font covers shows `?`.
