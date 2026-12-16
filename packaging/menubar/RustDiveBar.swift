// RustDive menu bar and HUD — the surface that stays out of the way.
//
// A status item, a popover, a floating HUD that never takes focus, and three
// global hotkeys: stop, show, and push to talk. No Dock slot of its own and no
// main window; the window is `rustdive-ui`, this is what a person reaches for
// while another app is in front.
//
// Why the HUD must not activate: it hangs over the app RustDive is driving. An
// overlay that takes key focus would steal the very focus the next keystroke is
// meant for — the tool would break the thing it is doing. `.nonactivatingPanel`
// is therefore a correctness decision, not a style one.
//
// Why the stop key is global and needs no permission: `RegisterEventHotKey` is
// Carbon, and it works without Accessibility. A panic button that asks the user
// for a permission grant first is not a panic button.
//
// What this file must never do: decide anything about safety. Every action is a
// request over the same socket the CLI uses; the brake and the gate live in the
// service.

import AppKit
import Carbon.HIToolbox
import Darwin
import SwiftUI

/// Writes a line to stderr. A GUI app has no terminal; without this a
/// registration that failed is invisible.
func log(_ message: String) {
    FileHandle.standardError.write(Data(("rustdive-bar: " + message + "\n").utf8))
}

// MARK: - The service

/// Same rule as `serve::socket_path`: TMPDIR, else the user's cache directory.
func socketPath() -> String {
    if let dir = ProcessInfo.processInfo.environment["TMPDIR"], !dir.isEmpty {
        return dir + "/rustdive.sock"
    }
    let home = ProcessInfo.processInfo.environment["HOME"] ?? "/tmp"
    return home + "/Library/Caches/rustdive/rustdive.sock"
}

/// One request, one answer. `nil` means: no service, or no answer in time.
func ask(_ request: [String: Any]) -> [String: Any]? {
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    if fd < 0 { return nil }
    defer { close(fd) }

    var timeout = timeval(tv_sec: 2, tv_usec: 0)
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))

    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(socketPath().utf8)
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
}

final class Model: ObservableObject {
    @Published var facts = Facts()

    /// What the recognizer has heard so far. Filled while the person speaks, so
    /// the surface shows the words as they arrive — the behaviour the benchmark
    /// video shows, and the reason a transcript is drawn at all.
    @Published var transcript = ""
    @Published var listening = false
    /// What happened after "Run". Empty until something was run.
    @Published var runReport = ""

    private var talk: Talk?
    private var runner: Process?

