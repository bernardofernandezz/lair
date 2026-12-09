# Using lair on the desktop

lair has two faces: a **desktop app** (its own window) and a **terminal chat** (a full-screen TUI). Both come from the same binary, and everything runs on your own machine: your chats and models never leave your computer.

---

## 1. Just run `lair`

```bash
lair
```

- **In a terminal**, `lair` opens the terminal chat (the same as `lair chat`).
- **From an app launcher** (the Start menu on Windows, the app menu on Linux, or anything else that starts it without a terminal), `lair` opens the desktop app (the same as `lair app`).

## 2. The desktop app

```bash
lair app
```

- **macOS and Windows:** a native window drawn by the system webview (WKWebView on macOS, WebView2 on Windows). Nothing else to install.
- **Linux:** an app window of Chrome, Chromium, Edge or Brave (no address bar, no tabs). lair doesn't link GTK or WebKit, so the same binary runs on a headless server. With none of those browsers installed, lair opens your default browser and says so.
- **If lair is already running** (for example as a background service), `lair app` only opens the window. On macOS and Windows, closing the window leaves the service running.
- **If lair isn't running**, `lair app` starts it first. On macOS and Windows the window shows "Starting lair…" until it's ready (the first run downloads a model, which takes a while), and closing the window stops the lair it started. On Linux, that lair keeps running until you stop it with Ctrl+C.

Where to find it:

| OS | Launcher |
| --- | --- |
| **Windows** | `install.ps1` and Scoop add **lair** to the Start menu. |
| **Linux** | `lair service install` adds **lair** to your application launcher (`~/.local/share/applications/lair.desktop`). |
| **macOS** | Run `lair app` from Terminal. |

## 3. Start lair automatically when you log in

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

With the service running, the desktop app opens instantly, and other tools can use lair's APIs at any time.

You can check whether it's running or remove it at any time:

```bash
lair service status      # see if the background service is installed and listening
lair service uninstall   # stop it and turn off start-at-login
```

Custom port or data folder? Pass them to `lair service install` and it saves them (use the same `--port` with `lair app`):

```bash
lair service install --port 8080 --data /path/to/lair-data
```

## 4. Headless: `lair serve`

`lair serve` runs only the server: the OpenAI (`/v1`), Ollama (`/api`) and Anthropic (`/v1/messages`) APIs on one port, for editors, agents and scripts. It opens no window. See [integrations.md](integrations.md).
