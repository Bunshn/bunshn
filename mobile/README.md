# Bunshn mobile

Phone companion for [Bunshn](https://github.com/Bunshn/bunshn): read your agent threads, send prompts by text or voice, stop turns and answer approvals. Rust only, drawn with [Makepad](https://github.com/makepad/makepad); no webview.

Status: MVP for Android. Plan and what is left: [docs/PLAN.md](docs/PLAN.md).

## What works

- Pair by scanning the QR code that `bunshn-server pair` prints, or by pasting the `bunshn://pair` link (or the contents of `pairing.json`).
- Projects and threads with live status; reconnects by itself and replays missed events.
- Timeline: messages, streaming text, markdown, tool rows.
- Send, Stop, Allow or Deny approvals, New thread.
- Mic: the phone records, the server transcribes (`Request::Transcribe`).
- Read aloud: the speaker button in a chat reads each finished reply (the server speaks with Kokoro, `Request::Speak`; the phone only plays the audio).

## Pair

On the machine that runs your agents:

```sh
bunshn-server --addr 0.0.0.0:7878   # the phone must be able to reach it
bunshn-server pair                  # prints the bunshn://pair link
```

Replace `HOST` in the link with that machine's name or IP and paste it into the app. The link holds the access token: treat it like a password and only use networks you trust (LAN, Tailscale or similar).

## Run on the desktop (quick UI work)

```sh
cargo run
```

## Build for Android

One-time setup:

```sh
rustup toolchain install nightly
rustup target add aarch64-linux-android --toolchain nightly
git clone https://github.com/makepad/makepad && cd makepad
git checkout 071e385f4fd656e9ab9f32aa6f2352ddbb2178a3   # the commit Cargo.toml pins
cargo install --path tools/cargo_makepad
cargo makepad android install-toolchain                  # SDK and NDK into ~/.makepad/android_33_sdk
```

Then:

```sh
sh scripts/android.sh
adb install -r target/makepad-android-apk/bunshn-mobile/apk/bunshn.apk
```

On Windows run the script from Git Bash. If `install-toolchain` leaves the NDK's `toolchains/llvm/prebuilt/windows-x86_64/bin` empty, unpack that folder from `android-ndk-r25c-windows.zip` by hand. `MAKEPAD_ANDROID_SDK` overrides the SDK folder.

## Known limits

- Only `aarch64` (real phones). Makepad at this commit does not build for x86_64 emulators without local patches.
- The APK is signed with cargo-makepad's debug key.
- A hardware keyboard types every character twice (Makepad bug); the on-screen keyboard is fine.
- Makepad is pinned to the last 1.0 commit that builds on Windows; upstream has moved to 2.0.

Licence: `MIT OR Apache-2.0`.
