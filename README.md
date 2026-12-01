# Tern

Native, Rust-only GUI for coding agents (a t3code-style client/server), with no HTML or webview.

```
crates/
  tern-protocol  shared wire types + postcard framing
  tern-client    QUIC client (fingerprint-pinned TLS, token auth)
  tern-server    tokio + quinn QUIC server; SQLite state; owns agent processes
  tern-desktop   native client (GPUI via gpui-kit)
```

Transport is QUIC (`quinn`) carrying length-prefixed `postcard` frames. The server stores state in SQLite and writes `pairing.json` (address, cert SHA-256, token) to its data dir (`%APPDATA%	ern` on Windows); clients pin that certificate.

```sh
cargo run -p tern-server      # --data-dir DIR, --addr HOST:PORT
cargo run -p tern-desktop     # --data-dir DIR
cargo test --workspace
```

Windows: MSVC toolchain, VS C++ Build Tools + Windows SDK, CMake on PATH.
