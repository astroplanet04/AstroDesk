<div align="center">
  <img src="crates/app/assets/icon.png" width="96" alt="AstroDesk icon">
  <h1>AstroDesk</h1>
  <p>Remote desktop for Windows with no session time limits and a relay you host yourself.</p>

[![CI](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml/badge.svg)](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/astroplanet04/AstroDesk)](https://github.com/astroplanet04/AstroDesk/releases/latest)
</div>

![AstroDesk controlling a remote PC](docs/images/session.jpg)

AstroDesk lets you see and control another Windows PC, either directly over the local network or from
anywhere through a small relay server. Traffic is encrypted end to end, so the relay cannot read it.
There are no accounts. The app interface is in Italian.

## Features

- Screen, mouse and keyboard control, including the Windows key and Alt+Tab
- Multiple monitors, three quality levels, full screen with an auto-hiding toolbar
- File transfer both ways: drop files on the window, or browse the remote disks and click to download
- Shared text clipboard
- One-time password that changes after every session, plus an optional fixed password for unattended access
- Per-PC permissions for input, clipboard and files, which also apply to a session already open
- Recent PCs with custom names (passwords are never saved)
- Live frame rate, bandwidth and latency

| Home | Settings |
| --- | --- |
| ![Home page](docs/images/home.jpg) | ![Settings page](docs/images/settings.jpg) |

## Getting started

1. Download `AstroDesk.exe` from the [latest release](https://github.com/astroplanet04/AstroDesk/releases/latest)
   on both PCs and run it. There is nothing to install.
2. On the PC you want to control, read the ID and the temporary password.
3. On the other PC, enter the address and the password, then press **Connetti**.

**On the same network**, use the IP address of the PC. Allow AstroDesk on private networks if Windows
Firewall asks.

**Over the internet**, use the 9-digit ID. This needs a [relay](docs/RELAY.md), with its address set on both PCs
under **Impostazioni**.

The executable is not code-signed, so Windows SmartScreen may show a warning. You can check the download against
`SHA256SUMS.txt` in the release.

## Security

- The password never crosses the network. Both sides prove they know it with SPAKE2, then encrypt everything with
  ChaCha20-Poly1305.
- Five wrong passwords block new attempts for 60 seconds.
- The controlled PC brings its window to the front and shows a red banner with a disconnect button for the whole session.
- The fixed password is stored encrypted with Windows DPAPI.

Only control PCs you own or have permission to access. The code has not had an independent security audit. See
[SECURITY.md](SECURITY.md) to report a problem and [ARCHITECTURE.md](docs/ARCHITECTURE.md) for the protocol.

## Limitations

- The app runs on Windows 10 and 11 only. The relay also runs on Linux.
- UAC prompts and the lock screen cannot be seen or controlled, because that requires a system service.
- There is no audio, and Ctrl+Alt+Del cannot be sent.

## Building

You need a stable [Rust](https://rustup.rs) toolchain.

```sh
cargo build --release      # target/release/astrodesk.exe and astro-relay.exe
cargo test                 # end-to-end tests: relay, host and viewer on the local PC
```

| Path | Contents |
| --- | --- |
| `crates/app` | Windows app: capture, input, host, viewer and interface |
| `crates/protocol` | Messages, handshake and encrypted channel |
| `crates/relay` | Relay server |
| `deploy` | systemd unit for the relay |
| `docs` | Architecture and relay guide |

## License

Copyright © 2026 astroplanet04. All rights reserved. The source is published for viewing only; the official binaries
are free to run. See [LICENSE](LICENSE).
