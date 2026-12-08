# Using lair like a desktop app

You don't need to keep a terminal window open to use **lair**. Once it's installed, you can open it in its own window, have it start quietly when you log in, or pin it to your dock and home screen like any other app.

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

## 3. Install as a browser app (PWA)

lair's web interface includes a Web App Manifest, so your browser can install it as an app with its own icon in your Dock, Start Menu, Taskbar, or Home Screen — ideal when paired with `lair service install` so the server is always ready in the background.

1. Make sure lair is running and open **`http://127.0.0.1:8080`** in your browser.
2. Install it from your browser:
   - **Chrome:** Click the **Install lair** icon on the right side of the address bar (or **⋮ Menu → Cast, save, and share → Install page as app…**).
   - **Microsoft Edge:** Click the **App available** icon in the address bar (or **⋯ Menu → Apps → Install this site as an app**).
   - **Safari on macOS (Sonoma 14+):** Choose **File → Add to Dock…** and click **Add**.
   - **Safari on iPhone / iPad** *(when reaching a lair node over Tailscale or your local network)*: Tap the **Share** button and choose **Add to Home Screen**.

Once installed, lair opens in its own dedicated window with the lair emblem, remembers your conversations, and behaves like a native desktop app.
