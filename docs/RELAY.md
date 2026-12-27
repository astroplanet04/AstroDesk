# Running a relay

A relay is optional: since 1.5 PCs find each other by ID through the public BitTorrent DHT and connect directly (see
[ARCHITECTURE.md](ARCHITECTURE.md#connecting-without-a-relay)). Run one if some of your networks block direct links,
for example when both sides are behind carrier-grade NAT, or if you do not want IDs looked up on the DHT.

The relay connects two PCs by ID when they cannot reach each other directly. It forwards encrypted bytes and never sees
passwords, screens or files. It does see IDs, IP addresses, timing and traffic volume.

One port is needed: **21117**, both TCP and UDP. TCP carries the sessions. UDP only helps the two PCs find a direct path
(see [Direct connections](#direct-connections)); without it everything still works through the relay.

## Linux with systemd

Prebuilt relays for Windows and macOS are attached to every release as well.

```sh
curl -fLO https://github.com/astroplanet04/AstroDesk/releases/latest/download/astro-relay-linux-x86_64
curl -fLO https://raw.githubusercontent.com/astroplanet04/AstroDesk/main/deploy/astro-relay.service
sudo install -m 755 astro-relay-linux-x86_64 /usr/local/bin/astro-relay
sudo install -m 644 astro-relay.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now astro-relay
```

Open the port in the firewall, for example with `sudo ufw allow 21117` (TCP and UDP). Many providers also have a firewall in their
control panel.

Check it with `systemctl status astro-relay`. Logs are in `journalctl -u astro-relay`.

## Connecting the app

On **both** PCs open **Impostazioni**, enter the server name or IP under **Server relay** and save. The home page shows
"Online sul relay" when it works. Add `:port` if you changed the port.

## Command line

```
astro-relay [address:port] [ids-file]
```

The defaults are `0.0.0.0:21117` and `relay-ids.txt` in the current directory. The file links each ID to a hash of its
owner's token, so nobody else can register that ID. Keep it when you move the server.

If the server has more than one public IP, bind the relay to the one the PCs use: a UDP answer from another address is
ignored.

## Direct connections

The relay gives both PCs the same session ID, `sid`. The viewer reads it from `OK <sid>`, the reply to `CONNECT <id>`; the
host from `SESSION <sid>`. Each PC then opens a UDP socket and:

1. sends `PUNCH <sid> h` (host) or `PUNCH <sid> v` (viewer) to UDP port 21117, again every 200 ms until it gets an answer;
2. receives `PEER <ip:port>`, the public address of the other PC, once the relay has heard both;
3. sends small packets to that address, which opens its own NAT, until it hears the other PC;
4. opens a QUIC connection on the same socket, with the host as server.

Each PC then writes one byte on the TCP connection joined by the relay: `1` if the direct path works, `0` if not. Only
with two `1`s does the session move to QUIC. Otherwise it continues on that same TCP connection.

QUIC uses a throwaway certificate that is not verified. The password handshake and the encryption described in
[ARCHITECTURE.md](ARCHITECTURE.md) run on top of it, exactly as they do through the relay.

The direct path does not open when:

- both PCs are behind a symmetric NAT (common on mobile networks and some company networks), or one is and the other
  has a port-restricted NAT;
- a firewall blocks UDP;
- one PC reaches the relay over IPv4 and the other over IPv6;
- both PCs are behind the same router and it does not support hairpinning. Use the local address instead of the ID;
- the relay runs in the same local network as only one of the PCs, because it sees that PC's private address.

A direct connection shows each PC the public IP address of the other. This happens before the password is checked, so
anyone who knows the ID of a PC that is online can learn its IP address.

## Bandwidth and games

The relay forwards the encrypted stream as it is: it cannot read it, so it cannot compress or re-encode it either.
Each session through the relay uses as much of the server's bandwidth as the video, in both directions of the
server's link: by default up to 10 Mbit/s, 25 Mbit/s at the *Sharp* level. The controlled PC lowers the bitrate by
itself when the path is slow, through the relay as well, so a small VPS is not overwhelmed; it only lowers the quality.

For games, the relay adds the distance to the server to the latency. Pick a server close to both PCs, or leave the relay
empty and let the direct path work. See [Video and flow control](ARCHITECTURE.md#video-and-flow-control).

## Limits

The UDP side answers only for sessions opened over TCP, for at most 30 seconds, with up to 2000 at a time. Anything else is
ignored without a reply.


The relay accepts 600 connections in total and 64 per IP address. A controlled PC keeps one connection open, and each
session uses two more. The relay is open to anyone who knows its address, so restrict the port in your firewall if you
want it private.
