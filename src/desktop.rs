//! Desktop helpers: the `lair app` window (native on macOS and Windows, an app-mode browser window on
//! Linux), waiting for `lair serve` to bind, and background autostart services on Linux, macOS and Windows.

use std::net::{TcpStream as StdTcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::net::TcpStream;

/// Normalizes wildcard bind addresses (`0.0.0.0`, `::`, `[::]`) to `127.0.0.1` so the local machine
/// can connect to itself, and removes brackets around IPv6 literals for socket APIs.
fn connect_host(host: &str) -> &str {
    match host.trim() {
        "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1",
        h => h.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(h),
    }
}

/// Reachable browser URL for a server listening on `host:port`.
///
/// Wildcard bind addresses aren't navigable in a browser, so they map to `127.0.0.1`. Bare IPv6
/// literals are bracketed per RFC 3986.
pub fn ui_url(host: &str, port: u16) -> String {
    let h = connect_host(host);
    if h.contains(':') { format!("http://[{h}]:{port}") } else { format!("http://{h}:{port}") }
}

/// The URL `lair app` opens: the UI, in Code mode on `folder` when one is given.
pub fn app_url(host: &str, port: u16, folder: Option<&Path>) -> String {
    let base = ui_url(host, port);
    match folder
        .and_then(|f| reqwest::Url::parse_with_params(&format!("{base}/"), [("folder", f.to_string_lossy())]).ok())
    {
        Some(url) => url.into(),
        None => base,
    }
}

/// Whether something is accepting TCP connections at `host:port` (300 ms timeout).
pub async fn is_listening(host: &str, port: u16) -> bool {
    tokio::time::timeout(Duration::from_millis(300), TcpStream::connect((connect_host(host), port)))
        .await
        .is_ok_and(|r| r.is_ok())
}

/// Polls [`is_listening`] every 100 ms until the server accepts connections or `timeout` elapses.
pub async fn wait_ready(host: &str, port: u16, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if is_listening(host, port).await {
            return true;
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100).min(deadline - now)).await;
    }
}

/// Blocking version of [`is_listening`] for synchronous commands like `lair service status`.
fn is_listening_sync(host: &str, port: u16) -> bool {
    let Ok(addrs) = (connect_host(host), port).to_socket_addrs() else {
        return false;
    };
    let timeout = Duration::from_millis(300);
    addrs.into_iter().any(|addr| StdTcpStream::connect_timeout(&addr, timeout).is_ok())
}

fn validate_url(url: &str) -> Result<()> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("cannot open {url:?}: URL must start with http:// or https://");
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("cannot open {url:?}: URL must not contain whitespace or control characters");
    }
    // Never part of a URL as it is (it's written %22), and it could end the argument the URL is passed as.
    if url.contains('"') {
        bail!("cannot open {url:?}: URL must not contain quotes");
    }
    Ok(())
}

/// Spawns a browser or OS launcher without blocking `lair serve`, detaching stdio and reaping it on exit.
fn spawn_detached(program: impl AsRef<std::ffi::OsStr>, args: &[&str]) -> std::io::Result<()> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW prevents a brief console flash when the program has a console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Opens `url` in the OS default browser, without waiting for it.
pub fn open_browser(url: &str) -> Result<()> {
    validate_url(url)?;
    open_default_browser(url)
}

/// The `lair app` window where the OS has no webview lair links (Linux, so a headless server needs no
/// GTK): a Chromium-family `--app=` window, else the default browser.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn open_app_window(url: &str) -> Result<()> {
    validate_url(url)?;
    if try_app_window(url) {
        return Ok(());
    }
    open_browser(url)?;
    eprintln!("opened lair in your browser; install Chrome, Chromium, Edge or Brave to get it in its own window");
    Ok(())
}

#[cfg(target_os = "linux")]
fn try_app_window(url: &str) -> bool {
    const BINS: &[&str] = &[
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave-browser",
        "brave",
    ];
    let flag = format!("--app={url}");
    BINS.iter().any(|bin| spawn_detached(bin, &[&flag]).is_ok())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn try_app_window(_url: &str) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn open_default_browser(url: &str) -> Result<()> {
    spawn_detached("open", &[url]).with_context(|| format!("couldn't open a browser; visit {url} directly"))
}

#[cfg(target_os = "linux")]
fn open_default_browser(url: &str) -> Result<()> {
    match spawn_detached("xdg-open", &[url]) {
        Ok(()) => Ok(()),
        // WSL environments often ship `wslview` without a Linux desktop `xdg-open`.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            spawn_detached("wslview", &[url]).with_context(|| format!("couldn't open a browser; visit {url} directly"))
        }
        Err(e) => Err(e).with_context(|| format!("couldn't open a browser; visit {url} directly")),
    }
}

