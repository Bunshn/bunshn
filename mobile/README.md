# Bunshn mobile

Phone companion for [Bunshn](../README.md): read your agent threads, send prompts by text or voice, stop turns and answer what the agents ask.

```
android/  Kotlin + Jetpack Compose screens ──┐
(ios/     SwiftUI, later)                    ├─ UniFFI ─▶ core/  Rust: pairing, QUIC link, state
                                             ┘            (bunshn-client, bunshn-protocol)
```

The Rust core holds everything but the screens, so the wire format has one implementation. No webview and no JS. Plan and what is left: [docs/PLAN.md](docs/PLAN.md).

## Install

On an Android phone, download `bunshn-mobile-<version>-arm64.apk` from the [latest release](https://github.com/Bunshn/bunshn/releases/latest), open it and allow the install. Then pair it with your computer. The phone app has its own version number.

## What works

- Pair by scanning the QR code in the desktop's Settings > This computer (Environments on an older desktop) (or from `bunshn-server pair`), by opening a `bunshn://pair` link, or by pasting it. Pairing a computer again replaces its token.
- Several computers: pair more and switch between them from the thread list, or with the picker on the Projects, Memory and Skills pages of the settings. The phone asks for a name when it pairs one. Each has a page in the settings: how its connection is, its name, address and version, and unpairing. The others keep a light connection of their own, for their notifications only; one that is away is tried less and less often, down to every 10 minutes, and one that no longer knows the phone only when you come back to the app. One where another Bunshn answers, as on another network, is tried like one that is away. The list of computers says what is wrong with each.
- Threads with live status in one list, or by project, in the desktop's order and by its rules: main threads and their forks, pinned ones on top, each with the most urgent state of all below it. Sub-threads are in the chat of the thread that started them; search finds them too. Hold a thread to pin, settle, rename, archive or delete it. Settled threads leave the list, unless a sub-thread of theirs is not settled; they are under Settled near the end of it, where you can reopen them. Archived threads are at the end of the list, where you can restore them. Reconnects by itself and replays missed events.
- List, chat and tools are three pages side by side: swipe between them, or open a tool with the button at the top right of a chat, which lists them all. One tool fills the screen: Changes, Sub-threads, Session (the cards beside the chat), Commands, Scratchpad, Events (a thread's totals and its events, to read) or Automations. Back leads from a tool to its chat. Wide code scrolls to its end before the page moves. What goes on in a page does so while you look at another one: a recording, a commit, a reply that is read aloud.
- Voice first: the big mic under the thread list starts a new thread with what you say. The mic in a tool speaks about what is on the screen. In Changes, tap a line first: what you say becomes a comment on it, which waits in the message box, with others if you like, until you send it. What is not a comment goes at once, or waits in the box if "Send at once" is off. Permissions are only given with a tap.
- Chat: messages, streaming text, markdown and Mermaid diagrams. The settings say how much of the agent's work shows: Show all, Summarised (steps folded, failed and running ones named) or Minimal (the default). A long chat loads its earlier messages as you scroll up. Turns that were rewound are greyed.
- What the agent did: "Changed N files" under a turn opens its files, each with its line counts and, folded open, its diff; the tool Changes has those of the whole thread. Long lines wrap. Tap a step to see what went in and what came back. Reasoning is a line that opens, in Show all and Summarised, for what was thought while the app was connected: the server does not store it.
- Git, in the thread's changes: look at what is not committed, what the thread changed or the whole branch, then commit, push and open a pull request. The computer does it, with its hooks and its sign-in, and only while the app is open and connected. The commit's message is written by the thread's agent, for you to edit or dictate; untick the files that stay out. A push is never forced: if the remote has more commits, one tap asks the agent, in the message box, to sort it out. A pull request shows its state and its checks, looked at every 30 seconds while they run and the changes are on screen, else every 5 minutes. "Have it fixed" puts a message with the ends of the failed logs in the message box; you send it.
- Commands, a tool: what the agent runs, such as a development server, and the desktop's terminal if one is open. The output comes live and in colour; scroll up to read, pinch to change its size. Stop ends a command as Ctrl+C does. The phone only reads: it types nothing in them.
- Code blocks have colours for the common languages and a button that copies them.
- Hold a message of yours to edit from there (files changed since then are put back, and its text returns to the box) or to fork from there. A failed turn has Retry, and Edit and resend.
- The header shows how full the agent's context is. Tap the title for the context, cost and tokens, to find text in the chat, and for a new sub-thread or a fork of the thread; the last two are also in the menu of the thread list.
- Type `/`, `$` or `@` for the commands, skills and agents that the harness reports.
- What works below a chat has two lines each, in one frame: sub-threads, helpers (sub-agents of the harness itself) and commands. The icon says which, the second line what it does, its result or why it failed, the mark on the right how it stands. What a sub-thread asks can be answered there. Older finished ones fold. Tap one to open it; Back returns to the same place. A helper of Claude Code or Codex opens with its steps and messages, to read only. Forks and side chats are a plain line.
- When a sub-thread reports, its card stands in the chat where the report came: how it ended, how long ago, and the document it showed, which is read from the computer when you tap it. The title is bold until you look. A tap opens the whole reply in place, with your answers and "Open thread" at its end; it is there without the computer too. Its questions are answered on the card, one at a time; what you have begun stays also when the app is closed, and the mic dictates into the free text. A card that has just come up takes no answer for a second. While all of a card is on the screen, the strip above the message box does not repeat it. An answer that the main agent passed on has a line in the chat, and says that you did not confirm it.
- One line above the message box says what the chat does or waits for, for how long, and how much works below it, also while only its sub-threads work, in a goal's round or at a usage limit; under it is the plan. A tap shows a line for each that works, and one on that opens it; the button at its end opens the tool Sub-threads, which lists the finished ones too.
- Widgets, the cards that agents put beside the chat, are in the tool Session: fold, hide or remove them, and press their buttons. What a button writes waits in the message box for you to send.
- What any thread below the open one asks waits in a strip above the message box, oldest first. A tap on a question opens the sub-thread that asks it; a tap on a permission, or on how many there are, opens all of them in a sheet with the buttons, which are off for the first second. In the lists a dot marks a thread that asks, a ring with a number the threads and projects above it. The folder button beside a project, or holding its main thread, turns the strip off for its threads, on this phone only. A notification of a request opens the top thread with it.
- Send and Stop. What you send while the agent works waits above the message box for the end of the turn; tap it to change it.
- Allow, always allow or deny what an agent asks to do, and answer its questions. Settings > Allowed lists what runs without asking, to take back. Deny with a message to say what to do instead. If a tool needs a key, enter it on the card: it goes to the computer, and the agent does not see it.
- New thread: choose its project, agent, model, effort, permissions and checkout, as on the desktop. The server makes the thread with its first message.
- Projects: add one from the project list of a new thread, by choosing a folder on the computer. The folder button beside a project shows the folders its agents work in, to add to or take from.
- A thread's text box shows the model and effort it runs on. Tap them to change either, or the thread's permissions, or to hand the thread to another agent, which gets the conversation so far. A shield marks a thread with other permissions than the default, and the sheet names the only tools it may use, if it is limited. A long list of models has a search.
- Skills: in Settings, the skills that the agents have for a project, as on the desktop: the same groups and search, and a mark per agent that can use one. To read only.
- Unsent text: the server keeps what you typed and did not send, with the files attached to it, so you can begin on the computer and finish on the phone, or the other way round. A thread you have not sent yet is in the list with a pencil.
- Attach: the plus beside the keyboard button, or in the text box, takes a photo or picks photos and files, up to 10 of at most 10 MB each. They go to the computer at once, wait on the phone while it is away, and show there too. A photo is made smaller (2048 pixels, without its location); tap it to send the original instead. If you send or finish dictating before they are there, the message waits for them and says so. Pictures of sent messages show in the chat.
- Offline: the thread list and the chats you opened, or that finished while the phone was connected (on mobile data only the open ones), can be read while the computer is away, for 14 days. It is text only: changes, pictures and command output need the computer. You can still dictate; it is written down and goes when the computer is back. "Keep chats on this phone" in the settings, under Chats, switches it off, which deletes them, and "Clear the chats" starts again.
- Share a photo, a file or text from another app to Bunshn and choose a thread: it goes into that thread's draft. Nothing is sent until you send it.
- Live progress: while something sent from this phone is worked on, the lasting notification shows the thread's title, what it does (with a plan its step and a bar), since when, and how many sub-threads and helpers work below it, on Android 16 (from its first update on) also as a chip in the status bar. It stays while the thread's sub-threads work, says when one asks, and goes on with their reports. Another device or an automation that writes to the thread later takes it away. The phone keeps this in memory only: once Android has ended the app, it starts again with what is sent next. A locked phone shows only how many threads work and need you and how many work below them, also if you let Android show all content there.
- Widget: up to three threads that need you or are at work, themselves or through sub-threads, with their plan, round or limit, and a mic to dictate without opening the app, to the orchestrator of the current computer or, if it has none, to a new thread. Its time says how old it is: it is only renewed while the app runs. "Thread titles on the widget" in the settings turns the titles off. It is not for the lock screen. A recording that waits for a computer is kept in memory only: it is lost if Android ends the app.
- Search: every message on all paired computers, typed or spoken. A computer that is away or has another version of Bunshn is named; of it, only titles are searched. A result opens its chat at the message.
- Automations of the computer in use: when each runs next, how its last run went and its runs, run now, switch off, edit, delete, and a new one, typed or spoken. The form says which permissions it works with while you are away.
- Today: how many agents work and need you, what was spent and how long agents waited for you, on all paired computers since midnight. Tap a thread to open it.
- Notifications when a thread asks something or finishes, with all its sub-threads (a sub-thread only when it asks; while a thread above it is open, a sound and vibration instead, as the strip shows it), also while the app is closed (a foreground service keeps the connections). They come from every paired computer. What was asked while the app was not running is announced when it starts; so is again what you had swiped away and not answered. Allow and Deny on them answer without opening the app. Allow is only there for a request of one line that the notification has room to show in full, so rarely with large text, and never for one that writes a whole file, as what it replaces is not shown; the rest is for the app. A locked phone does not answer: from Android 12 on it asks to be unlocked first, before that it says to unlock it and the notification stays. A phone without a PIN, pattern or password is never locked: anyone who holds it can allow from its lock screen.
- An answer in the first second after the app has put up or taken away a notification is not sent, as another one may have moved under the finger. The app does not see the notifications of other apps move.
- A computer has at most 8 notifications up, fewer with many computers. One more says that more threads need you and opens that computer; each of those gets its own as soon as there is room.
- Another app that you gave access to notifications can read what they say, a command too, and can press their buttons. Those that ask something are not sent on to a watch.
- Mic: the phone records up to 10 minutes and shows that it hears you; the cross throws a recording away. The server transcribes (`Request::Transcribe`). The words go to the chat you spoke them in. If the computer cannot write them down yet (no connection, or it is still downloading the speech model), the phone keeps the recording and tries again.
- When something is wrong, one note says what to do: update the phone, update the computer or pair again. The technical reason is on the computer's page in the settings.
- Read aloud: the speaker button beside the mic reads each finished reply of that chat (the server speaks, `Request::Speak`); the switch in the settings is for chats where you did not touch it. A new reply waits for the one that is read ("1 more" goes on to it), sending does not stop it, and while you speak it pauses. It asks before the computer downloads the voice.
- Updates itself from the releases on GitHub: it downloads a new version on Wi-Fi (on mobile data when you tap) and installs it while you are not using the app, or when you tap Install. Android asks once for the permission to install apps. "Update automatically" in the settings turns this off.
- Settings: one screen with all pages. This phone (Appearance: the desktop's themes and palettes, fonts, with agent replies in Noto Serif, and text size; Chats; Notifications; Voice), Projects, Memory and Skills, the computers, and About and updates.

The pairing link holds a code or token: treat it like a password and only use networks you trust (LAN, Tailscale or similar).

The phone and the computer must speak the same version of Bunshn's protocol. This one speaks 40: it needs Bunshn 0.5.0 or later with that protocol. If they differ, the app says which side to update.

## Build for Android

One-time setup: JDK 17 (JDK 26 builds it too), an Android SDK with platform 37.1, build-tools 36.1.0 and an NDK, and

```sh
echo "sdk.dir=/path/to/android/sdk" > android/local.properties
export ANDROID_NDK_HOME=/path/to/android/sdk/ndk/<version> JAVA_HOME=/path/to/jdk
```

Then, in this folder (Git Bash on Windows):

```sh
sh scripts/android.sh release
adb install -r android/app/build/outputs/apk/release/app-arm64-v8a-release.apk   # x86_64 for the emulator
```

The script builds the core for each ABI, writes its Kotlin bindings (`tools/uniffi-bindgen`) and the licences of its crates (`tools/notices`), and runs Gradle. All three outputs are generated, not committed.

## Work on the core

```sh
git config core.hooksPath .githooks   # once, at the repo's root: checks user paths and licences
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Known limits

- Android only so far. For iOS the core has to be built as a `staticlib` (`cargo rustc --crate-type staticlib`); there is no SwiftUI app yet.
- An APK you build yourself is signed with your debug key, so it cannot update a released one.
- The connection service always runs while paired; there is no setting to turn it off.
- The read-aloud voice is fixed.

## More

[Contributing](../CONTRIBUTING.md) · [Getting help](../SUPPORT.md) · [Security](../SECURITY.md) · [Code of conduct](../CODE_OF_CONDUCT.md)

Licence: `MIT OR Apache-2.0`. The licences of what the app contains are in its settings, under Licences.
