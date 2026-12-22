# Plan

Android first. No webview. A Rust core with native screens (Kotlin and Compose on Android) over UniFFI; the first version drew its UI with Makepad, which could not do notifications, deep links or a good keyboard. Version 1 is a companion, not a second desktop.

## Shape

```
 phone (Bunshn/mobile)                          your machine (Bunshn/bunshn)
┌──────────────────────────┐                   ┌──────────────────────────┐
│ Kotlin + Compose screens │                   │ bunshn-server            │
│   ▲ UniFFI               │   QUIC, pinned    │   --addr 0.0.0.0:7878    │
│ Rust core (smol)         │◀──cert + token───▶│ agents, SQLite, events   │
│   bunshn-client          │  LAN / Tailscale  │ bunshn-dictate (speech)  │
│   bunshn-protocol        │                   │                          │
└──────────────────────────┘                   └──────────────────────────┘
        git dependency on a Bunshn/bunshn commit
```

The phone is one more thin client. The server holds all state, unsent text included. `bunshn-client` (`connect`, `Saved`, the `smol` feature) and `bunshn-protocol` are used as they are, through a git dependency pinned to a commit of `Bunshn/bunshn`.

## Version 1 scope

In: pair with a server, list projects and threads, read the timeline, send prompts by text or voice, stop a turn, allow or deny approvals, start a new thread.

Out: diffs, files, terminal, git actions, notifications, iOS, QR scanning.

## Status

Native rewrite built (December 2026): pairing by link, thread list, chat with markdown and diagrams, send and notifications checked on an Android emulator against a real server; camera scan, mic and read aloud not yet checked. The Makepad MVP before it was checked on Windows and on an Android emulator against a real server: pairing, live thread list, timeline, send, approvals, on-screen keyboard; transcription and speech checked on the server; read aloud checked on Windows only. Not yet run on a real phone.

Left: A0 desktop setting to listen beyond loopback, A1 CI and probe/Trust screen, A3 collapsible tool rows, A5 (light theme, signed APK on Releases), optional polish of dictated text.

## Steps

| # | Step | Done when |
|---|---|---|
| S0 | Spike (throwaway, 1–2 days) | See "Spike pass marks" |
| A0 | Prep in `Bunshn/bunshn` | See "Changes in the main repo" |
| A1 | Repo and pairing | CI builds an APK; brand theme; paste link → probe → show fingerprint → Trust |
| A2 | Threads | Projects and threads with live status; reconnect replays with `Hello { last_seq }` |
| A3 | Timeline | Messages, streaming text, markdown, tool calls as collapsed rows |
| A4 | Act | Send, stop, allow or deny approvals, new thread, mic button |
| A5 | Ship | Light and dark themes, back gesture, resume after sleep, signed APK on GitHub Releases |

## Spike pass marks

An APK on a real phone must:

- connect to a real `bunshn-server` over QUIC and list threads;
- take typing, autocorrect and paste in a composer that the soft keyboard does not cover;
- scroll a 500-message thread with streaming markdown smoothly;
- record 16 kHz mono audio from the mic (`RECORD_AUDIO`);
- stay under about 150 MB of RAM with a long timeline open.

If the keyboard, scrolling or mic fails: Kotlin Compose over a Rust core (UniFFI). Steps A2–A5 stay the same.

## Changes in the main repo (A0)

All protocol changes are append-only.

- `bunshn-client` builds for `aarch64-linux-android`.
- `bunshn-server pair` prints a one-line link: `bunshn://pair?addr=…&fp=…&token=…`.
- The desktop can start its owned server listening beyond loopback (a setting, off by default, that says what it exposes).
- `Request::Transcribe { audio }`, answered with `Response::Text`. The server gains the `bunshn-dictate` dependency, loads the model on demand and unloads it after 5 minutes idle. An optional instruction runs the existing `PolishText` step in the same request.

## Voice

Tap the mic to record and tap again to finish. The words are sent, or put in the text box if "Send dictation at once" is off.

```
phone mic ──16 kHz PCM──▶ bunshn-server ──bunshn-dictate──▶ text ──▶ composer
              (QUIC)        └─ optional polish (Clean up, Agent prompt…)
```

- The phone only records. Speech to text and polishing run on the server, which already has the model and the harnesses.
- A recording stops itself after 10 minutes. The server takes clips of up to a minute, so the core cuts a longer recording at quiet moments.
- The keyboard's own mic keeps working as a fallback.

## Decisions

- **Pairing by link.** The app takes the pairing link by paste. No camera code in version 1.
- **No relay server.** The phone reaches the machine directly: same Wi-Fi or Tailscale. Tailscale is the recommended way, as it keeps port 7878 off the open network.
- **No notifications in version 1.** Android drops the connection in the background, and push needs FCM plus a relay. The app catches up by replay when opened.
- **Token storage.** App-private storage in version 1; Android Keystore before a public release.

## Risks

- **Listening on `0.0.0.0`.** Anyone on the network can reach the port. The pinned certificate and the token still guard it.
- **Makepad text input.** The main unknown; the spike comes first because of it.
- **Version skew.** An old app against a new server works while changes stay append-only. A `PROTOCOL_VERSION` bump needs a clear "update the app" screen.
- **Server RAM.** About 790 MB while the speech model is loaded. A server on an ARM machine transcribes on the slow scalar path.
