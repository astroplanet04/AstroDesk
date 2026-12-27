<div align="center">
  <img src="crates/app/assets/icon.png" width="112" alt="AstroDesk icon">
  <h1>AstroDesk</h1>
  <p><strong>Fast, private remote desktop. No accounts, no session limits, no server required.</strong></p>
  <p>Control your Windows, macOS and Linux computers from anywhere with a 9-digit ID, or from your phone.<br>
  The two PCs connect directly, encrypted end to end.</p>

[![CI](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml/badge.svg)](https://github.com/astroplanet04/AstroDesk/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/astroplanet04/AstroDesk?color=ffb224)](https://github.com/astroplanet04/AstroDesk/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/astroplanet04/AstroDesk/total?color=4cc38a)](https://github.com/astroplanet04/AstroDesk/releases)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android-3b4252)
![Written in Rust](https://img.shields.io/badge/written%20in-Rust-b7410e)

**[Download](https://github.com/astroplanet04/AstroDesk/releases/latest)** ·
[Install guide](docs/INSTALL.md) ·
[How it works](docs/ARCHITECTURE.md) ·
[Self-hosted relay](docs/RELAY.md) ·
[Changelog](CHANGELOG.md)

</div>

![AstroDesk controlling a remote PC, with the remote file search open](docs/images/search.jpg)

## Why AstroDesk

|     |     |
| --- | --- |
| 🔗 **Direct, with no server** | The PCs find each other on the public BitTorrent DHT and connect through their routers. Nothing to sign up for, nothing to host. A relay of your own is optional. |
| 🔒 **Private by design** | SPAKE2 proves the password without ever sending it, then ChaCha20-Poly1305 encrypts everything. Not even a relay can read the session. |
| 🎮 **Smooth on slow lines** | H.264 at up to 60 fps, encoded on the graphics card on Windows. The bitrate and resolution follow what the line really carries, so a DSL or FWA line gets a sharp, smaller picture instead of lag. Game mouse with raw relative movement. |
| 🟢 **Always-on access** | Choose **Always allow** once: that device can reconnect at any time without anyone accepting. AstroDesk starts with the system and waits in the background. |
| 📁 **Files, with search** | Drag and drop both ways, browse the remote disks, and search every subfolder of the remote PC by name. |
| 💻 **Every desktop, plus Android** | Any combination works: a Mac controlling a Windows PC, a phone controlling a Linux box. English and Italian interface. |

## Features

**Control and video**
- Screen, mouse and keyboard, including the Windows key, Alt+Tab and Ctrl+Alt+Del
- H.264 at up to 60 fps with DXGI capture on Windows and a JPEG fallback; multiple monitors, three quality levels
- Flow control modelled on WebRTC: no queue builds up on the line, so latency stays close to the network ping
- Game mouse: the pointer is captured and raw movement is sent as relative input. Ctrl+Alt+Shift+M captures or releases it
- Live frame rate, bandwidth, resolution and latency in the toolbar

**Connecting**
- 9-digit ID with no server: discovery on the BitTorrent DHT and the local network, UPnP, QUIC with hole punching
- IP address on the local network
- Two-way invite codes for networks where discovery is not enough
- Optional self-hosted relay as the last resort

**Unattended and always-on**
- Always-on access per device: no confirmation, revocable at any moment from Settings
- Starts hidden with the system and keeps running in the tray when you close the window
- Windows service for the lock screen, UAC prompts and connecting before anyone signs in
- Fixed password for unattended access; the one-time password asks the person at the PC every time

**Files and everyday use**
- File and folder transfer in both directions: drop them on the window or browse the remote disks
- Remote file search: type to filter the open folder, press Enter to search all subfolders on the remote PC
- Remote audio, chat and shared text clipboard
- Recent PCs with custom names and saved passwords, stored encrypted
- Per-PC permissions for input, clipboard and files, applied even to a session already open
- Built-in updates, verified with SHA-256 before installing

| Home | Settings |
| --- | --- |
| ![Home page with ID, temporary password and recent PCs](docs/images/home.jpg) | ![Settings page](docs/images/settings.jpg) |

## Getting started

**1. Install AstroDesk on both computers** from the [latest release](https://github.com/astroplanet04/AstroDesk/releases/latest).

| System | Installer | Without installing |
| --- | --- | --- |
| Windows 10 and 11 | `AstroDesk-windows-x86_64-setup.exe` | `AstroDesk-windows-x86_64.exe` |
| macOS 11 or later | `AstroDesk-macos-universal.dmg` | `AstroDesk-macos-universal.zip` |
| Linux x86_64 | `AstroDesk-linux-amd64.deb` | `AstroDesk-linux-x86_64.AppImage` or `.tar.gz` |
| Android 8 or later (viewer only) | `AstroDesk-android-arm64.apk` | |

The apps are not signed by Microsoft or Apple, so SmartScreen and Gatekeeper warn the first time.
[INSTALL.md](docs/INSTALL.md) shows how to get past them, and every download can be checked against
`SHA256SUMS.txt` in the release.

**2. On the PC you want to control**, read its ID and temporary password on the home page.

**3. On the other PC**, enter the ID and the password and press **Connect**. The person at the controlled PC is asked
to accept.

### How the PCs reach each other

- **Same network:** use the PC's IP address. Allow AstroDesk on private networks if Windows Firewall asks.
- **Over the internet:** use the 9-digit ID. The controlled PC announces itself on the BitTorrent DHT under a hash of
  its ID, the other PC looks it up, and the two open a direct link through their routers (UDP hole punching, plus
  UPnP when the router allows it). The first connection takes a few seconds.
- **Strict networks**, typically when *both* PCs are behind carrier-grade NAT (many mobile networks): open
  **Invite code** on the controlled PC and paste it in the address field of the other one. If it does not connect
  within a few seconds, send back the **reply code** it shows.
- **When nothing direct works**, a [relay](docs/RELAY.md) set under **Settings** on both PCs still connects them. It
  only forwards encrypted bytes.

### Always-on access

For your own computers, or someone you help often:

1. Connect once with the temporary password.
2. On the controlled PC, choose **Always allow** in the request, or **Always allow** in the red banner during a session.
3. From then on, that device reconnects from **Recent** with one click, at any time, without anyone accepting.

The controlled PC gives that device its own random key, stored encrypted on both sides; the temporary password still
changes after every session. AstroDesk switches on **Start with the system** and **Keep running in the notification
area**, so it starts hidden and keeps waiting when you close the window. Every trusted device is listed under
**Settings > Always-on access**, where **Revoke** removes it and ends its session if it is connected. To also reach a
Windows PC at the lock screen and before sign-in, switch on the service as well.

### Finding remote files

Open **Files** during a session. Typing in the search box filters the open folder at once; press **Enter** (or the
magnifier) to search the folder and every subfolder on the remote PC. Each result shows its folder: folders open
with a click, files download like any other. Several words must all appear in the name, and `*` and `?` work as in
File Explorer, for example `*.pdf` or `invoice 2026`.

<details>
<summary><strong>macOS permissions</strong></summary>

To be controlled, a Mac needs two permissions in **System Settings > Privacy & Security**: **Screen Recording** (to
show the screen) and **Accessibility** (for mouse and keyboard). macOS asks for them the first time someone connects;
restart AstroDesk after granting them. Controlling other computers from a Mac needs no permission.
</details>

<details>
<summary><strong>Linux notes</strong></summary>

- Controlling other computers works on X11 and Wayland.
- Being controlled works fully in an **X11** session. On Wayland the screen is shared through the system dialog, but
  most compositors block simulated mouse and keyboard, so choose an "on Xorg" session at login if you need control.
- There is no tray icon on Linux: with trusted devices, closing the window minimizes AstroDesk instead of quitting.
- The build needs glibc 2.39 and PipeWire 1.0 or newer: Ubuntu 24.04, Debian 13, Fedora 40 or later.
</details>

## Security

- **The password never crosses the network.** Both sides prove they know it with SPAKE2, then encrypt everything with
  ChaCha20-Poly1305. A relay sees only encrypted bytes and cannot test passwords offline.
- **Five wrong passwords** block new attempts for 60 seconds.
- **You stay in charge.** With the one-time password the controlled PC asks before letting anyone in, and for the whole
  session it shows its window with a red banner and a **Disconnect** button.
- **Always-on keys are per device**, about 230 bits long, and can be revoked at any time. The handshake reveals only
  the device's random identifier, never the key.
- **Secrets are stored encrypted:** fixed password, saved passwords and always-on keys use DPAPI on Windows; on macOS
  and Linux they are in a config file only your user can read.
- **P2P reveals each PC's public IP** to the other one, and anyone who knows a PC's ID can look up its public IP on the
  DHT. Switch P2P off in Settings to hide it; the ID then works only through a relay.

Only control PCs you own or have permission to access. The code has not had an independent security audit. See
[SECURITY.md](SECURITY.md) to report a problem and [ARCHITECTURE.md](docs/ARCHITECTURE.md) for the protocol.

## Limitations

- Video is encoded on the graphics card only on Windows. On macOS and Linux, and on Windows PCs without a hardware
  H.264 encoder, it is encoded on the CPU (OpenH264): 1080p at 60 fps needs a recent 4-core processor, and slower PCs
  get a lower resolution.
- There is no iOS app: Apple only allows installing apps signed with a paid developer account.
- The Android app can control other computers but cannot be controlled.
- UAC prompts, the lock screen and Ctrl+Alt+Del need the Windows service; macOS and Linux have no equivalent.
- Audio is captured only on Windows hosts. Linux hosts need an ALSA monitor input, macOS hosts are not supported.
- The Windows key cannot be captured when controlling from macOS or Linux. Use the **Actions** menu instead.
- With the Windows service on, files sent to the PC are saved in `C:\Users\Public\Downloads\AstroDesk`.
- Remote search stops after 10,000 results or 10 minutes, and skips the Recycle Bin and `System Volume Information`.

## Building from source

You need a stable [Rust](https://rustup.rs) toolchain. On Linux also install the development packages listed in
`.github/workflows/ci.yml`.

```sh
cargo build --release      # target/release/astrodesk(.exe) and astro-relay(.exe)
cargo test                 # includes end-to-end tests: relay, host and viewer on this PC
```

| Path | Contents |
| --- | --- |
| `crates/app` | Desktop app: capture, input, video, host, viewer and interface |
| `crates/protocol` | Messages, handshake and encrypted channel |
| `crates/relay` | Optional relay server |
| `crates/android` | Android viewer |
| `packaging` | Windows installer, Linux packages and macOS bundle files |
| `deploy` | systemd unit for the relay |
| `docs` | [Installation](docs/INSTALL.md), [architecture](docs/ARCHITECTURE.md) and [relay](docs/RELAY.md) guides |

## License

Copyright © 2026 astroplanet04. All rights reserved. The source is published for viewing only; the official binaries
are free to run. See [LICENSE](LICENSE).