#[cfg(target_os = "windows")]
fn open_default_browser(url: &str) -> Result<()> {
    // Not `cmd /C start`: no shell may read the URL, whose `&` and `%` mean something there. rundll32 hands
    // the rest of its command line to the default browser as it is.
    spawn_detached("rundll32", &["url.dll,FileProtocolHandler", url])
        .with_context(|| format!("couldn't open a browser; visit {url} directly"))
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn open_default_browser(url: &str) -> Result<()> {
    bail!("opening a browser isn't supported on this OS; visit {url} directly")
}

/// Hides the console Windows opens for `lair app` when it's started from Explorer or a shortcut (a
/// console no other process shares), so only the window shows. It's hidden rather than freed so the
/// agent's commands keep a console to inherit instead of each popping up a new one.
#[cfg(target_os = "windows")]
pub fn hide_own_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ShowWindow(window: *mut std::ffi::c_void, cmd: i32) -> i32;
    }
    const SW_HIDE: i32 = 0;
    let mut pids = [0u32; 2];
    // SAFETY: `pids` outlives the call and its length goes with it; a null window is checked before use.
    unsafe {
        if GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) == 1 {
            let console = GetConsoleWindow();
            if !console.is_null() {
                ShowWindow(console, SW_HIDE);
            }
        }
    }
}

/// The `lair app` window on macOS and Windows: the OS's own webview (WKWebView, WebView2) in a native
/// window, so nothing extra is installed or linked on Linux.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub mod window {
    use std::future::Future;
    use std::path::Path;

    use anyhow::{Result, anyhow};
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::window::WindowBuilder;
    use wry::{NewWindowResponse, WebContext, WebViewBuilder};

    /// The brand's `bg`, painted before the UI loads so the window never flashes white.
    const BG: (u8, u8, u8, u8) = (0x08, 0x09, 0x0a, 0xff);

    fn page(text: &str) -> String {
        let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        format!(
            "<!doctype html><meta charset=utf-8><body style=\"margin:0;height:100vh;display:grid;place-items:center;\
             padding:0 24px;box-sizing:border-box;background:#08090a;color:#8a8f98;font:14px system-ui,sans-serif\">\
             <p style=\"white-space:pre-wrap;max-width:720px\">{text}</p>"
        )
    }

    /// Whether `to` is the local UI (or not a web page at all, like the placeholder), which stays in the
    /// window; any other web page opens in the default browser.
    fn stays(origin: &str, to: &str) -> bool {
        let web = to.starts_with("http://") || to.starts_with("https://");
        !web || to == origin || to.starts_with(&format!("{origin}/"))
    }

    fn open_outside(to: &str) {
        if let Err(e) = super::open_browser(to) {
            eprintln!("warning: {e:#}");
        }
    }

    /// Shows the UI at `url` in a window on this thread (the main one, as macOS requires) until it's
    /// closed. The window opens at once on a placeholder and loads `url` when `ready`, spawned on `rt`,
    /// resolves; if it fails, the window shows why and the error is returned once it's closed.
    pub fn run(
        rt: &tokio::runtime::Handle,
        url: &str,
        data: &Path,
        ready: impl Future<Output = Result<()>> + Send + 'static,
    ) -> Result<()> {
        let mut event_loop = EventLoopBuilder::<Result<()>>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        rt.spawn(async move {
            let _ = proxy.send_event(ready.await);
        });
        let window = WindowBuilder::new()
            .with_title("lair")
            .with_inner_size(LogicalSize::new(1280.0, 820.0))
            .with_min_inner_size(LogicalSize::new(900.0, 600.0))
            .with_background_color(BG)
            .build(&event_loop)
            .map_err(|e| anyhow!("couldn't open the lair window: {e}"))?;
        // WebView2 keeps its profile next to the executable by default, which may not be writable.
        let mut context = WebContext::new(Some(data.to_path_buf()));
        // The first page may carry `?folder=`; every page of the UI stays.
        let origin = url.split_once("/?").map_or(url, |(o, _)| o).to_owned();
        let webview = WebViewBuilder::new_with_web_context(&mut context)
            .with_background_color(BG)
            .with_html(page("Starting lair…"))
            .with_navigation_handler(move |to| {
                let local = stays(&origin, &to);
                if !local {
                    open_outside(&to);
                }
                local
            })
            .with_new_window_req_handler(|to, _| {
                open_outside(&to);
                NewWindowResponse::Deny
            })
            .build(&window)
            .map_err(|e| anyhow!("couldn't start the system webview: {e}"))?;
        #[cfg(target_os = "macos")]
        let menu = mac_menu()?;
        let mut failed = None;
        event_loop.run_return(|event, _, flow| {
            *flow = ControlFlow::Wait;
            match event {
                // Without a menu bar, macOS sends no Cmd+C/V/X/A/Q/W to the webview.
                #[cfg(target_os = "macos")]
                Event::NewEvents(tao::event::StartCause::Init) => menu.init_for_nsapp(),
                Event::UserEvent(Ok(())) => {
                    if let Err(e) = webview.load_url(url) {
                        eprintln!("warning: {e}");
                    }
                }
                Event::UserEvent(Err(e)) => {
                    let _ = webview.load_html(&page(&format!("lair couldn't start: {e:#}")));
                    failed = Some(e);
                }
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
                _ => {}
            }
        });
        failed.map_or(Ok(()), Err)
    }

    #[cfg(target_os = "macos")]
    fn mac_menu() -> Result<muda::Menu> {
        use muda::{Menu, PredefinedMenuItem as Item, Submenu};
        let app = Submenu::with_items(
            "lair",
            true,
            &[
                &Item::about(None, None),
                &Item::separator(),
                &Item::hide(None),
                &Item::hide_others(None),
                &Item::separator(),
                &Item::quit(None),
            ],
        )?;
        let edit = Submenu::with_items(
            "Edit",
            true,
            &[
                &Item::undo(None),
                &Item::redo(None),
                &Item::separator(),
                &Item::cut(None),
                &Item::copy(None),
                &Item::paste(None),
                &Item::select_all(None),
            ],
        )?;
        let window = Submenu::with_items(
            "Window",
            true,
            &[&Item::minimize(None), &Item::fullscreen(None), &Item::close_window(None)],
        )?;
        Ok(Menu::with_items(&[&app, &edit, &window])?)
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn only_the_local_ui_stays_in_the_window() {
            let origin = "http://127.0.0.1:8080";
            assert!(super::stays(origin, "http://127.0.0.1:8080"));
            assert!(super::stays(origin, "http://127.0.0.1:8080/#settings"));
            assert!(super::stays(origin, "about:blank"));
            assert!(!super::stays(origin, "http://127.0.0.1:8080.evil.example/"));
        }
    }
}

