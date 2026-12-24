# Running a relay

The relay connects two PCs by ID when they cannot reach each other directly. It forwards encrypted bytes and never sees
passwords, screens or files. It does see IDs, IP addresses, timing and traffic volume.

One TCP port is needed: **21117**.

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

Open the port in the firewall, for example with `sudo ufw allow 21117/tcp`. Many providers also have a firewall in their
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

## Limits

The relay accepts 600 connections in total and 64 per IP address. A controlled PC keeps one connection open, and each
session uses two more. The relay is open to anyone who knows its address, so restrict the port in your firewall if you
want it private.