    /// The frontmost app when the person started talking. Captured at that
    /// moment, not when Run is pressed: the HUD is a nonactivating panel, but a
    /// click in it can still change what the system calls frontmost, and a goal
    /// that lands in the wrong app is the one mistake this tool must not make.
    private var targetPid: Int32?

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
        f.chat = chatModel()
        facts = f
    }

    /// The chat role from the config file. The service does not report models, and
    /// a number invented here would be the one thing this surface must not do.
    func chatModel() -> String? {
        let home = ProcessInfo.processInfo.environment["HOME"] ?? ""
        let path = home + "/Library/Application Support/rustdive/config.json"
        guard let data = FileManager.default.contents(atPath: path),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let llm = json["llm"] as? [String: Any],
              let model = llm["model"] as? String
        else { return nil }
        return model
    }

    func setBrake(_ on: Bool) {
        let reply = ask(["op": "stop", "clear": !on])
        log("brake -> \(on), reply: \(reply.map { "\($0)" } ?? "none")")
        refresh()
    }

    /// Toggles from the state the service reports *now*, not from the one the
    /// last refresh saw. A cached flag that is a second old turns the second
    /// press of a panic key into a second stop.
    func toggleBrake() {
        let live = ask(["op": "stopped"])
        let stopped = live?["stopped"] as? Bool ?? facts.brake
        setBrake(!stopped)
    }

    // MARK: - Talking

    /// Starts listening once. A second press while the recognizer runs is
    /// ignored instead of opening a second stream: two recognizers on one
    /// microphone produce two answers to one sentence.
    func startTalking() {
        if listening { return }
        guard let cli = cliPath() else {
            runReport = "rustdive-cli not found next to the app"
            return
        }
        targetPid = NSWorkspace.shared.frontmostApplication?.processIdentifier
        transcript = ""
        runReport = ""
        listening = true

        let talk = Talk(cli: cli)
        talk.onPartial = { [weak self] text in
            guard let self else { return }
            // The empty partial is the recognizer attaching, not a word: it is
            // shown as "Listening…" and must not wipe what was already there.
            if !text.isEmpty { self.transcript = text }
        }
        talk.onFinal = { [weak self] text in
            guard let self else { return }
            self.listening = false
            guard !text.isEmpty else { return }
            self.transcript = text
            // Act while the sentence is still fresh, the way the product this
            // competes with does: no second press between speaking and acting.
            // The gate still decides what may happen — `run --confirm` refuses an
            // irreversible target, and the brake refuses everything — so the
            // saving is a click, not a safety check.
            self.runTranscript()
        }
        talk.onError = { [weak self] message in
            guard let self else { return }
            self.listening = false
            self.runReport = message
        }
        talk.onDone = { [weak self] in
            guard let self else { return }
            self.listening = false
        }
        self.talk = talk
        talk.start()
    }

    /// Runs what was heard. Bound to the app that was in front when the person
    /// started talking, and never speculative: the gate in the service decides,
    /// here as on the command line.
    func runTranscript() {
        let goal = transcript.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !goal.isEmpty, let pid = targetPid, let cli = cliPath() else { return }
        runReport = "running …"

        let process = Process()
        process.executableURL = URL(fileURLWithPath: cli)
        process.arguments = ["run", "--pid", String(pid), goal, "--confirm"]
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        // Read once, after the child is done. A live handler would need a lock to
        // hand the text between two background queues, and the report of one run
        // fits in the pipe buffer many times over.
        process.terminationHandler = { [weak self] done in
            let data = pipe.fileHandleForReading.readDataToEndOfFile()
            let tail = (String(data: data, encoding: .utf8) ?? "")
                .split(separator: "\n")
                .filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
                .suffix(3)
                .joined(separator: " · ")
            DispatchQueue.main.async {
                self?.runReport = tail.isEmpty
                    ? "no output (exit \(done.terminationStatus))"
                    : tail
            }
        }
        do {
            try process.run()
            runner = process
        } catch {
            runReport = "could not run: \(error.localizedDescription)"
        }
    }

    func clearTranscript() {
        transcript = ""
        runReport = ""
    }
}

/// Where the command line tool sits: inside this bundle, because that is the
/// program macOS granted the permissions to. A copy in /usr/local/bin would be a
/// different binary with a different grant.
func cliPath() -> String? {
    let inside = Bundle.main.bundleURL
        .appendingPathComponent("Contents/MacOS/rustdive-cli").path
    if FileManager.default.isExecutableFile(atPath: inside) { return inside }
    // A bar started straight from the build does not live in a bundle. Found by
    // PATH then, so that a developer run shows the same picture as an installed
    // one instead of "not found".
    for dir in (ProcessInfo.processInfo.environment["PATH"] ?? "").split(separator: ":") {
        let candidate = String(dir) + "/rustdive-cli"
        if FileManager.default.isExecutableFile(atPath: candidate) { return candidate }
    }
    return nil
}

/// Reads `rustdive listen --json` and hands every event on.
///
/// A child process and not the socket: the service owns the microphone, and this
/// program must not copy the recognition — one implementation, and the events are
/// the same ones a script sees.
final class Talk {
    private let cli: String
    private var process: Process?
    private var buffer = ""
    private let queue = DispatchQueue(label: "rustdive.talk")

    var onPartial: ((String) -> Void)?
    var onFinal: ((String) -> Void)?
    var onError: ((String) -> Void)?
    var onDone: (() -> Void)?

    init(cli: String) { self.cli = cli }

    func start() {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: cli)
        process.arguments = ["listen", "--json"]
        let pipe = Pipe()
        process.standardOutput = pipe
        // stderr goes to the same handler: a failure that says why is more useful
        // than a silence in the panel.
        process.standardError = pipe

