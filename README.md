# Tern

Native, Rust-only GUI for coding agents (a t3code-style client/server) — no HTML/webview.

```
crates/
  tern-protocol  shared JSON-over-WebSocket message types
  tern-server    tokio WebSocket server; owns agent processes
  tern-desktop   native client (GPUI via gpui-kit)
```

```sh
cargo run -p tern-server
cargo run -p tern-desktop
```

Windows: MSVC toolchain, VS C++ Build Tools + Windows SDK, CMake on PATH.
