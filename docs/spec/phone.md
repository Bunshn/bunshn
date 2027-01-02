# The phone

An Android companion: read threads, send by voice or text, answer what agents ask, look at what they did. What it does today, control by control: [mobile/README.md](../../mobile/README.md). Wire: [PROTOCOL.md](../PROTOCOL.md).

## Shape

- The phone is a thin client. The computer's server holds all state. The logic is Rust (shared with the desktop), the screens are Kotlin and Compose.
- No webview, no JavaScript: a first toolkit could not do notifications, deep links or a good keyboard.
- No relay server. The phone reaches the computer directly, on the same network or over Tailscale (advised, as it keeps the port off the open network).
- No push service, which would need a third party and a relay. A foreground service keeps a connection to each paired computer, at the price of a lasting notification.
- A companion, not a second desktop. Out: undoing changes, a file browser, the settings of shared tools.
- iOS: **Not built.**

## List, chat and tools side by side

![Three pages on the phone, with the mic always in reach](img/phone-pages.svg)

- The three sections of the window lie side by side: list, chat, tools. Swipe between them, **or** use the button in the chat, which opens a sheet with all tools. Both, because a swipe is quick and a button can be found.
- One tool fills the screen at a time. Back leads from a tool to its chat, from the chat to the list.
- Tools: Changes, Sub-threads, Session (the cards beside the chat, widgets among them), Commands, Scratchpad, Events, Automations. **Differs from the design:** the computer's six are Changes, Files, Terminal, Sub-threads, Scratchpad, Preview. The phone has no Files and no Preview, and Commands only reads.
- Same rules as on the computer: order of threads, one line for a sub-thread's question, settling ([threads.md](threads.md)).
- What runs on a page goes on while you look at another: a recording, a commit, reading aloud.

### Back gesture and wide code

The swipe must not get in the way:

1. The system's back gesture at the edge comes first.
2. Wide code scrolls to its end before the page moves. A gesture that began as a scroll stays one.

## Voice first

The big mic is what you see first. The text box comes when you ask for it, or when there is text to check.

| Where | What you say does |
|---|---|
| Thread list | Starts a new thread |
| Chat | A message: sent at once, or read first (a setting, "Send dictation at once") |
| A tool | Is about what is on the screen |
| Changes, after tapping a line | A comment on that line; it waits in the box until you send |
| Scratchpad | An instruction to the agent about this page |
| A question card | Dictates into the free text |
| Widget or home screen | Quick dictate, below |

- The computer turns speech into text; the phone only records (up to 10 minutes). A recording is never lost to an error: it is kept and tried again until it works or you throw it away.
- A recording says what it is for, and goes on while you swipe.
- Text already typed in the box stops "send at once". Attached files do not: they go with the words.

### What voice may not do

- **Permissions are answered with a tap, never by voice.** A word heard wrongly must not allow anything.
- A shell line (not built, below) is filled by voice and never sent by it.
- Dictation answers no question and no approval by itself.

## Reading replies aloud

- A switch beside the mic, **for each chat**; the one in Settings is for chats you did not touch. Kept on the phone.
- A new reply never cuts off the one being read. It waits, the player says "1 more", and you can skip to it.
- Sending a message does not stop the reading. While you speak it pauses, then goes on from the start of that sentence. Opening another chat ends it.
- The first use asks before the computer downloads the voice. English only.
- **Differs from the design on the computer:** there the switch ("After every reply") is one for all chats.

## Requests from below

What any thread under the open one asks waits in a strip above the message box, oldest first. A question opens the sub-thread that asks; a permission opens a sheet with the buttons, which are off for the first second, so that a moving finger approves nothing unread. More in [threads.md](threads.md).

## Doing things

| | Rule |
|---|---|
| Attach | Camera, photos, files; 10 of 10 MB. Photos are made smaller (about 2048 px, location removed) unless you choose the original. A message waits for its uploads and says so |
| Share from another app | Fills a thread's draft. Never sends |
| Git | One next step at a time: Commit, Push, Open pull request. Never a forced push; if the remote is ahead, a ready message asks the agent. See [git.md](git.md) |
| Commands | Read agents' commands and the desktop's terminal; Stop an agent's command. Looking never starts or resizes anything. Kept out of screenshots and recent apps |
| Search | All paired computers; one that cannot be asked is named |
| Shown places | A strip says what the agent shows; "Open what the agent shows" (off) opens it at once while you read that chat |
| Automations, Today | Lists and forms; Today sums work, cost and waiting since midnight |

**The desktop's terminal is readable from a paired phone**, with what it printed before. Do not put secrets on its command line.

## Widgets, notifications and the home screen