        pipe.fileHandleForReading.readabilityHandler = { [weak self] handle in
            guard let self else { return }
            let data = handle.availableData
            if data.isEmpty { return }
            self.queue.async {
                self.consume(String(data: data, encoding: .utf8) ?? "")
            }
        }
        process.terminationHandler = { [weak self] _ in
            pipe.fileHandleForReading.readabilityHandler = nil
            DispatchQueue.main.async { self?.onDone?() }
        }
        do {
            try process.run()
            self.process = process
        } catch {
            DispatchQueue.main.async { [weak self] in
                self?.onError?("listen did not start: \(error.localizedDescription)")
            }
        }
    }

    /// Lines, because the stream is line-delimited JSON. A chunk that ends in the
    /// middle of a line stays in the buffer — splitting on every read would cut a
    /// word in two and show half a sentence.
    private func consume(_ text: String) {
        buffer += text
        while let newline = buffer.firstIndex(of: "\n") {
            let line = String(buffer[buffer.startIndex..<newline])
            buffer = String(buffer[buffer.index(after: newline)...])
            handle(line)
        }
    }

    private func handle(_ line: String) {
        guard !line.isEmpty,
              let data = line.data(using: .utf8),
              let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        else {
            // Prose on the stream is an error from an older service, and it is
            // worth showing: silence would look like a microphone problem.
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if !trimmed.isEmpty {
                DispatchQueue.main.async { [weak self] in self?.onError?(trimmed) }
            }
            return
        }
        let event = json["event"] as? String ?? ""
        let text = json["text"] as? String ?? ""
        switch event {
        case "partial":
            DispatchQueue.main.async { [weak self] in self?.onPartial?(text) }
        case "final":
            DispatchQueue.main.async { [weak self] in self?.onFinal?(text) }
        case "error":
            let message = json["error"] as? String ?? "speech failed"
            DispatchQueue.main.async { [weak self] in self?.onError?(message) }
        default:
            break
        }
    }
}

// MARK: - The panel

struct Panel: View {
    @ObservedObject var model: Model
    @Environment(\.colorScheme) private var scheme

    private var fg: Color { scheme == .dark ? .white : .black }
    private var dim: Color { fg.opacity(0.55) }

    var body: some View {
        VStack(alignment: .leading, spacing: 13) {
            HStack(spacing: 8) {
                Circle()
                    .fill(model.facts.reachable ? Color.green : Color.red)
                    .frame(width: 8, height: 8)
                Text("RustDive").font(.system(size: 13, weight: .semibold))
                Spacer()
                Text(model.facts.reachable ? String(format: "%.1f ms", model.facts.roundMs) : "offline")
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(dim)
            }

            Button(action: { model.toggleBrake() }) {
                HStack(spacing: 10) {
                    Image(systemName: model.facts.brake ? "pause.circle.fill" : "play.circle.fill")
                        .font(.system(size: 24))
                        .foregroundStyle(model.facts.brake ? .red : .green)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(model.facts.brake ? "Stopped" : "Running")
                            .font(.system(size: 15, weight: .semibold))
                        Text(model.facts.brake ? "Release — let it act again" : "Stop every keystroke and press")
                            .font(.system(size: 11))
                            .foregroundStyle(dim)
                    }
                    Spacer()
                    Text("⌥⌘D").font(.system(size: 10, design: .monospaced)).foregroundStyle(dim)
                }
                .padding(10)
                .background(RoundedRectangle(cornerRadius: 9).fill(fg.opacity(0.06)))
            }
            .buttonStyle(.plain)

            VStack(alignment: .leading, spacing: 6) {
                row("Accessibility", model.facts.accessibility ? "granted" : "missing",
                    model.facts.accessibility ? .green : .red)
                row("Screen recording", model.facts.screen ? "granted" : "not granted", dim)
                row("Ranking", "local · embeddinggemma", dim)
                row("Chat", model.facts.chat ?? "not configured", model.facts.chat == nil ? dim : fg.opacity(0.85))
                row("Push to talk", "⌃⌥Space", dim)
                row("Captures", "\(model.facts.captures) · v\(model.facts.version)", dim)
            }

            talk

            Divider().opacity(0.4)

            HStack(spacing: 8) {
                Button("Open window") {
                    let url = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/rustdive-ui")
                    NSWorkspace.shared.open(url)
                }
                .buttonStyle(.bordered).controlSize(.small)
                Spacer()
                Button("Hide HUD") { Bar.hideHud() }
                    .buttonStyle(.bordered).controlSize(.small)
                Button("Quit") { NSApp.terminate(nil) }
                    .buttonStyle(.bordered).controlSize(.small)
            }
        }
        .padding(16)
        .frame(width: 330)
    }

    /// What was heard, while it is being heard. The words appear as the
    /// recognizer produces them — the one part of this surface a person watches
    /// instead of reading afterwards.
    @ViewBuilder private var talk: some View {
        if model.listening || !model.transcript.isEmpty || !model.runReport.isEmpty {
            VStack(alignment: .leading, spacing: 7) {
                HStack(spacing: 6) {
                    Image(systemName: model.listening ? "waveform" : "text.bubble")
                        .font(.system(size: 11))
                        .foregroundStyle(model.listening ? .blue : dim)
                    Text(model.listening ? "Listening …"
                         : (model.transcript.isEmpty ? "Nothing heard" : "Heard"))
                        .font(.system(size: 11, weight: .semibold))
                    Spacer()
                    Text("⌃⌥Space").font(.system(size: 10, design: .monospaced)).foregroundStyle(dim)
                }
                // The placeholder only while the microphone is open. Afterwards
                // an empty line would sit there next to "Nothing heard" and say
                // nothing twice.
                if !model.transcript.isEmpty || model.listening {
                    Text(model.transcript.isEmpty ? "speak now" : model.transcript)
                        .font(.system(size: 12))
                        .foregroundStyle(model.transcript.isEmpty ? dim : fg)
                        .lineLimit(4)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !model.listening && !model.transcript.isEmpty {
                    HStack(spacing: 8) {
                        // It has already run by itself when the gate allowed it.
                        // The button stays for the one case that wants a second
                        // try — a target that had moved, a sentence said wrong.
                        Button("Run again") { model.runTranscript() }
                            .buttonStyle(.bordered).controlSize(.small)
                        Button("Dismiss") { model.clearTranscript() }
                            .buttonStyle(.bordered).controlSize(.small)
                        Spacer()
                    }
                }
                if !model.runReport.isEmpty {
                    Text(model.runReport)
                        .font(.system(size: 10, design: .monospaced))
                        .foregroundStyle(dim)
                        .lineLimit(3)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 9).fill(fg.opacity(0.06)))
        }
    }

    private func row(_ label: String, _ value: String, _ color: Color) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text(label).font(.system(size: 11)).foregroundStyle(dim).frame(width: 106, alignment: .leading)
            Text(value)
                .font(.system(size: 11, design: .monospaced))
                .foregroundStyle(color)
                .lineLimit(1)
                .truncationMode(.middle)
            Spacer(minLength: 0)
        }
    }
}


