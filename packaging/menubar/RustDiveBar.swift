// RustDive menu bar — the surface both competitors ship.
//
// Why Swift and not a Rust UI framework: the whole interaction is three seconds
// long. A status item, a popover, four numbers and one switch. GPUI (Apache-2.0
// since December 2026) or Floem (MIT) could draw this, but each brings a window
// system, a text stack and a dependency tree to a bundle that is 2 MB because it
// has no foreign crate. SwiftUI is already in this bundle for speech, and the
// thing talks to the service over the same socket the CLI uses — so this file
// contains no decision about safety, only about presentation.
//
// What it must never do: act on its own. Every button is a request to the
// service, and the service is where the brake and the gate live.

import AppKit
import Darwin
import SwiftUI

// MARK: - The service

/// The socket the service listens on. Same rule as `serve::socket_path`:
/// TMPDIR, else the user's cache directory, never a shared /tmp.
func socketPath() -> String {
    if let dir = ProcessInfo.processInfo.environment["TMPDIR"], !dir.isEmpty {
        return dir + "/rustdive.sock"
    }
    let home = ProcessInfo.processInfo.environment["HOME"] ?? "/tmp"
    return home + "/Library/Caches/rustdive/rustdive.sock"
}

/// One request, one answer. `nil` means: no service, or no answer in time.
func ask(_ request: [String: Any]) -> [String: Any]? {
    let path = socketPath()
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    defer { close(fd) }

    var timeout = timeval(tv_sec: 2, tv_usec: 0)
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    if bytes.count >= MemoryLayout.size(ofValue: addr.sun_path) { return nil }
    withUnsafeMutableBytes(of: &addr.sun_path) { raw in
        for (i, b) in bytes.enumerated() { raw[i] = b }
    }
    let size = socklen_t(MemoryLayout<sockaddr_un>.size)
    let connected = withUnsafePointer(to: &addr) { p in
        p.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, size) }
    }
    if connected != 0 { return nil }

    guard let data = try? JSONSerialization.data(withJSONObject: request) else { return nil }
    var line = data
    line.append(0x0A)
    let sent = line.withUnsafeBytes { write(fd, $0.baseAddress, $0.count) }
    if sent <= 0 { return nil }

    var buffer = [UInt8](repeating: 0, count: 65536)
    var collected = Data()
    while true {
        let n = read(fd, &buffer, buffer.count)
        if n <= 0 { break }
        collected.append(contentsOf: buffer[0..<n])
        if collected.contains(0x0A) { break }
    }
    let text = String(data: collected, encoding: .utf8)?
        .split(separator: "\n").first.map(String.init) ?? ""
    return (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any]
}

// MARK: - State

struct Facts {
    var reachable = false
    var roundMs = 0.0
    var brake = false
    var brakeReason = ""
    var captures = 0
    var accessibility = false
    var screen = false
    var version = "—"
    var chat: String?
    var chatSource = ""
}

final class Model: ObservableObject {
    @Published var facts = Facts()

    func refresh() {
        let t0 = Date()
        let ping = ask(["op": "ping"])
        let round = Date().timeIntervalSince(t0) * 1000
        let stopped = ask(["op": "stopped"])
        let trust = ask(["op": "trust"])

        var f = Facts()
        f.reachable = ping != nil
        f.roundMs = (round * 10).rounded() / 10
        f.version = ping?["version"] as? String ?? "—"
        f.captures = ping?["captures"] as? Int ?? 0
        f.brake = stopped?["stopped"] as? Bool ?? false
        f.brakeReason = stopped?["reason"] as? String ?? ""
        f.accessibility = trust?["accessibility"] as? Bool ?? false
        f.screen = trust?["screen_recording"] as? Bool ?? false
        let chat = chatModel()
        f.chat = chat?.0
        f.chatSource = chat?.1 ?? ""
        facts = f
    }

    /// The chat role from the config file. Not from the service: the service does
    /// not report models, and inventing a number here would be the one thing this
    /// window must not do.
    func chatModel() -> (String, String)? {
        let home = ProcessInfo.processInfo.environment["HOME"] ?? ""
        let path = home + "/Library/Application Support/rustdive/config.json"
        guard let data = FileManager.default.contents(atPath: path),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let llm = json["llm"] as? [String: Any],
              let model = llm["model"] as? String
        else { return nil }
        let url = llm["url"] as? String ?? ""
        return ("\(url) · \(model)", "from config")
    }

