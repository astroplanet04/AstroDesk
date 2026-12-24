# Installing AstroDesk

All files are on the [latest release](https://github.com/astroplanet04/AstroDesk/releases/latest). You can check a
download against `SHA256SUMS.txt`.

| System | Recommended | Without installing |
| --- | --- | --- |
| Windows 10 and 11 (x64) | `AstroDesk-windows-x86_64-setup.exe` | `AstroDesk-windows-x86_64.exe` |
| macOS 11 or later | `AstroDesk-macos-universal.dmg` | `AstroDesk-macos-universal.zip` |
| Ubuntu 24.04, Debian 13 or later | `AstroDesk-linux-amd64.deb` | `AstroDesk-linux-x86_64.AppImage` |
| Other Linux x86_64 | `AstroDesk-linux-x86_64.AppImage` | `AstroDesk-linux-x86_64.tar.gz` |

**The apps are not signed by Microsoft or Apple**, so Windows and macOS warn you the first time.

## Windows

Run `AstroDesk-windows-x86_64-setup.exe`. If SmartScreen says "Windows protected your PC", choose **More info**, then
**Run anyway**.

| Choice | Folder | Administrator |
| --- | --- | --- |
| Only for me (default) | `%LOCALAPPDATA%\Programs\AstroDesk` | Not needed |
| All users | `C:\Program Files\AstroDesk` | Needed |

Optional: desktop shortcut, **Start with Windows** and, for all users only, **Install the service for unattended
access**.

Silent installation:

```bat
AstroDesk-windows-x86_64-setup.exe /VERYSILENT /CURRENTUSER
AstroDesk-windows-x86_64-setup.exe /VERYSILENT /ALLUSERS /TASKS="service,autostart"
```

The setup closes the installed AstroDesk before copying files. **If you update a PC while controlling it with
AstroDesk, the session drops**, and a silent setup does not start the app again.

**Updates:** the in-app update works for a per-user installation. An installation for all users is in a protected
folder: run the new setup instead.

**Uninstall:** **Settings > Apps > Installed apps > AstroDesk > Uninstall**. This also removes the service and the
automatic start (for all users: of those signed in at that moment). Settings stay in `%APPDATA%\AstroDesk`; delete that folder to remove them too.

## macOS

1. Open `AstroDesk-macos-universal.dmg` and drag **AstroDesk** onto **Applications**.
2. Open AstroDesk. Gatekeeper blocks it the first time:
   - macOS 15 or later: go to **System Settings > Privacy & Security** and choose **Open Anyway**.
   - Earlier versions: right-click the app and choose **Open**.

### Permissions

To be **controlled**, a Mac needs both, in **System Settings > Privacy & Security**:

- **Screen Recording**, to show the screen
- **Accessibility**, for mouse and keyboard

Restart AstroDesk after granting them. Controlling other computers needs no permission. After an update macOS may ask
again: if a permission looks enabled but does not work, remove AstroDesk from the list and add it back.

**Uninstall:** quit AstroDesk, turn off the automatic start in its settings, then move the app to the Trash. Settings
are in `~/Library/Application Support/AstroDesk`.

## Linux

To be **controlled**, use an **X11** session ("on Xorg" at login). On Wayland most compositors block simulated mouse and
keyboard. Controlling other computers works on both.

### Debian package

```sh
sudo apt install ./AstroDesk-linux-amd64.deb
```

Start **AstroDesk** from the applications menu, or run `astrodesk`. The in-app update cannot replace a system package:
install the new `.deb` the same way.

**Uninstall:** `sudo apt remove astrodesk`

### AppImage

```sh
chmod +x AstroDesk-linux-x86_64.AppImage
./AstroDesk-linux-x86_64.AppImage
```

- It uses the system libraries: it needs glibc 2.39 and PipeWire 1.0 or later.
- If it does not start because FUSE is missing, install `fuse3` or add `--appimage-extract-and-run`.
- The in-app update and the automatic start at login do not work from an AppImage. Download the new file to update.

**Uninstall:** delete the file.

### Archive

```sh
tar -xzf AstroDesk-linux-x86_64.tar.gz
cd AstroDesk
./install.sh
```

It installs for the current user, without `sudo`, and the in-app update works.

**Uninstall:**

```sh
rm ~/.local/bin/astrodesk ~/.local/share/applications/astrodesk.desktop \
   ~/.local/share/icons/hicolor/256x256/apps/astrodesk.png
```

On every Linux format, settings are in `~/.config/astrodesk`. If you turned on the automatic start, turn it off before
uninstalling, or delete `~/.config/autostart/astrodesk.desktop`.