// MARK: - The ring

/// What the service says is about to be pressed.
struct Target {
    var x = 0.0
    var y = 0.0
    var w = 0.0
    var h = 0.0
    var at = 0.0
    var label = ""
    /// What to draw: `ring` for the target of the next press, `mark` for a
    /// highlight somebody published for a person to look at.
    ///
    /// A string and not an enum, because the file is written by another program:
    /// an unknown kind has to fall back to the ring this overlay has always drawn
    /// rather than produce nothing at all.
    var kind = "ring"
    /// How long a mark stays visible, in seconds. Unused for a ring, which keeps
    /// the three-second rule it was built with.
    var hold = 0.0
}

func readTarget() -> Target? {
    let home = ProcessInfo.processInfo.environment["HOME"] ?? ""
    let path = home + "/Library/Application Support/rustdive/target.json"
    guard let data = FileManager.default.contents(atPath: path),
          let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    else { return nil }
    var t = Target()
    t.x = json["x"] as? Double ?? 0
    t.y = json["y"] as? Double ?? 0
    t.w = json["w"] as? Double ?? 0
    t.h = json["h"] as? Double ?? 0
    t.at = json["at"] as? Double ?? 0
    t.label = json["label"] as? String ?? ""
    // A file from before these fields existed has neither, and must still draw:
    // that is what the defaults are for, not a version check.
    t.kind = json["kind"] as? String ?? "ring"
    t.hold = json["hold"] as? Double ?? 0
    return t
}

/// A transparent window that draws one ring and lets every click through.
///
/// Click-through is the whole point: the user may want to grab the window under
/// it while the ring says what is about to happen. A marker that blocks the thing
/// it marks would be the wrong tool.
final class RingView: NSView {
    var box: NSRect?
    /// `ring` or `mark` — what `target.json` asked for.
    var kind = "ring"
    /// The text under a mark. Empty for a ring: a ring points at something whose
    /// label is already visible on screen, and a second copy would be noise.
    var label = ""
    /// 1 while the mark is fully there, falling to 0 while it fades out.
    var fade: CGFloat = 1.0

