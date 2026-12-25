import RustRemoteCore
import SessionView
import SwiftUI

extension Connection {
    /// The modifiers go down, the key is tapped, and they go up in reverse.
    func send(_ mods: [UInt32], _ key: UInt32) {
        controller.releaseEverything()
        for m in mods { rr_screen_key(screen, true, m) }
        rr_screen_key(screen, true, key)
        rr_screen_key(screen, false, key)
        for m in mods.reversed() { rr_screen_key(screen, false, m) }
    }

    /// As keystrokes, for places where pasting doesn't work: a login window.
    func typeClipboard() {
        guard let text = UIPasteboard.general.string else { return }
        Core.with(String(text.replacingOccurrences(of: "\r", with: "").prefix(4000))) { rr_screen_text(screen, $0) }
    }
}

/// The desktop's "Mac commands" menu, for a Mac that is on screen.
struct MacCommands: ToolbarContent {
    @Environment(Model.self) private var model
    let connection: Connection
    let session: Session

    var body: some ToolbarContent {
        ToolbarItem(placement: .topBarTrailing) {
            if session.protocol == .vnc, connection.state.status == .connected, !connection.state.viewOnly {
                let words = Words.now
                Menu("Mac commands", systemImage: "command") {
                    ForEach(words.commands, id: \.self) { group in
                        Menu(group.group) {
                            ForEach(group.items, id: \.self) { c in
                                Button {
                                    connection.send(c.mods, c.key)
                                    UIAccessibility.post(notification: .announcement, argument: "Sent \(c.label)")
                                } label: {
                                    Text(c.label)
                                    Text(c.keys)
                                }
                            }
                        }
                    }
                    Divider()
                    Button("Custom shortcut", systemImage: "keyboard") { model.ask = .shortcut(connection) }
                    if !words.noClipboard {
                        Button("Type clipboard text", systemImage: "character.cursor.ibeam") { connection.typeClipboard() }
                    }
                }
                .menuOrder(.fixed)
            }
        }
    }
}

/// What the desktop's session menu has, in the session's own menu.
struct ConnectionCommands: View {
    @Environment(Model.self) private var model
    let session: Session

    var body: some View {
        Button("Reconnect", systemImage: "arrow.clockwise") { model.reconnect(session) }
        LoginChoices(session: session, verb: "Reconnect")
        if session.isSaved {
            Button("Edit", systemImage: "slider.horizontal.3") { model.ask = .edit(session) }
        } else {
            Button("Save as session…", systemImage: "plus") { model.ask = .new(model.savable(session)) }
        }
    }
}

struct CustomShortcut: View {
    @Environment(\.dismiss) private var dismiss
    let connection: Connection
    @AppStorage("shortcutMods") private var chosen = 0
    @State private var key = ""

    /// Control, Option, Shift, Command: in the order the desktop presses them.
    private static let mods: [(name: String, sign: String, sym: UInt32)] = [
        ("Control", "⌃", 0xffe3), ("Option", "⌥", 0xffe9), ("Shift", "⇧", 0xffe1), ("Command", "⌘", 0xffeb),
    ]

    private var keysym: UInt32 { Words.ask(["do": "key", "name": key], as: UInt32.self) ?? 0 }

    var body: some View {
        NavigationStack {
            Form {
                ForEach(Array(Self.mods.enumerated()), id: \.offset) { n, m in
                    Toggle("\(m.name) \(m.sign)", isOn: .init(get: { chosen & (1 << n) != 0 }, set: { chosen = $0 ? chosen | (1 << n) : chosen & ~(1 << n) }))
                        .tint(Look.accent)
                }
                TextField("Key", text: $key, prompt: Text("a, tab, f5, up…")).exact()
            }
            .navigationTitle("Custom shortcut").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Send") {
                        connection.send(Self.mods.enumerated().filter { chosen & (1 << $0.offset) != 0 }.map(\.element.sym), keysym)
                        dismiss()
                    }
                    .disabled(keysym == 0)
                }
            }
        }
        .presentationDetents([.medium, .large])
    }
}
