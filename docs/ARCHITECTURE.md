# Architecture

```mermaid
flowchart LR
    V[Viewer] -- "direct, TCP 21118" --> H[Host]
    V -. "P2P, QUIC over UDP 21118" .- H
    V -. "lookup + inbox" .-> D[(BitTorrent DHT)]
    H -. "announce + inbox poll" .-> D
    V -- "optional, TCP 21117" --> R[Relay]
    H -- "optional, TCP 21117" --> R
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

## Connecting without a relay

Since 1.5 a PC can be reached by ID with no server of ours (`wan.rs`, `dht.rs`). The host keeps one UDP socket, on
port 21118 when free, shared by three kinds of datagrams told apart by the first byte: our control packets (`0x00`),
DHT messages (bencoded dictionaries) and QUIC (everything else). A QUIC endpoint on that socket accepts viewers at any
time; the viewer writes `ADSKWAN1` on the stream and then the usual handshake follows.

1. **Announce.** The host joins the BitTorrent mainline DHT as a read-only node (BEP 5, BEP 43) and announces itself
   every 10 minutes under `SHA-256("astrodesk/host/v1/" + id)[..20]` with `implied_port`, so the DHT stores the port
   its NAT opened. With UPnP it also announces the mapped port.
2. **Inbox.** The viewer looks up that key, and announces itself under an inbox key derived from the ID and the
   current 10-minute window. The host polls the current and previous inbox every 3 seconds.
3. **Punching.** Each side sends small control packets (`0x00 "ADSK" role id`) to every address it learned. The host
   answers a viewer packet carrying its ID, which also opens its NAT. The viewer opens QUIC towards the first address
   that answered.
4. **Symmetric NAT.** Each side also announces a marker port derived from the ID, and only IPs that announced the
   marker count, which drops the random addresses some DHT nodes return. When a side's NAT shows different ports to
   different DHT nodes it is symmetric: that side opens 64 sockets that all knock towards the other one, while the
   other side sends packets to random ports in the observed range (100 per second) until one lands, as in Tailscale's
   "birthday" technique. Tested over the internet from a GitHub macOS runner to a PC on a mobile hotspot: about 16 s.
5. **Local network.** The viewer also broadcasts its packet to port 21118, so a PC on the same network answers in
   milliseconds even when the router cannot loop packets back to its own public address.
6. **Invite codes.** `AD1-…` carries the ID and the host's addresses (DHT-observed public address, UPnP mapping, LAN
   and global IPv6); `AR1-…` carries the viewer's. Both are base32 with a checksum. Pasting the reply makes the host
   knock towards the viewer for 30 seconds, which covers NATs that only accept packets from addresses already contacted.

Anyone who knows the ID can see the host's public IP in the DHT, and some DHT nodes return random addresses: the host
knocks each address at most once every 30 seconds. Connections still need the password, and the five-attempt lockout
applies as on every other path. When both PCs sit behind symmetric NAT nothing direct works; the viewer
then reports it and a relay is the remaining option. If a relay is configured the viewer tries it first and falls back
to the DHT when the relay does not know the ID.

## Handshake

1. The viewer sends the protocol version and two SPAKE2 messages.
2. The host answers with a status byte (ready, locked, busy, wrong version) and two SPAKE2 messages: one for the
   temporary password, one for the fixed password. An unused slot gets a random password.
3. The viewer sends a confirmation for each slot. The host accepts the one that matches and replies with its own proof.
4. HKDF-SHA256 derives one key per direction.

SPAKE2 allows a single guess per connection, for the relay too, and recorded traffic cannot be used to guess passwords
offline. The attempt is counted before the check, so parallel connections do not get around the lockout.

### Trusted devices (always-on access)

When the person at the host chooses **Always allow** (in the request, or in the banner during a session), the host
creates a device entry with a random 8-byte identifier and a 40-character key (about 230 bits), stores it encrypted
like the fixed password, and sends `Trusted("~t1:<id hex>:<key>")` once the viewer's Hello lists `trust1`. The viewer
saves that string as the password of the PC in its recents.

When the saved password has that form, the viewer starts the handshake with `ADSKT` and the identifier instead of the
version magic; everything else is unchanged. The host looks the identifier up and uses that device's key in the second
SPAKE2 slot instead of the fixed password; the temporary password stays in the first slot. A match skips the
confirmation, the session is marked as trusted and the last access time is saved. A revoked or unknown identifier gets a
random password in that slot, so the attempt fails as a wrong password and counts towards the lockout; the viewer then
forgets the key and asks for the password. Hosts older than 1.6 answer `ADSKT` with "different version".

A key that never reached the viewer (older viewer, session closed first) is removed again. Revoking a device ends its
session if it is connected. With the Windows service the key is created in the user's config and pushed to the agent
with the other settings, and the window forwards the key for the agent to deliver.

To be reachable, the host must be running: **Always allow** turns on start with the system and keeping running in the
tray. The autostart entry runs `astrodesk --background`; eframe always shows the window after its first frame, so the
app hides its own window (found by process, not just by title) on the second frame and waits in the tray. Without a
tray (Linux) the window starts minimized, and closing it minimizes instead of quitting while trusted devices exist.
Autostart entries written by older versions, without `--background`, are rewritten once at start.

## Session

Packets are a 4-byte length followed by a bincode message encrypted with ChaCha20-Poly1305. The nonce is a counter, so
altered, repeated or reordered packets are rejected.

- **Hello:** both sides send their name, system, version, video codecs and whether they can capture audio.
- **Video:** on Windows the screen is captured with DXGI Desktop Duplication (GDI as the fallback, retried later), on
  macOS and Linux with xcap. If the viewer lists `h264`, frames are encoded with OpenH264 at up to 60 fps: see
  [Video and flow control](#video-and-flow-control). A still screen gets a few more frames to sharpen, then nothing.
  Otherwise the frame is split into 64-pixel blocks, and changed blocks are merged into strips and encoded as JPEG in
  parallel. Both paths go through the same flow control.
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
- **File search:** if the host's Hello lists `search1`, the viewer can send `Search { id, root, query }`. The host walks
  the tree breadth first in a thread (closer results first), matching names without case or accents: every word must
  appear, and `*` and `?` work as wildcards. Results come back in batches as `Found { id, hits, done }` with full paths. Symlinks and
  junctions are not followed (OneDrive folders, also reparse points, are); the search stops at 10,000 results,
  5,000,000 folders, 64 levels or 10 minutes, and skips `$Recycle.Bin` and `System Volume Information`. A new search, or one with an empty query, stops the previous
  one. Typing in the box only filters the folder already listed, on the viewer.
- **Permissions:** checked on the host for each message.

## Video and flow control

The goal is the one of Parsec and Moonlight with Sunshine: low latency, smooth enough for games. Unlike Sunshine, which
streams at the bitrate set by the user and stutters when the line cannot carry it, AstroDesk measures the line during
the session and sends only what it can carry. A DSL or FWA line with a few Mbit/s gets a lower resolution and bitrate,
not a growing delay.

**Pipeline.** Capture runs on its own thread and leaves only the newest frame in a slot, reusing buffers, so a slow
`Map` (the GPU busy with a game) never holds up the encoder and the encoder never works on an old picture. As in
Sunshine, the capture device raises its GPU thread priority and the process asks the kernel for the high GPU
scheduling class (`D3DKMTSetProcessSchedulingPriorityClass`), so the game cannot starve the capture. Then conversion
to I420 (in parallel, with bilinear downscaling when needed), then encoding, then send. On Windows the encoder is the
graphics card's (NVENC, AMF or Quick Sync through a Media Foundation hardware MFT, `video_mf.rs`): constrained baseline
profile, no B-frames, CBR, low-latency mode, keyframes only on request, so the OpenH264 decoder on the other side reads
it and every frame comes out at once. If there is no hardware encoder, or it stops answering (driver reset, session
switch), the same session falls back to OpenH264 with a keyframe: one slice per thread (up to 4, never more than half
the cores, since the host may be running a game). `ADSK_SOFT_ENCODER=1` forces OpenH264. The viewer decodes on
its network thread, converts with SIMD straight into the texture format, and confirms the frame at once with
`FrameAck`. The window shows only the newest frame when several arrive together, and keeps one frame queued towards
the screen instead of two.

**Flow control** (`app/src/flow.rs`), modelled on WebRTC's GCC:

1. The host keeps the send time and size of every unconfirmed frame. Confirmations arrive in order; those of frames
   already given up are skipped, so they are never matched to newer frames.
2. The first frame is a keyframe sent alone: its size divided by its delay is a lower bound of the line, and the
   bitrate starts at 80% of it instead of a fixed value (high at once on fibre, low at once on DSL). Frames sent behind
   it are ignored until its bytes have passed.
3. The time from send to confirmation, minus the minimum seen in the last 10 seconds, is the queue building up
   somewhere on the path (often the modem's buffer). Bytes far above the average frame size, as in a keyframe, are
   not counted as queue.
4. When the queue exceeds 25 ms plus a quarter of the minimum on two confirmations in a row, the bitrate drops by 15%,
   and never above 95% of the bandwidth actually delivered in the last half second. If the video sends much less than
   its bitrate (a still scene), the delay is not ours: it drops by 8% at most once a second.
5. When the line is empty it rises: 15% every 250 ms until the first queue, then 6% per second, 10% every half
   second after 4 calm seconds, and 2% per second near the level where the last queue appeared (forgotten after 12
   seconds). While the scene is simple the bitrate stays within 80% of the estimated capacity of the line, measured
   from keyframes and from queue-free delivery, so the next scene change cannot flood it.
6. Only as many frames stay in flight as are needed to cover the latency (two at least, twelve at most). A frame
   unconfirmed for 3 seconds is forgotten, so a lost confirmation cannot stop the video.

**Resolution.** From the bitrate and the frame rate the host computes the bits per pixel. Below 0.045 it steps down
the ladder 2160, 1440, 1080, 900, 720, 540, 360 (short side), after 2 seconds; above 0.07 it goes up to the highest
step that keeps 0.07, after 8 seconds (3 at the start, before the first queue). The CPU sets a second ceiling: an
average encode above 20 ms for two seconds in a row (60 fps impossible) lowers it by one step, never below 540p; it
rises again when the encode, scaled by the pixels of the next step, would stay under 14 ms for 10 seconds. Each change restarts the encoder from a keyframe, and the viewer scales the picture back to
the window. Coordinates for the mouse are relative to the monitor, so they do not depend on the video size.

**Quality levels** set only the ceiling: *Fast* 4 Mbit/s and 720p, *Balanced* 10 Mbit/s and 1080p, *Sharp* 25 Mbit/s
and the native resolution. Changing level does not restart the video.

**Keyframes** are sent at the start, on `RequestKeyframe` after a decoding error and otherwise every 2 minutes. On a
slow line each keyframe is a visible spike, so the reliable transport (QUIC or TCP) is trusted instead.

**Game mouse.** Hosts that list `game1` in their Hello accept `MouseRelative` and `Click`. With *Game mouse* on, the
first click on the picture captures the pointer: the window keeps it hidden over the picture and sends raw,
unaccelerated movement, which the host injects as relative input (`SendInput` without `MOUSEEVENTF_ABSOLUTE`), the
way first-person games read it. Ctrl+Alt+Shift+M captures or releases it, as in Moonlight; leaving the window releases
it too. Older hosts never receive these messages, which they would not understand.

**Testing on slow lines.** `cargo run --release --example game_probe -- <kbit/s> <ms> <seconds> [quality]` runs a host
and a viewer in one process through a simulated line (a FIFO queue at that rate plus that one-way delay) and prints
frame rate, bitrate, resolution and ping every second, then the average of the second half. With
`ADSK_FAKE_SCREEN=1920x1080` the host captures a synthetic moving scene instead of the screen, and `ADSK_FLOW_DEBUG=1`
prints the flow control state every second. Both variables are only for tests.

**Why not on a server.** The encoded stream has to leave the controlled PC once and reach the viewer once, whatever is
in the middle. A server cannot make either smaller without decoding and encoding again, which adds tens of
milliseconds and gives a worse picture than encoding at the right bitrate on the host in the first place, which the
flow control already does. A relay therefore forwards bytes untouched and only adds the extra distance; the direct
path is always tried first. The only setup where the user's line carries just the picture is cloud gaming, where the
game itself runs on a server with a GPU: that is a different product.

## Windows service

`astrodesk.exe --install-service` registers an auto-start LocalSystem service and enables the
`SoftwareSASGeneration` policy (the previous value is kept and restored on removal). The service runs in session 0,
which has no screen, so it starts the same exe with `--agent` as SYSTEM in the console session and restarts it when
the session changes or it exits.

The agent is a full host without a window. Before each capture and input step it attaches its thread to the current
input desktop (`OpenInputDesktop`), which is how it reaches the UAC and lock screens. Ctrl+Alt+Del uses `SendSAS`.

The user's window talks to the agent over a named pipe that only SYSTEM and the signed-in user can open, with JSON
lines. It pushes the settings (relay, fixed password, permissions, trusted devices), forwards approvals, always-on keys, chat,
disconnect and new password, and shows the agent's ID and status. While the agent runs, the window's own host stays idle.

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
| `app/src/video.rs` | H.264 encoder and decoder, I420 conversion and scaling |
| `app/src/video_mf.rs` | Hardware H.264 encoder on Windows (Media Foundation) |
| `app/src/flow.rs` | Flow control: frames in flight, bitrate and resolution |
| `app/src/audio.rs` | Audio capture, ADPCM, playback |
| `app/src/p2p.rs` | UDP hole punching and QUIC streams |
| `app/src/wan.rs` | Connecting by ID without a relay: shared socket, discovery, invite codes |
| `app/src/dht.rs` | Minimal BitTorrent DHT client and bencode |
| `app/src/upnp.rs` | UPnP port mapping on the router |
| `app/src/service.rs` | Windows service, agent process, named pipe |
| `app/src/agent.rs` | Agent host and the window's link to it |
| `app/src/input/` | Input injection and keyboard hook |
| `app/src/transfer.rs` | File transfer, folder listing and file search |
| `app/src/update.rs` | Update check, download, verification and replacement |
| `app/src/ui/` | Desktop interface, translations in `i18n.rs` |
| `android/` | Android viewer |

## Screenshots

The README images use invented data. `crates/app/examples/screenshots.rs` renders the real interface against a fake host.