    override func draw(_ dirtyRect: NSRect) {
        guard let box else { return }
        if kind == "mark" {
            drawMark(box)
        } else {
            drawRing(box)
        }
    }

    /// The ring around the target of the next press — the drawing this overlay
    /// was built for, unchanged.
    private func drawRing(_ box: NSRect) {
        let path = NSBezierPath(roundedRect: box.insetBy(dx: -7, dy: -7), xRadius: 9, yRadius: 9)
        NSColor.systemBlue.withAlphaComponent(0.10).setFill()
        path.fill()
        NSColor.systemBlue.withAlphaComponent(0.95).setStroke()
        path.lineWidth = 2.5
        path.stroke()
    }

    /// A soft filled highlight with the label under it.
    ///
    /// Not a ring, and not blue: a mark says "look here", not "this is about to be
    /// pressed". Two different drawings for two different claims — the colour and
    /// the filled area are what keeps them apart at a glance.
    ///
    /// The label sits under the rectangle and flips above it when there is no room
    /// left at the bottom of the screen. It gets a plate behind it, because the
    /// window under a highlight can be anything, including white text on black.
    private func drawMark(_ box: NSRect) {
        let alpha = max(0, min(1, fade))
        guard alpha > 0.01 else { return }
        let rect = box.insetBy(dx: -6, dy: -6)
        let path = NSBezierPath(roundedRect: rect, xRadius: 12, yRadius: 12)
        NSColor.systemYellow.withAlphaComponent(0.16 * alpha).setFill()
        path.fill()
        NSColor.systemYellow.withAlphaComponent(0.8 * alpha).setStroke()
        path.lineWidth = 2.0
        path.stroke()

        guard !label.isEmpty else { return }
        let text = label as NSString
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 12, weight: .semibold),
            .foregroundColor: NSColor.labelColor.withAlphaComponent(alpha),
        ]
        let size = text.size(withAttributes: attributes)
        let pad = NSSize(width: 8, height: 4)
        var origin = NSPoint(x: rect.midX - size.width / 2, y: rect.minY - size.height - 8)
        if origin.y < 0 {
            // No room below: above the rectangle, the same label.
            origin.y = rect.maxY + 8
        }
        let plate = NSRect(x: origin.x - pad.width, y: origin.y - pad.height,
                           width: size.width + 2 * pad.width,
                           height: size.height + 2 * pad.height)
        let platePath = NSBezierPath(roundedRect: plate, xRadius: 6, yRadius: 6)
        NSColor.windowBackgroundColor.withAlphaComponent(0.85 * alpha).setFill()
        platePath.fill()
        text.draw(at: origin, withAttributes: attributes)
    }

    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

// MARK: - Global hotkeys

/// `⌥⌘D` stops or releases; `⌥⌘R` shows the HUD. Carbon, because it needs no
/// Accessibility grant — a panic key that asks for permissions first is not one.
private func hotkeyHandler(_ callRef: EventRef?, _ event: EventRef?, _ user: UnsafeMutableRawPointer?) -> OSStatus {
    guard let event else { return noErr }
    var id = EventHotKeyID()
    GetEventParameter(event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID),
                      nil, MemoryLayout<EventHotKeyID>.size, nil, &id)
    log("hotkey fired: id=\(id.id)")
    DispatchQueue.main.async {
        switch id.id {
        case 1: Bar.instance?.model.toggleBrake()
        case 2: Bar.toggleHud()
        case 3: Bar.instance?.startTalking()
        default: break
        }
    }
    return noErr
}

// MARK: - The status item

final class Bar: NSObject, NSApplicationDelegate, NSPopoverDelegate {
    static var instance: Bar?
    private static var hud: NSPanel?
    private static var ringWindow: NSWindow?
    private static var ringView: RingView?
    private static var ringTimer: Timer?
    /// The `at` of the mark currently drawn. Stops the repaint of a screen-sized
    /// window when nothing changed, and clears the ring exactly once.
    private static var lastMark = 0.0
    /// The fade the currently drawn mark was last painted with, so that the tick
    /// repaints while it falls and not once more afterwards.
    private static var lastFade: CGFloat = 1
    /// How long a mark takes to fade out after its hold, in seconds.
    ///
    /// 0.6 s: long enough that the disappearance reads as a fade and not as a
    /// dropped frame at 10 Hz, short enough that the screen is clear again before
    /// anybody wonders whether the overlay is stuck.
    private static let fadeSeconds = 0.6

