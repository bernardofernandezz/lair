#!/usr/bin/env python3
"""Lightweight Linux system tray helper for lair (GTK3 / AyatanaAppIndicator3)."""

from __future__ import annotations

import argparse
import os
import shutil
import signal
import socket
import subprocess
import sys
import time
import webbrowser
from pathlib import Path

try:
    import gi

    gi.require_version("Gtk", "3.0")
    from gi.repository import Gdk, GLib, Gtk
except (ImportError, ValueError) as exc:
    sys.stderr.write(
        "lair-tray needs Python GTK3 bindings (PyGObject), which aren't installed yet.\n"
        f"Details: {exc}\n\n"
        "Install them for your distribution:\n"
        "  Ubuntu / Debian: sudo apt install python3-gi gir1.2-gtk-3.0 gir1.2-ayatanaappindicator3-0.1\n"
        "  Fedora:          sudo dnf install python3-gobject gtk3 libayatana-appindicator-gtk3\n"
        "  Arch Linux:      sudo pacman -S python-gobject gtk3 libayatana-appindicator\n"
    )
    sys.exit(1)

AppIndicator = None
for _ns in ("AyatanaAppIndicator3", "AppIndicator3"):
    try:
        gi.require_version(_ns, "0.1")
        AppIndicator = getattr(__import__("gi.repository", fromlist=[_ns]), _ns)
        break
    except (ImportError, ValueError):
        continue

RUNNING_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <circle cx="32" cy="32" r="24" fill="#24212c" stroke="#40b8b0" stroke-width="5"/>
  <ellipse cx="25" cy="23" rx="8" ry="6" fill="#ece9f2" fill-opacity="0.3"/>
</svg>
"""

STOPPED_SVG = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <circle cx="32" cy="32" r="24" fill="#24212c" stroke="#6f6a7b" stroke-width="5"/>
</svg>
"""


def connect_host(host: str) -> str:
    h = host.strip()
    if h in ("", "0.0.0.0", "::", "[::]"):
        return "127.0.0.1"
    return h.strip("[]")


def is_listening(host: str, port: int) -> bool:
    try:
        with socket.create_connection((connect_host(host), port), timeout=0.3):
            return True
    except OSError:
        return False


def find_lair_binary() -> str | None:
    explicit = os.environ.get("LAIR_BIN")
    if explicit and os.access(explicit, os.X_OK):
        return explicit
    found = shutil.which("lair")
    if found:
        return found
    local_bin = Path.home() / ".local" / "bin" / "lair"
    if local_bin.is_file() and os.access(local_bin, os.X_OK):
        return str(local_bin)
    return None


def write_tray_icons() -> tuple[str, str]:
    cache = Path(os.environ.get("XDG_CACHE_HOME") or (Path.home() / ".cache")) / "lair"
    cache.mkdir(parents=True, exist_ok=True)
    running_path = cache / "lair-tray-running.svg"
    stopped_path = cache / "lair-tray-stopped.svg"
    running_path.write_text(RUNNING_SVG, encoding="utf-8")
    stopped_path.write_text(STOPPED_SVG, encoding="utf-8")
    return str(running_path), str(stopped_path)