**Widgets made by agents** show in Session: fold, hide, remove, press. A button's text waits in the message box for you to send. The phone draws each part in its own way, so a part exists in the API only once both apps can draw it; an older app shows its plain text. See [widgets.md](widgets.md).

**Working line**, above the message box: what the chat does or waits for, for how long, and how much works below, also when only sub-threads work.

**Live progress** (lasting notification):

- For threads you last wrote to from this phone, because Android reserves live updates for work the user started. Another device or an automation writing later takes it away.
- Stays while sub-threads work. With a plan it shows the step and a bar; without one, no invented percentage.
- No action buttons. Locked screen: numbers only.

**Home screen widget:**

- Up to three threads that need you or are at work, a time saying how old it is, and a mic. It never claims to be current: it is renewed only while the app runs.
- Titles can be switched off (numbers only). Not for the lock screen.
- Quick dictate goes to the current computer's **orchestrator** if it has one (the sheet says that it reaches all projects), else to a new thread in the last project. The target is shown before sending and never changes silently. The phone never creates an orchestrator.
- **Differs from the design:** a recording waiting for a computer is kept in memory only, and is lost if Android ends the app.

**Request notifications:** Allow and Deny answer without opening the app. Allow is offered only for a one-line request that fits in full, never for one that writes a whole file. A locked phone does not answer. An answer within a second of the notifications changing is not sent. More in [comfort.md](comfort.md).

## Offline

- The list and opened chats are kept on the phone: text only, 14 days, about 20 MB per computer, app-private, out of backups. A note says the computer is away.
- Switching "Keep chats on this phone" off deletes them; what you have not sent stays. Unpairing deletes that computer's chats.
- You can dictate and write; the message waits and arrives **exactly once** (it has a number of its own, which the server remembers).
- Approvals from the saved copy have no buttons. Git buttons are off; nothing is queued for them.

## Pairing

- Scan the QR code, or open or paste a `bunshn://pair` link, from Settings on the computer after "Allow other devices" (or `bunshn-server pair`).
- The code works once, for 5 minutes. The certificate is pinned.
- Each device then has its own token: valid 30 days, swapped when the device connects more than a day after issue. Removing the device on the computer ends it.
- Phone and computer must speak the same protocol version; the app says which side to update.

## Security rules of the phone's shell

A shell of the phone's own, and typing into commands, are **Not built**. These rules were agreed after a security review and bind anyone who builds it. **Today the server accepts terminal requests from every paired device**, although the app offers no typing; rules 1 and 2 close that and should be built first.

| # | Rule | Why |
|---|---|---|
| 1 | The switch is on the computer, per device, off at first; levels Off, Phone (asks each time), Computer (does not ask). Only the computer's own app sets it | A stolen token must not switch it on |
| 2 | The server checks every gated request before doing anything | A stolen token does not go through the app |
| 3 | Every Start needs fingerprint or PIN, proven to the server by a signed one-time number (60 s, that connection, computer, device and thread). The key is confirmed on the computer by comparing a short code | A check only in the app proves nothing |
| 4 | Android 11 or newer | Older versions cannot unlock a key for one use with the PIN |
| 5 | After 5 minutes without input, fingerprint again. Reattaching within 30 s needs a secret given at start | Phone put down unlocked; stolen token |
| 6 | Output goes only to the connection that opened the shell; terminal queries are answered by the server; no clipboard or link actions | No second reader; output never becomes input |
| 7 | The typed line is never saved or synced as a draft | Passwords |
| 8 | Dictation fills one line; Send ignores the first second; pasted text goes into the line, control characters removed, several lines ask | Misheard words, hidden breaks |
| 9 | Ending kills the whole session, background jobs too. It ends on leaving the app or locking, and 30 s after the phone vanishes | "Ends" must be true |
| 10 | The computer always shows an open phone shell, with End, and logs device, times and refusals, no typed lines | You must be able to tell it was used |
| 11 | Taps through overlays ignored, keyboard asked not to learn, no screenshots; no way in from notifications, widget, share or link; one shell per phone and thread, three per phone | Accidental and forged starts |

Gated like the shell: starting or typing in commands, adding tool servers, saving project actions, writing files, and switching a thread to Bypass (or starting one there, unless the main thread already is). Not gated: prompts, approvals, commit and push, automations, since a gate there would break daily voice use.

Turned down: a shell the phone can switch on itself; a fingerprint asked once and never again; a shell that survives in the background.

**Limit that stays:** someone with a stolen token can still ask an agent to run something and allow it. The guard is against phones and tokens, not programs already running as you.

**Also not built:** the Android Keystore for the token itself.

**Not checked:** a real phone, microphone, voice, camera scan, Bluetooth.
