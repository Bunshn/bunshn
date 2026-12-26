# Plan

Android first. No webview. A Rust core with native screens (Kotlin and Compose on Android) over UniFFI; the first version drew its UI with Makepad, which could not do notifications, deep links or a good keyboard. The phone is a companion, not a second desktop.

## Shape

```
 phone (mobile/)                                your machine (crates/)
┌──────────────────────────┐                   ┌──────────────────────────┐
│ Kotlin + Compose screens │                   │ bunshn-server            │
│   ▲ UniFFI               │   QUIC, pinned    │   --addr 0.0.0.0:7878    │
│ Rust core (smol)         │◀──cert + token───▶│ agents, SQLite, events   │
│   bunshn-client          │  LAN / Tailscale  │ bunshn-dictate (speech)  │
│   bunshn-protocol        │                   │                          │
└──────────────────────────┘                   └──────────────────────────┘
          path dependencies on the crates beside it
```

The phone is one more thin client. The server holds all state, unsent text included. `bunshn-client` (`connect`, `Saved`, the `smol` feature) and `bunshn-protocol` are used as they are, as path dependencies on `crates/`.

## Scope

In: what the README lists under "What works".

Out: undoing changes, a file browser (a file that a reply points to opens), terminal, git actions, the scratchpad, the settings of shared tools.

## Status

December 2026: the look and the words are those of the desktop. The screens are checked on an Android emulator against a real server with a stand-in agent.

Not checked: a real phone, scanning the QR code with a camera, a real voice in the microphone, read aloud.

## Left

- Run it on a real phone.
- iOS: SwiftUI screens over the same core.

## Voice

Tap the mic to record and tap again to finish. The words are sent, or put in the text box if "Send dictation at once" is off or there is text already.

```
phone mic ──16 kHz PCM──▶ bunshn-server ──bunshn-dictate──▶ text ──▶ composer
              (QUIC)        └─ optional polish (Clean up, Agent prompt…)
```

- The phone only records. Speech to text and polishing run on the server, which already has the model and the harnesses.
- A recording stops itself after 10 minutes. The server takes clips of up to a minute, so the core cuts a longer recording at quiet moments.
- A recording is never lost to an error: the phone keeps it and tries again until it works or the user throws it away.
- The keyboard's own mic keeps working as a fallback.

## Decisions

- **No relay server.** The phone reaches the machine directly: same Wi-Fi or Tailscale. Tailscale is the recommended way, as it keeps port 7878 off the open network.
- **Notifications without push.** Push needs Google's service and a relay. A foreground service keeps a connection to each paired computer instead, at the price of a lasting notification. Each computer beside the one in use costs a connection, a packet about every 15 seconds each way and what its agents stream; one that does not answer is tried at most every 10 minutes once it has been away for long.
- **A computer is not trusted with the phone.** All of them are connected at once, so each has a limit: what is kept of its asks and how many notifications it may have up (`watch.rs`). Each ask has its own notification, so that no answer goes to another one than was read.
- **Token storage.** App-private storage, left out of backups. Android Keystore later: it helps only on a rooted or compromised phone.

## Risks

- **Listening on `0.0.0.0`.** Anyone on the network can reach the port. The pinned certificate and the token still guard it.
- **Version skew.** An old app against a new server works while changes stay append-only. After a new `PROTOCOL_VERSION` the phone says which side to update.
- **Server RAM.** About 790 MB while the speech model is loaded. A server on an ARM machine transcribes on the slow scalar path.
