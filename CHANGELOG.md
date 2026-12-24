# Changelog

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
