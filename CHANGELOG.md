# Changelog

## 1.5.0 - 2026-12-25

### Added
- **Connect by ID without a relay:** the controlled PC announces itself on the public BitTorrent DHT under a hash of
  its ID, the viewer looks it up and leaves its address in an inbox the host polls, then both punch through NAT and
  connect with QUIC. PCs on the same network find each other by broadcast, and UPnP opens the port when the router
  allows it. The relay becomes optional and is tried first when set
- **Invite codes:** for networks where discovery is not enough, the controlled PC shows an `AD1-…` code; the viewer
  pastes it and gets an `AR1-…` reply code to send back
- **Symmetric NAT (mobile networks, hotspots):** the side with the hard NAT opens 64 sockets while the other probes
  random ports in the observed range, as in Tailscale's "birthday" technique. Marker ports filter out the fake
  addresses some DHT nodes return

### Changed
- The relay is optional. Settings, the home page and the Android app no longer ask for it to use an ID
- Connecting by ID waits up to 60 seconds, invite codes up to 2 minutes, with a Cancel button

## 1.4.0 - 2026-12-25

### Added
- **Access prompt:** with the one-time password the person at the controlled PC must accept each connection
  (Accept/Decline, declined after 60 seconds). The fixed password still connects right away. Can be switched off
- **H.264 video** with OpenH264 and **DXGI capture** on Windows: about 5 ms per 1080p frame instead of 33 ms with GDI.
  JPEG stays as the fallback for older versions and screens above 4K
- **Windows service** for unattended access: UAC prompts, the lock screen, Ctrl+Alt+Del and connections before login.
  Switch it on in Settings (asks for administrator)
- **P2P connections:** through the relay the two PCs try a direct QUIC link with UDP hole punching, and fall back to
  the relay when NAT does not allow it. The toolbar shows `P2P` or `TCP`. Can be switched off for privacy
- **Remote audio** (Windows hosts): ADPCM-compressed sound of the controlled PC, toggled from the toolbar
- **Chat** in both directions during a session
- **Folder transfer:** drop a folder to send it, or download a whole remote folder from the file browser
- **Saved passwords** for recent PCs, encrypted (DPAPI on Windows), with a "forget" button
- **Tray icon:** closing the window keeps AstroDesk reachable in the notification area (Windows and macOS)
- **English interface**, chosen from the system language or in Settings
- **Installers:** Windows setup (Inno Setup), macOS `.dmg`, Linux `.deb` and AppImage
- **Android viewer** (`.apk`, signed with a debug key: install it manually)

### Changed
- Protocol 3: both PCs need 1.4. Older viewers get a "wrong version" message
- The relay answers `OK <sid>` so the two sides can attempt P2P; 1.3 hosts still work with a 1.4 relay
- The in-app update opens the release page when it cannot replace itself (`.deb`, AppImage, install for all users)

## 1.3.0 - 2026-12-24

### Added
- Update banner: when a new release is out, AstroDesk asks whether to update. Accepting downloads the file for your
  system, checks its SHA-256 against the release and restarts the new version
- Saying no shows the banner again at the next start, unless "Spunta se non vuoi vedere più questo banner" is ticked.
  The tick only applies to that version: the next release brings the banner back

## 1.2.0 - 2026-12-24

### Added
- Linux and macOS: every system can control, and be controlled by, every other one
- Releases for Windows, Linux (x86_64) and macOS (universal: Apple Silicon and Intel), plus the relay for all three
- On macOS the Cmd key acts as Ctrl on the remote PC, so Cmd+C and Cmd+V work as expected

### Changed
- Compatible with 1.1: the protocol did not change

## 1.1.0 - 2026-12-24

First public release.

### Added
- New interface with recent PCs, a settings page and an application icon
- Remote file browser and downloads from the controlled PC
- Permissions for input, clipboard and files
- Shortcut menu, auto-hiding toolbar in full screen, and connection statistics
- Several files can be dropped at once
- Connection limit per IP address on the relay

### Changed
- The fixed password is stored encrypted with DPAPI. Settings from 1.0 are converted automatically
- Direct connections can be switched on and off without a restart
- Opening AstroDesk twice brings the existing window to the front
- The protocol is not compatible with 1.0, so both PCs need 1.1