class LairTray:
    def __init__(self, host: str, port: int) -> None:
        self.host = host
        self.port = port
        self.lair_bin = find_lair_binary()
        self.proc: subprocess.Popen[bytes] | None = None
        self.running_icon, self.stopped_icon = write_tray_icons()

        ch = connect_host(host)
        fmt_host = f"[{ch}]" if ":" in ch else ch
        self.ui_url = f"http://{fmt_host}:{port}"
        self.config_url = f"{self.ui_url}/#config"
        self.api_url = f"{self.ui_url}/v1"

        self.menu = self._build_menu()
        self.indicator = None
        self.status_icon = None

        if AppIndicator is not None:
            self.indicator = AppIndicator.Indicator.new(
                "lair-tray",
                self.stopped_icon,
                AppIndicator.IndicatorCategory.APPLICATION_STATUS,
            )
            self.indicator.set_status(AppIndicator.IndicatorStatus.ACTIVE)
            self.indicator.set_title("lair")
            self.indicator.set_menu(self.menu)
        else:
            # Fallback for environments without an AppIndicator host (e.g. classic XFCE/MATE/i3bar).
            self.status_icon = Gtk.StatusIcon()
            self.status_icon.set_from_file(self.stopped_icon)
            self.status_icon.set_tooltip_text("lair")
            self.status_icon.connect("activate", lambda _icon: self.on_open(None))
            self.status_icon.connect("popup-menu", self._on_popup)

        self.start_server_if_needed()
        self.refresh_status()
        GLib.timeout_add_seconds(3, self._poll)

    def _build_menu(self) -> Gtk.Menu:
        menu = Gtk.Menu()

        self.status_item = Gtk.MenuItem(label="lair — Checking…")
        self.status_item.set_sensitive(False)
        menu.append(self.status_item)
        menu.append(Gtk.SeparatorMenuItem())

        open_item = Gtk.MenuItem(label="Open lair")
        open_item.connect("activate", self.on_open)
        menu.append(open_item)

        models_item = Gtk.MenuItem(label="Models & Settings")
        models_item.connect("activate", self.on_models)
        menu.append(models_item)
        menu.append(Gtk.SeparatorMenuItem())

        self.toggle_item = Gtk.MenuItem(label="Start Server")
        self.toggle_item.connect("activate", self.on_toggle)
        menu.append(self.toggle_item)

        copy_item = Gtk.MenuItem(label="Copy API URL")
        copy_item.connect("activate", self.on_copy_api)
        menu.append(copy_item)
        menu.append(Gtk.SeparatorMenuItem())

        quit_item = Gtk.MenuItem(label="Quit")
        quit_item.connect("activate", self.on_quit)
        menu.append(quit_item)

        menu.show_all()
        return menu

    def _on_popup(self, icon: Gtk.StatusIcon, button: int, activate_time: int) -> None:
        self.menu.popup(None, None, Gtk.StatusIcon.position_menu, icon, button, activate_time)

    def _poll(self) -> bool:
        self.refresh_status()
        return True

    def start_server_if_needed(self) -> None:
        if is_listening(self.host, self.port):
            return
        if self.proc is not None and self.proc.poll() is None:
            return
        if not self.lair_bin:
            sys.stderr.write("Couldn't find the `lair` binary in PATH or ~/.local/bin/lair.\n")
            return
        self.proc = subprocess.Popen(
            [self.lair_bin, "serve", "--host", self.host, "--port", str(self.port)],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )

    def stop_owned_server(self) -> None:
        if self.proc is None or self.proc.poll() is not None:
            self.proc = None
            return
        self.proc.terminate()
        try:
            self.proc.wait(timeout=3.0)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=2.0)
        self.proc = None

    def wait_ready(self, timeout: float = 5.0) -> bool:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if is_listening(self.host, self.port):
                return True
            time.sleep(0.1)
        return False

    def refresh_status(self) -> None:
        running = is_listening(self.host, self.port)
        label = f"lair — Running (:{self.port})" if running else "lair — Stopped"
        icon_file = self.running_icon if running else self.stopped_icon
        self.status_item.set_label(label)
        self.toggle_item.set_label("Stop Server" if running else "Start Server")
        if self.indicator is not None:
            self.indicator.set_icon_full(icon_file, label)
        elif self.status_icon is not None:
            self.status_icon.set_from_file(icon_file)
            self.status_icon.set_tooltip_text(label)

    def _open_url(self, url: str) -> None:
        if not is_listening(self.host, self.port):
            self.start_server_if_needed()
            self.wait_ready()
            self.refresh_status()
        if shutil.which("xdg-open"):
            subprocess.Popen(
                ["xdg-open", url],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        else:
            webbrowser.open(url)

    def on_open(self, _item: Gtk.MenuItem | None) -> None:
        self._open_url(self.ui_url)

    def on_models(self, _item: Gtk.MenuItem) -> None:
        self._open_url(self.config_url)

    def on_toggle(self, _item: Gtk.MenuItem) -> None:
        if is_listening(self.host, self.port):
            if self.proc is not None and self.proc.poll() is None:
                self.stop_owned_server()
            else:
                sys.stderr.write(
                    f"lair on :{self.port} was started outside the tray helper; "
                    "stop it with `systemctl --user stop lair.service` or in its terminal.\n"
                )
        else:
            self.start_server_if_needed()
            self.wait_ready()
        self.refresh_status()

    def on_copy_api(self, _item: Gtk.MenuItem) -> None:
        clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        clipboard.set_text(self.api_url, -1)
        clipboard.store()

    def on_quit(self, _item: Gtk.MenuItem | None = None) -> None:
        self.stop_owned_server()
        Gtk.main_quit()


def main() -> None:
    parser = argparse.ArgumentParser(description="System tray helper for lair.")
    parser.add_argument("--host", default=os.environ.get("LAIR_HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=int(os.environ.get("LAIR_PORT", "8080")))
    args = parser.parse_args()

    tray = LairTray(args.host, args.port)

    def _handle_signal(_signum: int, _frame: object) -> None:
        GLib.idle_add(tray.on_quit)

    signal.signal(signal.SIGINT, _handle_signal)
    signal.signal(signal.SIGTERM, _handle_signal)
    Gtk.main()


if __name__ == "__main__":
    main()
