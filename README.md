<div align="center">
  <img src="crates/app/assets/icon.png" width="96" alt="AstroDesk icon">
  <h1>AstroDesk</h1>
  <p>Remote desktop for Windows, macOS and Linux with no session time limits and a relay you host yourself.</p>

[![CI](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml/badge.svg)](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/astroplanet04/AstroDesk)](https://github.com/astroplanet04/AstroDesk/releases/latest)
</div>

![AstroDesk controlling a remote PC](docs/images/session.jpg)

AstroDesk lets you see and control another computer running Windows, macOS or Linux, either directly over the local network or from
anywhere through a small relay server. Traffic is encrypted end to end, so the relay cannot read it.
There are no accounts. The interface is in English and Italian.

## Features

- Screen, mouse and keyboard control, including the Windows key, Alt+Tab and Ctrl+Alt+Del
- H.264 video with DXGI capture on Windows, JPEG fallback; multiple monitors and three quality levels
- Direct P2P connection through NAT (QUIC with hole punching), relay as the fallback
- Windows service for unattended access: UAC prompts, lock screen and connecting before login
- The person at the controlled PC accepts or declines each connection made with the one-time password
- Remote audio, chat, shared text clipboard
- File and folder transfer both ways: drop them on the window, or browse the remote disks
- Recent PCs with custom names and optional saved passwords, stored encrypted
- Per-PC permissions for input, clipboard and files, which also apply to a session already open
- Tray icon, live frame rate, bandwidth and latency
- Built-in updates: a banner offers each new release, verified with SHA-256 before installing
- Android app to control your computers from a phone

| Home | Settings |
| --- | --- |
| ![Home page](docs/images/home.jpg) | ![Settings page](docs/images/settings.jpg) |

## Getting started

1. Download AstroDesk from the [latest release](https://github.com/astroplanet04/AstroDesk/releases/latest) on both
   computers. Any combination works, for example a Mac controlling a Windows PC.

   | System | Installer | Without installing |
   | --- | --- | --- |
   | Windows 10 and 11 | `AstroDesk-windows-x86_64-setup.exe` | `AstroDesk-windows-x86_64.exe` |
   | macOS 11 or later | `AstroDesk-macos-universal.dmg` | `AstroDesk-macos-universal.zip` |
   | Linux x86_64 | `AstroDesk-linux-amd64.deb` | `AstroDesk-linux-x86_64.AppImage` or `.tar.gz` |
   | Android 8 or later (viewer only) | `AstroDesk-android-arm64.apk` | |

   Step-by-step instructions, including the first-start warnings, are in [INSTALL.md](docs/INSTALL.md).

2. On the PC you want to control, read the ID and the temporary password.
3. On the other PC, enter the address and the password, then press **Connect**. With the one-time password the person
   at the controlled PC is asked to accept.

**On the same network**, use the IP address of the PC. Allow AstroDesk on private networks if Windows
Firewall asks.

**Over the internet**, use the 9-digit ID. This needs a [relay](docs/RELAY.md), with its address set on both PCs
under **Settings**. When the network allows it the two PCs then switch to a direct P2P link.

**Unattended access** (Windows): set a fixed password and switch on **Service for unattended access** in Settings. The
service keeps AstroDesk reachable at the lock screen, in UAC prompts and before anyone signs in.

The apps are not signed by Microsoft or Apple, so Windows SmartScreen and macOS Gatekeeper show a warning the first
time (see [INSTALL.md](docs/INSTALL.md)). You can check every download against `SHA256SUMS.txt` in the release.

### macOS permissions

To be controlled, a Mac needs two permissions in **System Settings > Privacy & Security**: **Screen Recording** (to show
the screen) and **Accessibility** (for mouse and keyboard). macOS asks for them the first time someone connects; restart
AstroDesk after granting them. Controlling other computers from a Mac needs no permission.

### Linux notes

- Controlling other computers works on X11 and Wayland.
- Being controlled works fully in an **X11** session. On Wayland the screen is shared through the system dialog, but
  most compositors block simulated mouse and keyboard, so choose an "on Xorg" session at login if you need control.
- The build needs glibc 2.39 and PipeWire 1.0 or newer: Ubuntu 24.04, Debian 13, Fedora 40 or later.

## Security

- The password never crosses the network. Both sides prove they know it with SPAKE2, then encrypt everything with
  ChaCha20-Poly1305.
- Five wrong passwords block new attempts for 60 seconds.
- With the one-time password the controlled PC asks before letting anyone in.
- The controlled PC brings its window to the front and shows a red banner with a disconnect button for the whole session.
- P2P reveals each PC's public IP address to the other one. Switch it off in Settings to always go through the relay.
- On Windows the fixed password is stored encrypted with DPAPI. On macOS and Linux it is in a config file only your user can read.

Only control PCs you own or have permission to access. The code has not had an independent security audit. See
[SECURITY.md](SECURITY.md) to report a problem and [ARCHITECTURE.md](docs/ARCHITECTURE.md) for the protocol.

## Limitations

- There is no iOS app: Apple only allows installing apps signed with a paid developer account.
- The Android app can control other computers but cannot be controlled.
- UAC prompts, the lock screen and Ctrl+Alt+Del need the Windows service; macOS and Linux have no equivalent.
- Audio is captured only on Windows hosts. Linux hosts need an ALSA monitor input, macOS hosts are not supported.
- The Windows key cannot be captured when controlling from macOS or Linux. Use the **Actions** menu instead.
- With the Windows service on, files sent to the PC are saved in `C:\Users\Public\Downloads\AstroDesk`.

## Building

You need a stable [Rust](https://rustup.rs) toolchain. On Linux also install the development packages listed in
`.github/workflows/ci.yml`.

```sh
cargo build --release      # target/release/astrodesk.exe and astro-relay.exe
cargo test                 # end-to-end tests: relay, host and viewer on the local PC
```

| Path | Contents |
| --- | --- |
| `crates/app` | Desktop app: capture, input, host, viewer and interface |
| `crates/android` | Android viewer |
| `packaging` | Windows installer, Linux packages and macOS bundle files |
| `crates/protocol` | Messages, handshake and encrypted channel |
| `crates/relay` | Relay server |
| `deploy` | systemd unit for the relay |
| `docs` | Installation, architecture and relay guides |

## License

Copyright © 2026 astroplanet04. All rights reserved. The source is published for viewing only; the official binaries
are free to run. See [LICENSE](LICENSE).