/// Background service templates and OS installers (`systemd`, `launchd`, Windows Startup).
pub mod service {
    use super::*;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct ServiceConfig {
        pub exe: PathBuf,
        pub host: String,
        pub port: u16,
        pub data: Option<PathBuf>,
    }

    fn serve_args(cfg: &ServiceConfig) -> Vec<String> {
        let mut args = vec!["serve".into(), "--host".into(), cfg.host.clone(), "--port".into(), cfg.port.to_string()];
        if let Some(data) = &cfg.data {
            args.push("--data".into());
            args.push(data.to_string_lossy().into_owned());
        }
        args
    }

    /// Quotes one token for a systemd `ExecStart=` line and escapes systemd specifiers (`%`, `$`).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn systemd_quote(s: &str) -> String {
        let needs_quotes = s.is_empty() || s.chars().any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ';'));
        let mut out = String::with_capacity(s.len() + 2);
        if needs_quotes {
            out.push('"');
        }
        for c in s.chars() {
            match c {
                '%' => out.push_str("%%"),
                '$' => out.push_str("$$"),
                '\\' if needs_quotes => out.push_str("\\\\"),
                '"' if needs_quotes => out.push_str("\\\""),
                '\r' | '\n' => {}
                _ => out.push(c),
            }
        }
        if needs_quotes {
            out.push('"');
        }
        out
    }

    /// Quotes one token for a freedesktop `.desktop` `Exec=` value.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn desktop_exec_quote(s: &str) -> String {
        let needs_quotes = s.is_empty()
            || s.chars().any(|c| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '\\' | '>' | '<' | '~' | '|' | '&' | ';' | '$' | '*' | '?' | '#' | '(' | ')' | '`'
                    )
            });
        let mut out = String::with_capacity(s.len() + 2);
        if needs_quotes {
            out.push('"');
        }
        for c in s.chars() {
            match c {
                '%' => out.push_str("%%"),
                // `.desktop` string values unescape `\` before `Exec` parses quotes, so escapes are doubled.
                '\\' if needs_quotes => out.push_str("\\\\\\\\"),
                '"' | '`' | '$' if needs_quotes => {
                    out.push_str("\\\\");
                    out.push(c);
                }
                '\r' | '\n' => {}
                _ => out.push(c),
            }
        }
        if needs_quotes {
            out.push('"');
        }
        out
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn xml_escape(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                '"' => out.push_str("&quot;"),
                '\'' => out.push_str("&apos;"),
                _ => out.push(c),
            }
        }
        out
    }

    /// Formats one argument for Windows `CommandLineToArgvW`, always quoting when `force_quote` is set.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    fn win_cmd_quote(s: &str, force_quote: bool) -> String {
        let needs_quotes = force_quote || s.is_empty() || s.chars().any(|c| c.is_whitespace() || c == '"');
        if !needs_quotes {
            return s.to_owned();
        }
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        let mut backslashes = 0usize;
        for c in s.chars() {
            match c {
                '\\' => backslashes += 1,
                '"' => {
                    for _ in 0..(backslashes * 2 + 1) {
                        out.push('\\');
                    }
                    out.push('"');
                    backslashes = 0;
                }
                '\r' | '\n' => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    backslashes = 0;
                }
                _ => {
                    for _ in 0..backslashes {
                        out.push('\\');
                    }
                    out.push(c);
                    backslashes = 0;
                }
            }
        }
        for _ in 0..(backslashes * 2) {
            out.push('\\');
        }
        out.push('"');
        out
    }

    /// Escapes a command string for inclusion inside a VBScript `"..."` literal.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    fn vbs_escape(s: &str) -> String {
        s.chars()
            .filter(|c| !matches!(c, '\r' | '\n'))
            .flat_map(|c| if c == '"' { ['"', '"'].into_iter().take(2) } else { [c, '\0'].into_iter().take(1) })
            .collect()
    }

    /// User-level systemd unit (`~/.config/systemd/user/lair.service`).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn systemd_unit(cfg: &ServiceConfig) -> String {
        let mut parts = vec![systemd_quote(&cfg.exe.to_string_lossy())];
        parts.extend(serve_args(cfg).into_iter().map(|a| systemd_quote(&a)));
        let exec = parts.join(" ");
        format!(
            "[Unit]\n\
             Description=lair local AI server\n\
             After=network.target\n\
             \n\
             [Service]\n\
             Type=simple\n\
             ExecStart={exec}\n\
             Restart=on-failure\n\
             RestartSec=5\n\
             \n\
             [Install]\n\
             WantedBy=default.target\n"
        )
    }

    /// Freedesktop application launcher (`~/.local/share/applications/lair.desktop`) running `lair app`.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn desktop_entry(exe: &Path) -> String {
        let cmd = desktop_exec_quote(&exe.to_string_lossy());
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=lair\n\
             Comment=Your own AI on your own hardware\n\
             Exec={cmd} app\n\
             Icon=lair\n\
             Terminal=false\n\
             Categories=Utility;Development;\n\
             StartupNotify=true\n"
        )
    }

    /// macOS LaunchAgent property list (`~/Library/LaunchAgents/dev.lair.server.plist`).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn launchd_plist(cfg: &ServiceConfig) -> String {
        // launchd does not expand `~`, so resolve `$HOME` when available.
        let log_path = match std::env::var("HOME") {
            Ok(home) if !home.is_empty() => format!("{home}/Library/Logs/lair.log"),
            _ => "~/Library/Logs/lair.log".to_owned(),
        };
        launchd_plist_with_log(cfg, &log_path)
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn launchd_plist_with_log(cfg: &ServiceConfig, log_path: &str) -> String {
        let mut items = vec![cfg.exe.to_string_lossy().into_owned()];
        items.extend(serve_args(cfg));
        let args_xml: String = items.iter().map(|a| format!("        <string>{}</string>\n", xml_escape(a))).collect();
        let log = xml_escape(log_path);
        format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
                "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" ",
                "\"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
                "<plist version=\"1.0\">\n",
                "<dict>\n",
                "    <key>Label</key>\n",
                "    <string>dev.lair.server</string>\n",
                "    <key>ProgramArguments</key>\n",
                "    <array>\n",
                "{args_xml}",
                "    </array>\n",
                "    <key>RunAtLoad</key>\n",
                "    <true/>\n",
                "    <key>KeepAlive</key>\n",
                "    <true/>\n",
                "    <key>StandardOutPath</key>\n",
                "    <string>{log}</string>\n",
                "    <key>StandardErrorPath</key>\n",
                "    <string>{log}</string>\n",
                "</dict>\n",
                "</plist>\n",
            ),
            args_xml = args_xml,
            log = log,
        )
    }

    /// Hidden Windows Startup launcher (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup\lair.vbs`).
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn windows_vbs(cfg: &ServiceConfig) -> String {
        let mut parts = vec![win_cmd_quote(&cfg.exe.to_string_lossy(), true)];
        let args = serve_args(cfg);
        let mut after_data = false;
        for arg in args {
            parts.push(win_cmd_quote(&arg, after_data));
            after_data = arg == "--data";
        }
        let cmd = vbs_escape(&parts.join(" "));
        format!(
            "' Starts lair in the background at login without opening a console window.\r\n\
             Set sh = CreateObject(\"WScript.Shell\")\r\n\
             sh.Run \"{cmd}\", 0, False\r\n"
        )
    }

    /// Reads `--host` and `--port` from a saved service file so `status()` checks the right address.
    #[cfg_attr(not(any(target_os = "linux", target_os = "macos", target_os = "windows")), allow(dead_code))]
    pub(super) fn parse_host_port(content: &str) -> (String, u16) {
        let mut host = "127.0.0.1".to_owned();
        let mut port = 8080u16;
        let tokens: Vec<&str> = content
            .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | ','))
            .filter(|s| !s.is_empty() && *s != "string" && *s != "/string")
            .collect();
        for pair in tokens.windows(2) {
            if pair[0] == "--host" {
                host = pair[1].to_owned();
            } else if pair[0] == "--port"
                && let Ok(p) = pair[1].parse::<u16>()
            {
                port = p;
            }
        }
        (host, port)
    }

    #[cfg(target_os = "linux")]
    fn systemd_unit_path() -> Result<PathBuf> {
        let base = match std::env::var_os("XDG_CONFIG_HOME") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".config"),
        };
        Ok(base.join("systemd/user/lair.service"))
    }

    #[cfg(target_os = "linux")]
    fn desktop_entry_path() -> Result<PathBuf> {
        let base = match std::env::var_os("XDG_DATA_HOME") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".local/share"),
        };
        Ok(base.join("applications/lair.desktop"))
    }

    #[cfg(target_os = "macos")]
    fn launchd_plist_path() -> Result<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
        Ok(home.join("Library/LaunchAgents/dev.lair.server.plist"))
    }

    #[cfg(target_os = "windows")]
    fn windows_startup_path() -> Result<PathBuf> {
        let appdata = PathBuf::from(std::env::var_os("APPDATA").context("APPDATA is not set")?);
        Ok(appdata.join(r"Microsoft\Windows\Start Menu\Programs\Startup\lair.vbs"))
    }

    #[cfg_attr(not(any(target_os = "linux", target_os = "macos", target_os = "windows")), allow(dead_code))]
    fn write_file(path: &Path, contents: &str) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))
    }

    /// Installs `lair serve` as a background service that starts at login.
    pub fn install(cfg: &ServiceConfig) -> Result<String> {
        #[cfg(target_os = "linux")]
        {
            let unit_path = systemd_unit_path()?;
            write_file(&unit_path, &systemd_unit(cfg))?;
            let desktop_path = desktop_entry_path()?;
            write_file(&desktop_path, &desktop_entry(&cfg.exe))?;
            let url = ui_url(&cfg.host, cfg.port);

            let reload = Command::new("systemctl").args(["--user", "daemon-reload"]).status();
            let enabled = reload.ok().is_some_and(|s| s.success())
                && Command::new("systemctl")
                    .args(["--user", "enable", "--now", "lair.service"])
                    .status()
                    .ok()
                    .is_some_and(|s| s.success());
            if enabled {
                Ok(format!(
                    "Installed background service at {}\nInstalled app launcher at {}\nlair is running at {url} and will start automatically at login.",
                    unit_path.display(),
                    desktop_path.display(),
                ))
            } else {
                Ok(format!(
                    "Wrote systemd unit to {}\nWrote app launcher to {}\n\
                     Couldn't reach `systemctl --user` (common in containers or headless shells).\n\
                     To enable it manually when systemd is running:\n  \
                     systemctl --user daemon-reload && systemctl --user enable --now lair.service",
                    unit_path.display(),
                    desktop_path.display(),
                ))
            }
        }

        #[cfg(target_os = "macos")]
        {
            let plist_path = launchd_plist_path()?;
            if let Some(home) = std::env::var_os("HOME") {
                let _ = std::fs::create_dir_all(PathBuf::from(home).join("Library/Logs"));
            }
            write_file(&plist_path, &launchd_plist(cfg))?;
            let path_str = plist_path.to_string_lossy().into_owned();
            // Unload first so re-running `install` picks up changed flags cleanly.
            let _ = Command::new("launchctl")
                .args(["unload", &path_str])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let loaded =
                Command::new("launchctl").args(["load", "-w", &path_str]).status().ok().is_some_and(|s| s.success());
            let url = ui_url(&cfg.host, cfg.port);
            if loaded {
                Ok(format!(
                    "Installed LaunchAgent at {}\nlair is running at {url} and will start automatically at login.\nLogs: ~/Library/Logs/lair.log",
                    plist_path.display(),
                ))
            } else {
                Ok(format!(
                    "Wrote LaunchAgent to {}\nCouldn't load it with `launchctl`; start it manually with:\n  launchctl load -w \"{}\"",
                    plist_path.display(),
                    plist_path.display(),
                ))
            }
        }

        #[cfg(target_os = "windows")]
        {
            let vbs_path = windows_startup_path()?;
            write_file(&vbs_path, &windows_vbs(cfg))?;
            let url = ui_url(&cfg.host, cfg.port);
            let path_str = vbs_path.to_string_lossy().into_owned();
            let started = is_listening_sync(&cfg.host, cfg.port) || spawn_detached("wscript.exe", &[&path_str]).is_ok();
            if started {
                Ok(format!(
                    "Installed Startup launcher at {}\nlair is starting in the background at {url} and will start automatically at login.",
                    vbs_path.display(),
                ))
            } else {
                Ok(format!(
                    "Wrote Startup launcher to {}\nIt will start automatically next time you sign in, or double-click it to start now.",
                    vbs_path.display(),
                ))
            }
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = cfg;
            bail!("background services aren't supported on this OS; run `lair serve` directly")
        }
    }

    /// Stops and removes the installed background service.
    pub fn uninstall() -> Result<String> {
        #[cfg(target_os = "linux")]
        {
            let unit_path = systemd_unit_path()?;
            let desktop_path = desktop_entry_path()?;
            let _ = Command::new("systemctl")
                .args(["--user", "disable", "--now", "lair.service"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let mut removed = Vec::new();
            for path in [&unit_path, &desktop_path] {
                if path.exists() {
                    std::fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
                    removed.push(path.display().to_string());
                }
            }
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if removed.is_empty() {
                Ok("No lair background service was installed.".into())
            } else {
                Ok(format!("Removed lair background service:\n  {}", removed.join("\n  ")))
            }
        }

        #[cfg(target_os = "macos")]
        {
            let plist_path = launchd_plist_path()?;
            if !plist_path.exists() {
                return Ok("No lair LaunchAgent was installed.".into());
            }
            let path_str = plist_path.to_string_lossy().into_owned();
            let _ = Command::new("launchctl")
                .args(["unload", "-w", &path_str])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            std::fs::remove_file(&plist_path).with_context(|| format!("removing {}", plist_path.display()))?;
            Ok(format!("Stopped and removed LaunchAgent at {}", plist_path.display()))
        }

        #[cfg(target_os = "windows")]
        {
            let vbs_path = windows_startup_path()?;
            if !vbs_path.exists() {
                return Ok("No lair Startup launcher was installed.".into());
            }
            std::fs::remove_file(&vbs_path).with_context(|| format!("removing {}", vbs_path.display()))?;
            Ok(format!(
                "Removed Startup launcher at {}\nlair will no longer start at login. If it's still running now, stop it from Task Manager.",
                vbs_path.display(),
            ))
        }

        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            bail!("background services aren't supported on this OS")
        }
    }

    /// Reports whether the background service is installed and whether `lair` is currently listening.
    pub fn status() -> Result<String> {
        #[cfg(target_os = "linux")]
        let (path, detail) = {
            let path = systemd_unit_path()?;
            let active = Command::new("systemctl")
                .args(["--user", "is-active", "lair.service"])
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .filter(|s| !s.is_empty());
            (path, active.map(|s| format!("systemd: {s}")))
        };

        #[cfg(target_os = "macos")]
        let (path, detail) = {
            let path = launchd_plist_path()?;
            let loaded = Command::new("launchctl")
                .args(["list", "dev.lair.server"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .ok()
                .is_some_and(|s| s.success());
            let detail = path.exists().then(|| if loaded { "launchd: loaded" } else { "launchd: unloaded" }.to_owned());
            (path, detail)
        };

        #[cfg(target_os = "windows")]
        let (path, detail): (PathBuf, Option<String>) = (windows_startup_path()?, None);

        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let listening = is_listening_sync("127.0.0.1", 8080);
            let server_line = if listening {
                "Server:  listening at http://127.0.0.1:8080"
            } else {
                "Server:  not listening on 127.0.0.1:8080"
            };
            return Ok(format!("Service: unsupported on this OS\n{server_line}"));
        }

        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            let installed = path.exists();
            let (host, port) = if installed {
                std::fs::read_to_string(&path)
                    .map(|s| parse_host_port(&s))
                    .unwrap_or_else(|_| ("127.0.0.1".into(), 8080))
            } else {
                ("127.0.0.1".into(), 8080)
            };
            let url = ui_url(&host, port);
            let listening = is_listening_sync(&host, port);
            let mut lines = vec![if installed {
                format!("Service: installed ({})", path.display())
            } else {
                "Service: not installed".into()
            }];
            if let Some(d) = detail {
                lines.push(format!("State:   {d}"));
            }
            lines.push(if listening {
                format!("Server:  listening at {url}")
            } else {
                format!("Server:  not listening on {host}:{port}")
            });
            Ok(lines.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::service::{ServiceConfig, desktop_entry, launchd_plist, systemd_unit, windows_vbs};
    use super::*;

    fn sample_cfg() -> ServiceConfig {
        ServiceConfig {
            exe: PathBuf::from("/home/alice/.local/bin/lair"),
            host: "127.0.0.1".into(),
            port: 8080,
            data: None,
        }
    }

    #[test]
    fn app_url_carries_the_folder_encoded() {
        assert_eq!(app_url("0.0.0.0", 8080, None), "http://127.0.0.1:8080");
        assert_eq!(
            app_url("127.0.0.1", 8080, Some(Path::new("/home/me/my app&co"))),
            "http://127.0.0.1:8080/?folder=%2Fhome%2Fme%2Fmy+app%26co"
        );
    }

    #[test]
    fn ui_url_maps_wildcards_and_brackets_ipv6() {
        assert_eq!(ui_url("0.0.0.0", 8080), "http://127.0.0.1:8080");
        assert_eq!(ui_url("::", 8080), "http://127.0.0.1:8080");
        assert_eq!(ui_url("[::]", 9000), "http://127.0.0.1:9000");
        assert_eq!(ui_url("", 8080), "http://127.0.0.1:8080");
        assert_eq!(ui_url(" 0.0.0.0 ", 8080), "http://127.0.0.1:8080");
        assert_eq!(ui_url("127.0.0.1", 8080), "http://127.0.0.1:8080");
        assert_eq!(ui_url("localhost", 3000), "http://localhost:3000");
        assert_eq!(ui_url("::1", 8080), "http://[::1]:8080");
        assert_eq!(ui_url("[::1]", 8080), "http://[::1]:8080");
        assert_eq!(ui_url("192.168.1.42", 11434), "http://192.168.1.42:11434");
    }

    #[test]
    fn open_browser_rejects_bad_urls_before_spawning() {
        assert!(open_browser("file:///etc/passwd").is_err());
        assert!(open_browser("javascript:alert(1)").is_err());
        assert!(open_browser("http://127.0.0.1:8080/ bad").is_err());
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        assert!(open_app_window("javascript:alert(1)").is_err());
    }

    #[test]
    fn validate_url_rejects_bad_schemes_and_whitespace() {
        assert!(validate_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_url("https://lair.local/#config").is_ok());
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("http://127.0.0.1:8080/ bad").is_err());
        assert!(validate_url("http://127.0.0.1:8080/\n").is_err());
    }

    /// On every OS: the app window hands the links of cited sources to the default browser.
    #[test]
    fn links_with_a_query_or_percent_escapes_open() {
        assert!(validate_url("https://example.com/?a=1&b=2").is_ok());
        assert!(validate_url("https://pt.wikipedia.org/wiki/Intelig%C3%AAncia_(x)!").is_ok());
        assert!(validate_url("https://example.com/\"&calc").is_err());
    }

    #[test]
    fn systemd_unit_quotes_paths_and_specifiers() {
        let plain = systemd_unit(&sample_cfg());
        assert!(plain.contains("ExecStart=/home/alice/.local/bin/lair serve --host 127.0.0.1 --port 8080\n"));
        assert!(plain.contains("Restart=on-failure\n"));
        assert!(plain.contains("WantedBy=default.target\n"));

        let cfg = ServiceConfig {
            exe: PathBuf::from("/opt/my apps/100%$lair/lair"),
            host: "0.0.0.0".into(),
            port: 9090,
            data: Some(PathBuf::from("/var/lib/lair \"data\"")),
        };
        let unit = systemd_unit(&cfg);
        assert!(unit.contains(
            "ExecStart=\"/opt/my apps/100%%$$lair/lair\" serve --host 0.0.0.0 --port 9090 --data \"/var/lib/lair \\\"data\\\"\"\n"
        ));
    }

    #[test]
    fn desktop_entry_runs_lair_app_and_quotes_spaces() {
        let plain = desktop_entry(Path::new("/home/alice/.local/bin/lair"));
        assert!(plain.contains("[Desktop Entry]\n"));
        assert!(plain.contains("Exec=/home/alice/.local/bin/lair app\n"));
        assert!(plain.contains("Terminal=false\n"));

        let spaced = desktop_entry(Path::new("/home/alice/my apps/100%$lair"));
        assert!(spaced.contains("Exec=\"/home/alice/my apps/100%%\\\\$lair\" app\n"));

        let quoted = desktop_entry(Path::new(r#"/opt/a"b\c/lair"#));
        assert!(quoted.contains("Exec=\"/opt/a\\\\\"b\\\\\\\\c/lair\" app\n"));
    }

    #[test]
    fn launchd_plist_escapes_xml_and_sets_keepalive() {
        let cfg = ServiceConfig {
            exe: PathBuf::from("/Users/a&b/<lair>/lair"),
            host: "127.0.0.1".into(),
            port: 8081,
            data: Some(PathBuf::from("/Users/a&b/\"data\"/'store'")),
        };
        let plist = launchd_plist(&cfg);
        assert!(plist.contains("<string>dev.lair.server</string>"));
        assert!(plist.contains("<key>RunAtLoad</key>\n    <true/>"));
        assert!(plist.contains("<key>KeepAlive</key>\n    <true/>"));
        assert!(plist.contains("Library/Logs/lair.log</string>"));
        assert!(plist.contains("<string>/Users/a&amp;b/&lt;lair&gt;/lair</string>"));
        assert!(plist.contains("<string>--port</string>\n        <string>8081</string>"));
        assert!(plist.contains("<string>/Users/a&amp;b/&quot;data&quot;/&apos;store&apos;</string>"));

        let custom_log = service::launchd_plist_with_log(&cfg, "/Users/a&b/Library/Logs/lair.log");
        assert!(custom_log.contains("<string>/Users/a&amp;b/Library/Logs/lair.log</string>"));
    }

    #[test]
    fn windows_vbs_runs_hidden_and_escapes_quotes_and_backslashes() {
        let cfg = ServiceConfig {
            exe: PathBuf::from(r"C:\Program Files\lair\lair.exe"),
            host: "127.0.0.1".into(),
            port: 8080,
            data: None,
        };
        let vbs = windows_vbs(&cfg);
        assert!(vbs.contains("CreateObject(\"WScript.Shell\")"));
        assert!(
            vbs.contains(r#"sh.Run """C:\Program Files\lair\lair.exe"" serve --host 127.0.0.1 --port 8080", 0, False"#)
        );

        let tricky = ServiceConfig {
            exe: PathBuf::from(r#"C:\My "Apps"\lair.exe"#),
            host: "0.0.0.0".into(),
            port: 9000,
            data: Some(PathBuf::from(r"D:\lair data\")),
        };
        let vbs_tricky = windows_vbs(&tricky);
        assert!(vbs_tricky.contains(
            r#""""C:\My \""Apps\""\lair.exe"" serve --host 0.0.0.0 --port 9000 --data ""D:\lair data\\""", 0, False"#
        ));
    }

    #[test]
    fn parse_host_port_reads_every_service_format() {
        let cfg = ServiceConfig {
            exe: PathBuf::from("/usr/local/bin/lair"),
            host: "0.0.0.0".into(),
            port: 9123,
            data: Some(PathBuf::from("/tmp/lair")),
        };
        for rendered in [systemd_unit(&cfg), launchd_plist(&cfg), windows_vbs(&cfg)] {
            assert_eq!(service::parse_host_port(&rendered), ("0.0.0.0".into(), 9123));
        }
        assert_eq!(service::parse_host_port("unrelated"), ("127.0.0.1".into(), 8080));
    }

    #[tokio::test]
    async fn is_listening_and_wait_ready_detect_ephemeral_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_listening("127.0.0.1", port).await);
        assert!(is_listening("0.0.0.0", port).await, "wildcard host checks loopback");
        assert!(is_listening_sync("127.0.0.1", port));
        assert!(wait_ready("127.0.0.1", port, Duration::from_millis(500)).await);

        // Dropping the listener frees the port for a test running in parallel to bind; a socket bound
        // without listening keeps it taken while connections to it are refused.
        drop(listener);
        let reserved = tokio::net::TcpSocket::new_v4().unwrap();
        reserved.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let port = reserved.local_addr().unwrap().port();
        assert!(!is_listening("127.0.0.1", port).await);
        assert!(!is_listening_sync("127.0.0.1", port));
        assert!(!wait_ready("127.0.0.1", port, Duration::from_millis(120)).await);
    }

    #[tokio::test]
    async fn wait_ready_succeeds_once_listener_binds() {
        // Reserve an ephemeral port, drop it briefly, then re-bind from a background task.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);

        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _bound = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(400)).await;
        });

        assert!(wait_ready("127.0.0.1", port, Duration::from_secs(2)).await);
        handle.await.unwrap();
    }
}
