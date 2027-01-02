<p align="center">
  <a href="https://bunshn.dev"><img src="./crates/bunshn-desktop/assets/icon/bunshn-256.png" alt="Bunshn" width="140"></a><br />
  Bunshn - the desktop app for your coding agents.<br />
  <a href="https://bunshn.dev/docs/">View the docs at our website.</a>
</p>

---

Start threads with Claude Code, Codex, OpenCode, Grok Build or Antigravity, watch them work, approve what they do, and review every change, on your machine
or on another one over the network. There is an [Android app](mobile/README.md) as a companion.

Bunshn is written entirely in Rust with a native GPU-drawn UI. It starts fast and stays light on memory and CPU.

## What it does

- **Every agent in one place:** Claude Code, Codex, OpenCode, Grok Build and Antigravity side by side, with
  streamed replies, tool calls, approvals, stop and resume. Switch harness or model mid-thread.
- **Review every change:** a checkpoint per turn, unified or split diffs, revert a file or
  rewind a whole thread.
- **Git built in:** a worktree per thread, commit with a generated message, push, open a pull
  request.
- **Threads that work together:** sub-threads as tabs, and forks; agents can start, message and wait
  on other threads and set up automations.
- **You stay in control:** "Always allow" for a thread, a project or everywhere, taken back in one
  list; many tool calls in one script (Claude Code), each step still asked about.
- **Understands your code:** syntax highlighting, language-server diagnostics and hover, a code
  map and symbol search, all also available to agents.
- **Tools beside the chat:** changes, files, terminal, sub-threads, scratchpad and a preview of your
  own app, in groups and tabs you arrange.
- **A panel for the chat:** plan, context, usage, pull request and cards that agents add, which can
  keep themselves up to date.
- **Rich chat:** Markdown, Mermaid diagrams, SVG and HTML previews, images.
- **Observability:** every agent's activity, cost and waits on one timeline, down to a single step.
- **Automations:** prompts that run on a schedule or when a thread finishes, on a page of their own.
- **Remote machines:** pair another machine over QUIC, or reach it over SSH.
- **Dictation:** local speech to text, optionally tidied into a prompt.

New to Bunshn? Read the [user guide](docs/USER_GUIDE.md).

## Install

For Windows 11 on a 64-bit Intel or AMD processor. Windows 10 (version 1903 or later) should work
too, but is not tested.

