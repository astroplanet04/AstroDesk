# Architecture

```mermaid
flowchart LR
    V[Viewer] -- "direct, TCP 21118" --> H[Host]
    V -- "TCP 21117" --> R[Relay]
    H -- "TCP 21117" --> R
```

Every copy of the app is both a host (can be controlled) and a viewer (can control).

## Connecting through the relay

1. The host opens a control connection and sends `HOST <id> <token>`. The relay stores a hash of the token the first
   time, and refuses that ID to anyone with a different token.
2. The viewer sends `CONNECT <id>`. The relay sends `SESSION <sid>` to the host, where `sid` is random and single use.
3. The host opens a second connection with `ACCEPT <sid>` and the relay joins the two sockets.

From here the relay only copies bytes, and the handshake is the same as on a direct connection.

## Handshake

1. The viewer sends the protocol version and two SPAKE2 messages.
2. The host answers with a status byte (ready, locked, busy, wrong version) and two SPAKE2 messages: one for the
   temporary password, one for the fixed password. An unused slot gets a random password.
3. The viewer sends a confirmation for each slot. The host accepts the one that matches and replies with its own proof.
4. HKDF-SHA256 derives one key per direction.

SPAKE2 allows a single guess per connection, for the relay too, and recorded traffic cannot be used to guess passwords
offline. The attempt is counted before the check, so parallel connections do not get around the lockout.

## Session

Packets are a 4-byte length followed by a bincode message encrypted with ChaCha20-Poly1305. The nonce is a counter, so
altered, repeated or reordered packets are rejected.

- **Video:** the screen is captured with GDI and split into 64-pixel blocks. Changed blocks are merged into strips and
  encoded as JPEG in parallel. The viewer confirms every frame and the host keeps at most two unconfirmed, so a slow
  network lowers the frame rate and does not build up delay.
- **Keyboard:** a low-level hook, active only while the session window has focus, sends scan codes. Keys injected by
  AstroDesk are marked so that they are never captured again. The host releases every held key when the session ends.
- **Files:** sent in 64 KB chunks between video frames. The receiver keeps only the file name, never overwrites, and
  deletes incomplete files.
- **Permissions:** checked on the host for each message.

## Updates

At start the app asks the GitHub API for the latest release, using `curl` (included in Windows 10+, macOS and Linux).
If it is newer than the running version and the user has not hidden that exact version, a banner appears.

- **Update:** downloads the asset for the current system and `SHA256SUMS.txt`, and refuses the file if the hash does
  not match. The running program is renamed to `.old` (allowed even while it runs), the new one takes its place, and it
  is started with `--after-update`, which waits for the old process to release the single-instance lock. The `.old`
  file is deleted at the next start. On macOS the whole `AstroDesk.app` is replaced; on Linux the binary from the archive.
- **No:** hides the banner until the next start.
- **No with the box ticked:** saves the version in `hide_update` in the config. A later release does not match, so the
  banner returns and the saved value is cleared.

`ASTRODESK_UPDATE_URL` points the check at another server (used by the tests) and `ASTRODESK_NO_UPDATE` disables it.

## Source map

| File | Role |
| --- | --- |
| `protocol/src/lib.rs` | Messages, handshake, encrypted channel |
| `relay/src/lib.rs` | IDs, sessions and forwarding |
| `app/src/host.rs` | Listening, authentication, controlled side of a session |
| `app/src/viewer.rs` | Connecting, decoding, controlling side of a session |
| `app/src/capture.rs` | Screen capture, change detection, JPEG |
| `app/src/input.rs` | Input injection and keyboard hook |
| `app/src/transfer.rs` | File transfer and folder listing |
| `app/src/update.rs` | Update check, download, verification and replacement |
| `app/src/ui/` | Interface |

## Screenshots

The README images use invented data. `crates/app/examples/screenshots.rs` renders the real interface against a fake host.
