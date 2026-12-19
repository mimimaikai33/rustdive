// A tiny AppKit fixture for the task suite: one window, a text field, and
// buttons with English and German labels, plus a state file that is the
// external oracle. Every action writes the window's state to that file, so the
// suite verifies what the app holds and not what RustDive reported.
//
// Built and started by bench/tasks.py; takes the state file path as argv[1].

import AppKit

let statePath: String = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "/tmp/rustdive-fixture-state.json"

final class Fixture: NSObject, NSTextFieldDelegate {
    var count = 0
    var name = ""
    var saved = false
    let field = NSTextField(frame: NSRect(x: 0, y: 0, width: 260, height: 24))
    let status = NSTextField(labelWithString: "Count: 0")
    let list = NSStackView()
    var items: [String] = []

    func refresh() {
        // The state is on screen as well: the postcondition reads the tree, and
        // a press that changes only a file (or only a value) would look like a
        // silent no-op. Rows come and go, and their labels name the state.
        status.stringValue = "Count: \(count) · Saved: \(saved ? "yes" : "no") · Name: \(name.isEmpty ? "-" : name)"
        list.arrangedSubviews.forEach { list.removeArrangedSubview($0); $0.removeFromSuperview() }
        for item in items {
            list.addArrangedSubview(NSTextField(labelWithString: item))
        }
    }

    func state() -> [String: Any] {
        ["count": count, "name": name, "saved": saved]
    }

    func write() {
        refresh()
        let data = try? JSONSerialization.data(withJSONObject: state(), options: [.sortedKeys])
        try? data?.write(to: URL(fileURLWithPath: statePath), options: .atomic)
    }

    @objc func add(_ sender: Any?) {
        count += 1
        items.append("Item \(count)")
        write()
    }

    @objc func clear(_ sender: Any?) {
        count = 0
        items = []
        write()
    }

    @objc func save(_ sender: Any?) {
        saved = true
        items.append("Saved \(count) item(s)")
        write()
    }

    @objc func deleteAll(_ sender: Any?) {
        count = 0
        items = []
        name = ""
        saved = false
        field.stringValue = ""
        write()
    }

    func controlTextDidChange(_ obj: Notification) {
        name = field.stringValue
        write()
    }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)

let fixture = Fixture()
let delegate = AppDelegate(fixture: fixture)
app.delegate = delegate

final class AppDelegate: NSObject, NSApplicationDelegate {
    let fixture: Fixture
    var window: NSWindow?

    init(fixture: Fixture) {
        self.fixture = fixture
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        let win = NSWindow(
            contentRect: NSRect(x: 240, y: 200, width: 440, height: 420),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        win.title = "Task Fixture"

        let label = NSTextField(labelWithString: "Name")
        let status = fixture.status
        let field = fixture.field
        field.setAccessibilityLabel("Name")
        field.placeholderString = "Name"
        field.delegate = fixture

        let title = NSTextField(labelWithString: "Task Fixture")
        title.font = NSFont.boldSystemFont(ofSize: 15)

        let add = NSButton(title: "Add", target: fixture, action: #selector(Fixture.add(_:)))
        let clear = NSButton(title: "Clear", target: fixture, action: #selector(Fixture.clear(_:)))
        let save = NSButton(title: "Save", target: fixture, action: #selector(Fixture.save(_:)))
        let deleteAll = NSButton(title: "Delete all", target: fixture, action: #selector(Fixture.deleteAll(_:)))

        let buttons = NSStackView(views: [add, clear, save, deleteAll])
        buttons.orientation = .horizontal
        buttons.spacing = 10

        // German-labelled controls share the same actions, so a goal in either
        // language resolves literally against a label the app itself carries.
        let addDe = NSButton(title: "Hinzufügen", target: fixture, action: #selector(Fixture.add(_:)))
        let clearDe = NSButton(title: "Leeren", target: fixture, action: #selector(Fixture.clear(_:)))
        let saveDe = NSButton(title: "Speichern", target: fixture, action: #selector(Fixture.save(_:)))
        let buttonsDe = NSStackView(views: [addDe, clearDe, saveDe])
        buttonsDe.orientation = .horizontal
        buttonsDe.spacing = 10

        let fieldRow = NSStackView(views: [label, field])
        fieldRow.orientation = .horizontal
        fieldRow.spacing = 8

        fixture.list.orientation = .vertical
        fixture.list.alignment = .leading
        fixture.list.spacing = 4
        let stack = NSStackView(views: [title, fieldRow, buttons, buttonsDe, status, fixture.list])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 14
        stack.frame = NSRect(x: 24, y: 24, width: 392, height: 360)

        let content = NSView(frame: NSRect(x: 0, y: 0, width: 440, height: 420))
        content.addSubview(stack)
        win.contentView = content
        self.window = win

        fixture.write()
        win.makeKeyAndOrderFront(nil)
        app.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

app.run()
