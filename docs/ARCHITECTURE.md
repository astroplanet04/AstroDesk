# Architecture

```mermaid
flowchart LR
    V[Viewer] -- "direct, TCP 21118" --> H[Host]
    V -- "TCP 21117" --> R[Relay]
    H -- "TCP 21117" --> R
    V -. "P2P, QUIC over UDP" .- H
```

Every copy of the app is both a host (can be controlled) and a viewer (can control).

## Connecting through the relay

1. The host opens a control connection and sends `HOST <id> <token>`. The relay stores a hash of the token the first
   time, and refuses that ID to anyone with a different token.
2. The viewer sends `CONNECT <id>`. The relay sends `SESSION <sid>` to the host, where `sid` is random and single use.
3. The host opens a second connection with `ACCEPT <sid>` and the relay joins the two sockets.

From here the relay only copies bytes, and the handshake is the same as on a direct connection.

### P2P upgrade

Since 1.4 the relay answers `OK <sid>` and also listens on UDP 21117. Right after the sockets are joined, both sides
send `PUNCH <sid>` from one UDP socket, so the relay learns their public addresses and tells each one the other's.
They then send packets to each other to open the NAT mappings and set up a QUIC connection (quinn, self-signed
certificate: confidentiality still comes from the AstroDesk handshake on top). Each side writes one byte on the relay
TCP with its result; only if both succeeded does the session move to QUIC, otherwise it continues on the relay
connection. The attempt lasts at most 4 seconds. Symmetric NAT on both sides, blocked UDP or mixed IPv4/IPv6 stay on
the relay. The host can switch P2P off (`p2p` in the config), in which case it does not send the `sid`.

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

- **Hello:** both sides send their name, system, version, video codecs and whether they can capture audio.
- **Video:** on Windows the screen is captured with DXGI Desktop Duplication (GDI as the fallback, retried later), on
  macOS and Linux with xcap. If the viewer lists `h264`, frames are encoded with OpenH264 (low-latency camera profile,
  keyframe every 10 seconds or on `RequestKeyframe`, bitrate from the quality level). A still screen gets a few more
  frames to sharpen, then nothing. Otherwise the frame is split into 64-pixel blocks, and changed blocks are merged
  into strips and encoded as JPEG in parallel. The viewer confirms every frame and the host keeps at most two
  unconfirmed, so a slow network lowers the frame rate and does not build up delay.
- **Audio:** WASAPI loopback through cpal, resampled and compressed with IMA ADPCM, sent only after `AudioEnable(true)`.
  The viewer plays it through a small jitter buffer.
- **Approval:** with the temporary password the host sends `Waiting`, asks the local user and sends `Accepted`, or a
  notice and closes. No answer in 60 seconds means no.
- **Chat:** `Chat` messages, at most 4000 characters.
- **Keyboard:** a low-level hook, active only while the session window has focus, sends scan codes. Keys injected by
  AstroDesk are marked so that they are never captured again. The host releases every held key when the session ends.
- **Files:** sent in 64 KB chunks between video frames. The receiver keeps only the file name, never overwrites, and
  deletes incomplete files. Folders are sent as `FileInFolder` entries with a relative path; every part is checked
  (no `..`, no reserved names, at most 64 levels), symlinks are skipped and a folder holds at most 100,000 files.
- **Permissions:** checked on the host for each message.

## Windows service

`astrodesk.exe --install-service` registers an auto-start LocalSystem service and enables the
`SoftwareSASGeneration` policy (the previous value is kept and restored on removal). The service runs in session 0,
which has no screen, so it starts the same exe with `--agent` as SYSTEM in the console session and restarts it when
the session changes or it exits.

The agent is a full host without a window. Before each capture and input step it attaches its thread to the current
input desktop (`OpenInputDesktop`), which is how it reaches the UAC and lock screens. Ctrl+Alt+Del uses `SendSAS`.

The user's window talks to the agent over a named pipe that only SYSTEM and the signed-in user can open, with JSON
lines. It pushes the settings (relay, fixed password, permissions), forwards approvals, chat, disconnect and new
password, and shows the agent's ID and status. While the agent runs, the window's own host stays idle.

## Updates

At start the app asks the GitHub API for the latest release, using `curl` (included in Windows 10+, macOS and Linux).
If it is newer than the running version and the user has not hidden that exact version, a banner appears.

- **Update:** if the program folder is not writable (`.deb`, installation for all users) or it runs as an AppImage, the
  release page opens instead. Otherwise it downloads the asset for the current system and `SHA256SUMS.txt`, and refuses the file if the hash does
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
| `app/src/capture/` | Screen capture (DXGI, GDI, xcap), change detection, JPEG |
| `app/src/video.rs` | H.264 encoder and decoder |
| `app/src/audio.rs` | Audio capture, ADPCM, playback |
| `app/src/p2p.rs` | UDP hole punching and QUIC streams |
| `app/src/service.rs` | Windows service, agent process, named pipe |
| `app/src/agent.rs` | Agent host and the window's link to it |
| `app/src/input/` | Input injection and keyboard hook |
| `app/src/transfer.rs` | File transfer and folder listing |
| `app/src/update.rs` | Update check, download, verification and replacement |
| `app/src/ui/` | Desktop interface, translations in `i18n.rs` |
| `android/` | Android viewer |

## Screenshots

The README images use invented data. `crates/app/examples/screenshots.rs` renders the real interface against a fake host.