    private var item: NSStatusItem!
    private var popover: NSPopover!
    let model = Model()
    private var timer: Timer?

    func applicationDidFinishLaunching(_ notification: Notification) {
        Bar.instance = self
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

        registerHotkeys()
        Bar.startRing()
        Bar.showHud(model: model)
        ensureService()
    }

    /// Starts the service if it is not there.
    ///
    /// This program is a client: without the service it can show state and nothing
    /// else. At login the LaunchAgent starts this bar and no service, so a person
    /// who logs in sees a menu bar icon that reports "no service" until they open
    /// the app themselves — the one moment where the tool looks broken while
    /// working perfectly.
    ///
    /// Same bundle, so the service is one level up from this executable, and
    /// opening it is what a double click does. Not a silent spawn of
    /// `Contents/MacOS/RustDive`: a process started like that has no bundle for
    /// TCC, and permissions would attach to this bar instead of to RustDive.
    private func ensureService() {
        if ask(["op": "ping"]) != nil {
            log("service: already up")
            return
        }
        let exe = URL(fileURLWithPath: CommandLine.arguments[0]).resolvingSymlinksInPath()
        // Contents/MacOS/rustdive-bar -> RustDive.app
        let bundle = exe.deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent()
        guard bundle.pathExtension == "app", FileManager.default.fileExists(atPath: bundle.path) else {
            log("service: down, and no bundle above \(exe.path)")
            return
        }
        let config = NSWorkspace.OpenConfiguration()
        config.activates = false
        // `createsNewApplicationInstance` is `open -n`. Without it LaunchServices
        // is free to hand back an instance it considers registered, and that
        // instance can be one that is already on its way out: measured here as a
        // completion handler with a pid and no process four seconds later, while
        // `open -g -n` on the same bundle started a service that answered.
        config.createsNewApplicationInstance = true
        NSWorkspace.shared.openApplication(at: bundle, configuration: config) { _, error in
            if let error {
                log("service: could not start \(bundle.lastPathComponent): \(error.localizedDescription)")
            }
        }

        // A pid is not a service, and a completion handler is not a launch: while
        // measuring this, the app came up and the handler never arrived, so a log
        // line that waits for it reports nothing at all. The check therefore runs
        // on its own and says whether the socket answers — the one fact the bar
        // needs and the only one it can verify itself.
        DispatchQueue.global().async {
            for _ in 0..<15 {
                if ask(["op": "ping"]) != nil {
                    log("service: answers after start")
                    return
                }
                Thread.sleep(forTimeInterval: 0.2)
            }
            log("service: started \(bundle.lastPathComponent) but does not answer after 3 s")
        }
    }

    private func registerHotkeys() {
        var type = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        let installed = InstallEventHandler(GetApplicationEventTarget(), hotkeyHandler, 1, &type, nil, nil)
        var ref: EventHotKeyRef?
        let stop = EventHotKeyID(signature: OSType(0x5254_4456), id: 1) // 'RTDV'
        let a = RegisterEventHotKey(UInt32(kVK_ANSI_D), UInt32(cmdKey | optionKey), stop,
                                    GetApplicationEventTarget(), 0, &ref)
        let show = EventHotKeyID(signature: OSType(0x5254_4456), id: 2)
        let b = RegisterEventHotKey(UInt32(kVK_ANSI_R), UInt32(cmdKey | optionKey), show,
                                    GetApplicationEventTarget(), 0, &ref)
        // Push to talk. ⌃⌥Space and not ⌃Space: the system uses ⌃Space to switch
        // the input source, and a talk key that also switches the keyboard
        // language would type the transcript into the wrong layout. Carbon gives
        // no key-up, and none is needed — the recognizer ends on silence, which is
        // also how a person expects a sentence to end.
        let talk = EventHotKeyID(signature: OSType(0x5254_4456), id: 3)
        let c = RegisterEventHotKey(UInt32(kVK_Space), UInt32(controlKey | optionKey), talk,
                                    GetApplicationEventTarget(), 0, &ref)
        // The statuses are not decoration: a hotkey that silently failed to
        // register looks exactly like a hotkey nobody pressed.
        log("hotkeys: handler=\(installed) stop=\(a) hud=\(b) talk=\(c)")
    }

    @objc private func toggle() {
        if popover.isShown { popover.performClose(nil) } else {
            guard let button = item.button else { return }
            model.refresh()
            popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        }
    }