1. Install [git](https://git-scm.com/install/windows) and at least one agent, and sign in to it:
   [Claude Code](https://code.claude.com/docs/en/setup),
   [Codex](https://learn.chatgpt.com/docs/codex/cli), [OpenCode](https://opencode.ai/docs/),
   [Grok Build](https://docs.grok.com/build/overview) or
   [Antigravity](https://antigravity.google/docs/getting-started?tab=cli).
2. Install Bunshn, in PowerShell:

   ```powershell
   irm https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.ps1 | iex
   ```

   Or download and run `bunshn-<version>-windows-x86_64-setup.exe` from the
   [latest release](https://github.com/Bunshn/bunshn/releases/latest). It installs for your user
   only, without admin rights. Bunshn is not signed for Windows yet, so for a downloaded installer
   Windows says "Windows protected your PC": choose **More info**, then **Run anyway**.
3. Start Bunshn from the Start menu.

**Coming from 0.4.0:** it does not update itself. First quit Bunshn from its tray icon, then install as
above. Your threads, settings and pairings are kept. Update your other computers and phones too: they
cannot connect until all have the new version.

Without installing: unpack the zip of the release and start `bunshn-desktop.exe` in the folder
(Windows warns the same way).

The script installs only what Bunshn's release key has signed; it checks that with `ssh-keygen`,
which comes with Windows and with Git. It stops if Bunshn is running, or if a newer version is
installed. For the newest test build, one version, or to uninstall, give it `-Dev`, `-Version 0.5.0`
or `-Uninstall`:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/Bunshn/bunshn/dev/scripts/install.ps1))) -Dev
```

In cmd, run `powershell -c "irm https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.ps1 | iex"`.
The script works for releases with a file `bunshn-<version>-update.txt.sig`, the installer from the
first release that has it; older releases have only the archives.

Where Smart App Control is on (Settings › Windows Security › App & browser control), Windows
blocks every unsigned program it does not know, so Bunshn cannot run there yet.

Bunshn updates itself, from the first build with a signing key on
([how](docs/USER_GUIDE.md#updates)). By hand: quit Bunshn and run the script again, or run the new
installer, which closes a running Bunshn first. With the zip, quit Bunshn from its tray icon and
unpack the new one. To remove an installed Bunshn, use
Settings › Apps. Your threads and settings are kept; they are in `%APPDATA%\bunshn`.

### Linux

For 64-bit Intel or AMD, on Ubuntu 22.04 or another system with glibc 2.35 or newer, and a Vulkan
driver. This build is new: it passes the automatic tests, but has not been tried by hand yet; see
[Platforms](#platforms) for what is missing. Install git and an agent as above, then Bunshn, without
root, on any distribution:

```sh
curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/main/scripts/install.sh | sh
```

Run it again to update by hand. It checks the signature as on Windows (`ssh-keygen` is in the package
`openssh-client`), and names the package of a library that the window needs and your system lacks.
Its options are `--dev`, `--version 0.5.0` and `--uninstall`:

```sh
curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/dev/scripts/install.sh | sh -s -- --dev
```

On Debian and Ubuntu you can
instead install the `.deb` of the latest release: `sudo apt install ./bunshn-<version>-linux-x86_64.deb`.
Or unpack the `.tar.gz` and start `bunshn-desktop` in the folder. Your threads and settings are kept
in `~/.local/share/bunshn` whichever you use. The script and the `.deb` work from the first release
that has the installers.

The server needs the C++ library `libstdc++` (package `libstdc++6`). The `.deb` brings it in; the
script does not check for it, and a bare server system may lack it.

### macOS

For Apple Silicon (M1 or later) with macOS 12 or later. There are only **test builds** so far. They pass
the automatic tests on GitHub's Macs, but have not been tried by hand yet; see [Platforms](#platforms)
for what is missing. Install git and an agent as above, then Bunshn, in Terminal and without a password:

```sh
curl -fsSL https://raw.githubusercontent.com/Bunshn/bunshn/dev/scripts/install.sh | sh -s -- --dev
```

It checks the signature as on Windows and puts Bunshn in the Applications folder of your home. Quit
Bunshn and run it again to update by hand; `--version` and `--uninstall` work as on Linux.

Or from the browser. Bunshn is not signed with an Apple certificate, so macOS stops it once:

1. Download `bunshn-<version>-macos-aarch64.zip` of the newest test build from the
   [releases](https://github.com/Bunshn/bunshn/releases) and open it. In Finder, drag **Bunshn** to
   Applications **before you open it**: from Downloads it cannot update itself.
2. Open it. macOS says that it cannot verify the app. Choose **Done**, not Move to Trash.
3. Open **System Settings > Privacy & Security** and scroll down to **Security**.
4. Choose **Open Anyway**. The button is there for about an hour after step 2.
5. Confirm with your password.

After an update macOS may ask again for what you had allowed ([why](docs/USER_GUIDE.md#macos)). Your
threads and settings are in `~/Library/Application Support/bunshn`.

### Check a download

GitHub builds each file from this repository. To check yours, run
`gh attestation verify FILE -R Bunshn/bunshn`.

## Platforms

Windows comes first. Linux is built and tested too. There, dictation needs PipeWire's,
PulseAudio's or ALSA's own programs, HTML snapshots need Chrome, Chromium, Edge or Brave, and the
tray icon needs X11. On macOS there are test builds only, and dictation, HTML snapshots and the Preview
tab and the tray icon are missing.

## Build

1. Install [Rust](https://rustup.rs) (the pinned toolchain installs itself) and, on Windows,
   the Visual Studio C++ Build Tools with the Windows SDK, plus CMake.
2. `cargo build --release`
3. Run `target/release/bunshn-desktop`. It starts `bunshn-server` from the same folder when none
   is running. You need the agent CLIs you want to use (`claude`, `codex`, `opencode`, `grok`, `agy`)
   and `git` on `PATH`.

Or hand it to a coding agent:

> Build and run Bunshn from this repository. Follow docs/DEVELOPING.md: install any missing
> prerequisites, run `cargo build --release`, then start `target/release/bunshn-desktop`, and
> tell me which agent CLIs it found.

## More

[User guide](docs/USER_GUIDE.md) · [Design](docs/spec/README.md) · [Developing](docs/DEVELOPING.md) · [Wire protocol](docs/PROTOCOL.md) · [Contributing](CONTRIBUTING.md) · [Help](SUPPORT.md) · [About and acknowledgements](docs/ABOUT.md) ·
[Security](SECURITY.md)

Licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
