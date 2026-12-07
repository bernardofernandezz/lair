// Minimal macOS menu bar app for lair — zero third-party dependencies (AppKit + Darwin only).
// Build a standalone lair.app bundle with ./build-app.sh.

import Cocoa
import Darwin

final class AppDelegate: NSObject, NSApplicationDelegate {
    private var statusItem: NSStatusItem!
    private var statusMenuItem: NSMenuItem!
    private var toggleMenuItem: NSMenuItem!
    private var timer: Timer?
    private var serverProcess: Process?

    private let host: String = {
        let env = ProcessInfo.processInfo.environment["LAIR_HOST"]?.trimmingCharacters(in: .whitespacesAndNewlines)
        return (env?.isEmpty == false) ? env! : "127.0.0.1"
    }()

    private let port: UInt16 = {
        if let raw = ProcessInfo.processInfo.environment["LAIR_PORT"], let parsed = UInt16(raw), parsed > 0 {
            return parsed
        }
        return 8080
    }()

    private var connectHost: String {
        switch host {
        case "", "0.0.0.0", "::", "[::]": return "127.0.0.1"
        default: return host
        }
    }

    private var uiURL: URL { URL(string: "http://\(connectHost):\(port)")! }
    private var configURL: URL { URL(string: "http://\(connectHost):\(port)/#config")! }
    private var apiURLString: String { "http://\(connectHost):\(port)/v1" }