    /// A panel that floats over the active app without taking its focus.
    static func showHud(model: Model) {
        if hud == nil {
            let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 330, height: 420),
                                styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView, .closable],
                                backing: .buffered, defer: false)
            panel.level = .floating
            panel.titleVisibility = .hidden
            panel.titlebarAppearsTransparent = true
            panel.isMovableByWindowBackground = true
            panel.hidesOnDeactivate = false
            panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
            panel.contentView = NSHostingView(rootView: Panel(model: model))
            panel.center()
            hud = panel
        }
        hud?.orderFrontRegardless()
    }

    /// Polls the target the service published and shows a ring around it.
    ///
    /// A file, not a message: the service has no idea this program exists, and it
    /// must not need one. A stale file is harmless — the timestamp decides, and
    /// the ring is gone three seconds after the last resolution.
    static func startRing() {
        guard let screen = NSScreen.main else { return }
        let panel = NSWindow(contentRect: screen.frame, styleMask: .borderless,
                             backing: .buffered, defer: false)
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.level = .statusBar
        panel.ignoresMouseEvents = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle]
        let view = RingView(frame: screen.frame)
        panel.contentView = view
        panel.orderFrontRegardless()
        ringWindow = panel
        ringView = view

        // Ten times a second, because the mark has to be there *before* the
        // press: at the earlier 0.3 s a fast action finished before its ring
        // appeared, and the overlay showed the target of the previous command.
        // The cost stays nil — a small file is read, and nothing is drawn unless
        // the mark really changed. The window is screen-sized, so a redraw per
        // tick would have been a full-screen repaint ten times a second.
        //
        // A mark is the one case in which something changes without the file
        // changing: it fades out after `hold`. So the tick also watches the fade
        // and repaints only while it is actually falling — six times for a 0.6 s
        // fade, not ten times a second for as long as the overlay lives.
        ringTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
            guard let t = readTarget() else { return }
            let age = Date().timeIntervalSince1970 - t.at
            let isMark = t.kind == "mark"
            let hold = isMark ? max(0.2, t.hold) : 3.0
            let fade = Bar.fadeSeconds
            // A ring is dropped the moment it is stale; a mark is allowed its hold
            // and then the fade, so the label does not vanish mid-read.
            let lifetime = isMark ? hold + fade : 3.0
            guard age >= 0, age < lifetime, t.w > 0, t.h > 0 else {
                // Once, not on every tick: the same repaint rule as below.
                if Bar.lastMark != 0 {
                    Bar.lastMark = 0
                    Bar.lastFade = 1
                    ringView?.box = nil
                    ringView?.needsDisplay = true
                }
                return
            }
            let alpha: CGFloat = (isMark && age > hold)
                ? max(0, min(1, 1 - (age - hold) / fade))
                : 1
            // Repaint when this is a different mark, or when the fade moved far
            // enough to be visible. Anything finer would be a full-screen repaint
            // for a change nobody can see.
            if t.at == Bar.lastMark, ringView?.box != nil, abs(alpha - Bar.lastFade) < 0.05 {
                return
            }
            Bar.lastMark = t.at
            Bar.lastFade = alpha
            // AX counts y from the top of the main screen, AppKit from the bottom.
            // Documented limitation: a second display with a different height is
            // not mapped yet, and a wrong ring would be worse than none.
            let f = screen.frame
            ringView?.kind = isMark ? "mark" : "ring"
            ringView?.label = isMark ? t.label : ""
            ringView?.fade = alpha
            ringView?.box = NSRect(x: t.x, y: f.maxY - t.y - t.h, width: t.w, height: t.h)
            ringView?.needsDisplay = true
        }
    }

    /// Listening always comes with its surface: a microphone that opens while
    /// nothing is visible is the one thing this program must never do.
    func startTalking() {
        Bar.showHud(model: model)
        model.startTalking()
    }

    static func hideHud() {
        hud?.orderOut(nil)
    }

    static func toggleHud() {
        guard let hud else { return }
        if hud.isVisible { hud.orderOut(nil) } else { hud.orderFrontRegardless() }
    }
}

@main
struct Entry {
    /// Held for the life of the process: a delegate referenced only by a local
    /// variable is released, and the menu bar item disappears with it.
    static var bar: Bar?

    static func main() {
        let app = NSApplication.shared
        let instance = Bar()
        bar = instance
        app.delegate = instance
        app.run()
    }
}