    func setBrake(_ on: Bool) {
        _ = ask(["op": "stop", "clear": !on])
        refresh()
    }
}

// MARK: - The panel

struct Panel: View {
    @ObservedObject var model: Model
    @Environment(\.colorScheme) private var scheme

    private var fg: Color { scheme == .dark ? .white : .black }
    private var dim: Color { fg.opacity(0.55) }
    private var line: Color { fg.opacity(0.12) }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            header
            brakeRow
            Divider().opacity(0.4)
            facts
            Divider().opacity(0.4)
            footer
        }
        .padding(16)
        .frame(width: 320)
        .background(.ultraThinMaterial)
    }

    private var header: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(model.facts.reachable ? Color.green : Color.red)
                .frame(width: 8, height: 8)
            Text("RustDive").font(.system(size: 13, weight: .semibold))
            Spacer()
            Text(model.facts.reachable ? String(format: "%.1f ms", model.facts.roundMs) : "offline")
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(dim)
            Text(model.facts.version).font(.system(size: 11, design: .monospaced)).foregroundStyle(dim)
        }
    }

    private var brakeRow: some View {
        Button(action: { model.setBrake(!model.facts.brake) }) {
            HStack(spacing: 10) {
                Image(systemName: model.facts.brake ? "pause.circle.fill" : "play.circle.fill")
                    .font(.system(size: 22))
                    .foregroundStyle(model.facts.brake ? .red : .green)
                VStack(alignment: .leading, spacing: 1) {
                    Text(model.facts.brake ? "Stopped" : "Running")
                        .font(.system(size: 14, weight: .semibold))
                    Text(model.facts.brake ? "Release and let it act again" : "Stop every keystroke and press")
                        .font(.system(size: 11))
                        .foregroundStyle(dim)
                }
                Spacer()
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 9).fill(fg.opacity(0.06)))
        }
        .buttonStyle(.plain)
    }

    private var facts: some View {
        VStack(alignment: .leading, spacing: 7) {
            row("Accessibility", model.facts.accessibility ? "granted" : "missing",
                model.facts.accessibility ? .green : .red)
            row("Screen recording", model.facts.screen ? "granted" : "not granted", dim)
            row("Captures", "\(model.facts.captures)", dim)
            row("Ranking", "local · embeddinggemma", dim)
            row("Chat", model.facts.chat ?? "not configured", model.facts.chat == nil ? dim : fg.opacity(0.85))
        }
    }

    private func row(_ label: String, _ value: String, _ color: Color) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(label).font(.system(size: 11)).foregroundStyle(dim).frame(width: 108, alignment: .leading)
            Text(value)
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(color)
                .lineLimit(2)
                .truncationMode(.middle)
            Spacer(minLength: 0)
        }
    }

    private var footer: some View {
        HStack(spacing: 8) {
            Button("Open window") {
                let url = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/rustdive-ui")
                NSWorkspace.shared.open(url)
            }
            .buttonStyle(.bordered)
            .controlSize(.small)
            Spacer()
            Button("Quit") { NSApp.terminate(nil) }
                .buttonStyle(.bordered)
                .controlSize(.small)
        }
    }
}

// MARK: - The status item

final class Bar: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    private var item: NSStatusItem!
    private var popover: NSPopover!
    private let model = Model()
    private var timer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.accessory)

        item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
        if let button = item.button {
            button.image = NSImage(systemSymbolName: "circle.hexagongrid.fill",
                                  accessibilityDescription: "RustDive")
            button.image?.isTemplate = true
            button.action = #selector(toggle)
            button.target = self
        }

        popover = NSPopover()
        popover.behavior = .transient
        popover.contentViewController = NSHostingController(rootView: Panel(model: model))
        popover.delegate = self

        model.refresh()
        timer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            self?.model.refresh()
        }

        // Shown once at start: a menu bar icon nobody notices is a feature nobody
        // finds. After the first look it behaves like every other one.
        show()
    }

    @objc private func toggle() {
        if popover.isShown { popover.performClose(nil) } else { show() }
    }

    private func show() {
        guard let button = item.button else { return }
        model.refresh()
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        NSApp.activate(ignoringOtherApps: true)
    }
}

@main
struct Entry {
    /// Held for the life of the process: a delegate that is only referenced by a
    /// local variable is released and the menu bar item disappears.
    static var bar: Bar?

    static func main() {
        let app = NSApplication.shared
        let instance = Bar()
        bar = instance
        app.delegate = instance
        app.run()
    }
}