    func applicationDidFinishLaunching(_ notification: Notification) {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        buildMenu()
        startServerIfNeeded()
        refreshStatus()

        timer = Timer.scheduledTimer(withTimeInterval: 3.0, repeats: true) { [weak self] _ in
            self?.refreshStatus()
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        timer?.invalidate()
        stopOwnedServer()
    }

    private func buildMenu() {
        let menu = NSMenu()

        statusMenuItem = NSMenuItem(title: "lair — Checking…", action: nil, keyEquivalent: "")
        statusMenuItem.isEnabled = false
        menu.addItem(statusMenuItem)

        menu.addItem(.separator())

        let openItem = NSMenuItem(title: "Open lair", action: #selector(openUI), keyEquivalent: "o")
        openItem.target = self
        menu.addItem(openItem)

        let modelsItem = NSMenuItem(title: "Models & Settings", action: #selector(openModels), keyEquivalent: ",")
        modelsItem.target = self
        menu.addItem(modelsItem)

        menu.addItem(.separator())

        toggleMenuItem = NSMenuItem(title: "Start Server", action: #selector(toggleServer), keyEquivalent: "")
        toggleMenuItem.target = self
        menu.addItem(toggleMenuItem)

        let copyItem = NSMenuItem(title: "Copy API URL", action: #selector(copyAPIURL), keyEquivalent: "c")
        copyItem.target = self
        menu.addItem(copyItem)

        menu.addItem(.separator())

        let quitItem = NSMenuItem(title: "Quit lair", action: #selector(quitApp), keyEquivalent: "q")
        quitItem.target = self
        menu.addItem(quitItem)

        statusItem.menu = menu
    }

    private func findLairBinary() -> String? {
        let fm = FileManager.default
        if let explicit = ProcessInfo.processInfo.environment["LAIR_BIN"], fm.isExecutableFile(atPath: explicit) {
            return explicit
        }
        let home = NSHomeDirectory()
        var candidates = [
            "\(home)/.local/bin/lair",
            "/opt/homebrew/bin/lair",
            "/usr/local/bin/lair",
        ]
        if let pathEnv = ProcessInfo.processInfo.environment["PATH"] {
            for dir in pathEnv.split(separator: ":") {
                candidates.append("\(dir)/lair")
            }
        }
        return candidates.first { fm.isExecutableFile(atPath: $0) }
    }

    /// Quick 300 ms non-blocking TCP connect check so the UI thread never stalls.
    private func isListening() -> Bool {
        let fd = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard fd >= 0 else { return false }
        defer { Darwin.close(fd) }

        let flags = Darwin.fcntl(fd, F_GETFL, 0)
        _ = Darwin.fcntl(fd, F_SETFL, flags | O_NONBLOCK)

        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = port.bigEndian
        let probeHost = (connectHost == "localhost") ? "127.0.0.1" : connectHost
        guard Darwin.inet_pton(AF_INET, probeHost, &addr.sin_addr) == 1 else { return false }

        let res = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        if res == 0 { return true }
        guard errno == EINPROGRESS else { return false }

        var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
        guard Darwin.poll(&pfd, 1, 300) > 0 else { return false }

        var sockErr: Int32 = 0
        var len = socklen_t(MemoryLayout<Int32>.size)
        guard Darwin.getsockopt(fd, SOL_SOCKET, SO_ERROR, &sockErr, &len) == 0 else { return false }
        return sockErr == 0
    }

    private func startServerIfNeeded() {
        if isListening() { return }
        if let proc = serverProcess, proc.isRunning { return }
        guard let bin = findLairBinary() else {
            showAlert(
                title: "Couldn't find lair",
                message: "Install lair first (brew install bernardofernandezz/lair/lair or install.sh), then choose Start Server."
            )
            return
        }

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: bin)
        proc.arguments = ["serve", "--host", host, "--port", String(port)]

        // Write server output to ~/Library/Logs/lair.log so issues remain inspectable.
        let logsDir = "\(NSHomeDirectory())/Library/Logs"
        try? FileManager.default.createDirectory(atPath: logsDir, withIntermediateDirectories: true)
        let logPath = "\(logsDir)/lair.log"
        if !FileManager.default.fileExists(atPath: logPath) {
            FileManager.default.createFile(atPath: logPath, contents: nil)
        }
        if let logHandle = FileHandle(forWritingAtPath: logPath) {
            logHandle.seekToEndOfFile()
            proc.standardOutput = logHandle
            proc.standardError = logHandle
        }

        proc.terminationHandler = { [weak self] _ in
            DispatchQueue.main.async { self?.refreshStatus() }
        }

        do {
            try proc.run()
            serverProcess = proc
        } catch {
            showAlert(title: "Couldn't start lair", message: error.localizedDescription)
        }
    }

    private func stopOwnedServer() {
        guard let proc = serverProcess, proc.isRunning else {
            serverProcess = nil
            return
        }
        proc.terminate()
        let deadline = Date().addingTimeInterval(2.0)
        while proc.isRunning && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
        }
        if proc.isRunning {
            kill(proc.processIdentifier, SIGKILL)
        }
        serverProcess = nil
    }

    private func waitUntilReady(timeout: TimeInterval = 5.0) {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if isListening() { return }
            Thread.sleep(forTimeInterval: 0.1)
        }
    }

    /// Template icon adapts automatically to macOS light and dark menu bars: filled when running, hollow when stopped.
    private func makeMenuIcon(running: Bool) -> NSImage {
        let size = NSSize(width: 18, height: 18)
        let image = NSImage(size: size, flipped: false) { _ in
            NSColor.labelColor.setStroke()
            NSColor.labelColor.setFill()
            let outer = NSBezierPath(ovalIn: NSRect(x: 2.5, y: 2.5, width: 13, height: 13))
            outer.lineWidth = 1.6
            if running {
                outer.fill()
                // Subtle crescent highlight cut out of the pearl silhouette.
                NSGraphicsContext.saveGraphicsState()
                NSGraphicsContext.current?.compositingOperation = .clear
                let gleam = NSBezierPath(ovalIn: NSRect(x: 5.5, y: 9.5, width: 4.0, height: 3.0))
                gleam.fill()
                NSGraphicsContext.restoreGraphicsState()
            } else {
                outer.stroke()
            }
            return true
        }
        image.isTemplate = true
        return image
    }

    private func refreshStatus() {
        let running = isListening()
        statusItem.button?.image = makeMenuIcon(running: running)
        statusItem.button?.toolTip = running ? "lair — Running (:\(port))" : "lair — Stopped"
        statusMenuItem.title = running ? "lair — Running (:\(port))" : "lair — Stopped"
        toggleMenuItem.title = running ? "Stop Server" : "Start Server"
    }

    private func showAlert(title: String, message: String) {
        NSApp.activate(ignoringOtherApps: true)
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = message
        alert.alertStyle = .informational
        alert.runModal()
    }

    private func openWhenReady(_ url: URL) {
        if isListening() {
            NSWorkspace.shared.open(url)
            return
        }
        startServerIfNeeded()
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            self?.waitUntilReady()
            DispatchQueue.main.async {
                self?.refreshStatus()
                NSWorkspace.shared.open(url)
            }
        }
    }

    @objc private func openUI() {
        openWhenReady(uiURL)
    }

    @objc private func openModels() {
        openWhenReady(configURL)
    }

    @objc private func toggleServer() {
        if isListening() {
            if let proc = serverProcess, proc.isRunning {
                stopOwnedServer()
                refreshStatus()
            } else {
                showAlert(
                    title: "lair is managed elsewhere",
                    message: "The server on port \(port) wasn't started by this menu bar app (for example, it may be running via `lair service` or a terminal)."
                )
            }
        } else {
            startServerIfNeeded()
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.waitUntilReady()
                DispatchQueue.main.async { self?.refreshStatus() }
            }
        }
    }

    @objc private func copyAPIURL() {
        let pb = NSPasteboard.general
        pb.clearContents()
        pb.setString(apiURLString, forType: .string)
    }

    @objc private func quitApp() {
        stopOwnedServer()
        NSApp.terminate(nil)
    }
}

let app = NSApplication.shared
// Accessory policy keeps lair in the menu bar without adding a Dock icon.
app.setActivationPolicy(.accessory)
let delegate = AppDelegate()
app.delegate = delegate
app.run()
