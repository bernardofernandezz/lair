# Using lair like a desktop app

You don't need to keep a terminal window open to use **lair**. Once it's installed, you can open it in its own window, have it start quietly when you log in, control it from your menu bar or system tray, or pin it to your dock and home screen like any other app.

Everything still runs on your own machine — your chats and models never leave your computer.

---

## 1. Open lair in one command

If you just want to launch lair and have its window pop right up:

```bash
lair app
```

- If lair isn't running yet, `lair app` starts it for you in the background and waits until it's ready.
- If Chrome, Chromium, Edge, or Brave is installed, lair opens in a clean, standalone app window (no address bar or browser tabs). Otherwise it opens in your default browser.
- If lair is already running, `lair app` simply opens a fresh window connected to it.

Prefer to start the server in the foreground and open your browser automatically as soon as it's ready?

```bash
lair serve --open
```

---

## 2. Start lair automatically when you log in

Run this once to have lair start quietly in the background every time you sign in:

```bash
lair service install
```

What this sets up on each operating system:

| OS | What gets installed |
| --- | --- |
| **macOS** | A LaunchAgent at `~/Library/LaunchAgents/dev.lair.server.plist` (logs go to `~/Library/Logs/lair.log`) |
| **Windows** | A hidden Startup launcher at `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\lair.vbs` (no black console window) |
| **Linux** | A user service at `~/.config/systemd/user/lair.service` plus a **lair** entry in your application launcher (`~/.local/share/applications/lair.desktop`) |

You can check whether it's running or remove it at any time:

```bash
lair service status      # see if the background service is installed and listening
lair service uninstall   # stop it and turn off start-at-login
```

Custom port or data folder? Pass the same flags you use with `lair serve`, and `lair service install` will save them:

```bash
lair service install --port 8080 --data /path/to/lair-data
```

---

## 3. Menu bar & system tray apps

If you'd rather click an icon in your menu bar or taskbar to open lair, switch models, copy the local API address, or start and stop the server, lair ships lightweight native helpers with **no extra runtimes or frameworks to download**.

### macOS (Menu Bar app)

Build a standalone `lair.app` that lives in your menu bar (no Dock clutter):

```bash
./packaging/desktop/macos/build-app.sh
cp -R packaging/desktop/macos/lair.app /Applications/lair.app
open /Applications/lair.app
```

*(Requires Apple's Command Line Tools — if macOS prompts you, run `xcode-select --install` first.)*

To launch it automatically when you log in, open **System Settings → General → Login Items** and add **lair** from `/Applications`.

From the menu bar pearl icon you can:
- **Open lair** or jump straight to **Models & Settings**
- **Start / Stop Server** (starts `lair serve` automatically if it isn't already running)
- **Copy API URL** (`http://127.0.0.1:8080/v1`) for editors and other tools
- **Quit lair** (cleanly stops the server it started)

### Windows (System Tray helper)

Windows 10 and 11 already include everything needed — no extra software required.

Run the tray helper silently from PowerShell (or create a shortcut to it):

```powershell
powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File packaging\desktop\windows\lair-tray.ps1
```

From the pearl icon in the notification area (bottom-right of your taskbar):
- **Double-click** the icon (or right-click → **Open lair**) to open lair in its own window
- **Settings → Models** opens the model downloader and hardware overview
- **Start / Stop Server** starts or stops `lair.exe` with no console window
- **Copy API URL** copies `http://127.0.0.1:8080/v1` to your clipboard
- **Start at login** toggles automatic startup on or off right from the menu
- **Quit** stops the server it started and closes the tray icon

### Linux (Application launcher & System Tray)

**Application launcher (GNOME, KDE, XFCE, etc.):**

`lair service install` adds a **lair** launcher to your desktop menu automatically. You can also copy the entry yourself:

```bash
mkdir -p ~/.local/share/applications
cp packaging/desktop/linux/lair.desktop ~/.local/share/applications/
```

**System tray helper:**

```bash
./packaging/desktop/linux/lair-tray.py
```

It uses GTK3 and Ayatana AppIndicator (falling back to a standard GTK tray icon if AppIndicator isn't installed). If Python tells you GTK bindings are missing, install them with your package manager:

- **Ubuntu / Debian:** `sudo apt install python3-gi gir1.2-gtk-3.0 gir1.2-ayatanaappindicator3-0.1`
- **Fedora:** `sudo dnf install python3-gobject gtk3 libayatana-appindicator-gtk3`
- **Arch Linux:** `sudo pacman -S python-gobject gtk3 libayatana-appindicator`

---

## 4. Install as a browser app (PWA)

lair's web interface includes a Web App Manifest, so your browser can install it as an app with its own icon in your Dock, Start Menu, Taskbar, or Home Screen — ideal when paired with `lair service install` so the server is always ready in the background.

1. Make sure lair is running and open **`http://127.0.0.1:8080`** in your browser.
2. Install it from your browser:
   - **Chrome:** Click the **Install lair** icon on the right side of the address bar (or **⋮ Menu → Cast, save, and share → Install page as app…**).
   - **Microsoft Edge:** Click the **App available** icon in the address bar (or **⋯ Menu → Apps → Install this site as an app**).
   - **Safari on macOS (Sonoma 14+):** Choose **File → Add to Dock…** and click **Add**.
   - **Safari on iPhone / iPad** *(when reaching a lair node over Tailscale or your local network)*: Tap the **Share** button and choose **Add to Home Screen**.

Once installed, lair opens in its own dedicated window with the pearl icon, remembers your conversations, and behaves like a native desktop app.
