// A window that is one custom-drawn canvas: a green circle and a red square,
// no text, no controls, no accessibility actions. Used to measure the pixel
// path (grounding + click + post-check) on a surface the tree cannot help
// with. Takes the state file path as argv[1]; every click is recorded by an
// external oracle so the verdict can be checked independently.

import AppKit

let statePath: String = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/tmp/rustdive-canvas-state.json"

final class Canvas: NSView {
    let circle = NSRect(x: 70, y: 100, width: 120, height: 120)
    let square = NSRect(x: 250, y: 110, width: 100, height: 100)
    var clicks = 0
    var circleHits = 0
    var squareHits = 0
    var flash = false

    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        NSColor.white.setFill()
        bounds.fill()
        if flash {
            NSColor(calibratedRed: 0.12, green: 0.30, blue: 0.85, alpha: 1).setFill()
        } else {
            NSColor(calibratedRed: 0.10, green: 0.72, blue: 0.25, alpha: 1).setFill()
        }
        NSBezierPath(ovalIn: circle).fill()
        NSColor(calibratedRed: 0.88, green: 0.18, blue: 0.16, alpha: 1).setFill()
        NSBezierPath(rect: square).fill()
    }

    override func mouseDown(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        clicks += 1
        let dx = p.x - circle.midX
        let dy = p.y - circle.midY
        let onCircle = dx * dx + dy * dy <= (circle.width / 2) * (circle.width / 2)
        let onSquare = square.contains(p)
        if onCircle { circleHits += 1 }
        if onSquare { squareHits += 1 }
        let state: [String: Any] = [
            "clicks": clicks,
            "circle_hits": circleHits,
            "square_hits": squareHits,
            "last": onCircle ? "circle" : (onSquare ? "square" : "other"),
        ]
        if let data = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]) {
            try? data.write(to: URL(fileURLWithPath: statePath), options: .atomic)
        }
    }
}

final class BareWindow: NSWindow {
    // The canvas owns the whole window: no window-level accessibility action
    // (AXRaise) may look like a control the ranker could choose.
    override func accessibilityActionNames() -> [NSAccessibility.Action] {
        return []
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    var window: NSWindow?
    func applicationDidFinishLaunching(_ notification: Notification) {
        let win = BareWindow(
            contentRect: NSRect(x: 260, y: 220, width: 420, height: 320),
            styleMask: [.borderless],
            backing: .buffered,
            defer: false
        )
        win.title = ""
        let canvas = Canvas(frame: NSRect(x: 0, y: 0, width: 420, height: 320))
        win.contentView = canvas
        if ProcessInfo.processInfo.environment["CANVAS_NO_AX"] == "1" {
            // Measurement mode: the window exposes no accessibility elements at
            // all, so the tree holds only the application root.
            win.setAccessibilityElement(false)
            canvas.setAccessibilityElement(false)
        }
        self.window = win
        let zero: [String: Any] = ["clicks": 0, "circle_hits": 0, "square_hits": 0, "last": "none"]
        if let data = try? JSONSerialization.data(withJSONObject: zero, options: [.sortedKeys]) {
            try? data.write(to: URL(fileURLWithPath: statePath), options: .atomic)
        }
        win.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        if ProcessInfo.processInfo.environment["CANVAS_FLASH"] == "1" {
            Timer.scheduledTimer(withTimeInterval: 1.2, repeats: true) { _ in
                canvas.flash.toggle()
                canvas.needsDisplay = true
            }
        }
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let delegate = AppDelegate()
app.delegate = delegate
app.run()
