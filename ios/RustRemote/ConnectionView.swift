import SessionView
import SwiftUI

/// The other computer's screen, under a slim bar with its name.
struct ConnectionView: View {
    @Environment(Model.self) private var model
    let connection: Connection
    let session: Session

    private var state: Connection.State { connection.state }

    var body: some View {
        ZStack {
            Color(SessionStyle.page).ignoresSafeArea()
            if connection.hasPicture, state.status != .closed {
                screen
                    .overlay(alignment: .top) { if state.status == .reconnecting { pill("Connection lost. Reconnecting") } }
            } else {
                waiting
            }
        }
        .modifier(Questions(connection: connection))
        .navigationTitle(session.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbar {
            MacCommands(connection: connection, session: session)
            ToolbarItem(placement: .topBarTrailing) {
                Menu("Session", systemImage: "ellipsis.circle") {
                    if state.status == .connected, !state.viewOnly {
                        Button("Paste", systemImage: "doc.on.clipboard") {
                            if let text = UIPasteboard.general.string { connection.controller.paste(text) }
                        }
                        .disabled(isPasteOff)
                    }
                    ConnectionCommands(session: session)
                    Section(details) {
                        Button("Disconnect", systemImage: "stop.circle") { model.disconnect(session.id) }
                    }
                }
            }
        }
    }

    @ViewBuilder private var screen: some View {
        if let terminal = connection.terminal {
            TerminalSession(controller: connection.controller, terminal: terminal, bar: .terminal(Self.forTerminal))
        } else {
            PictureSession(controller: connection.controller, picture: connection.picture,
                           bar: state.viewOnly ? nil : session.protocol == .rdp ? .windows(Self.forWindows) : .mac(Self.combinations))
        }
    }

    /// Pasting into a terminal is typing, which stays.
    private var isPasteOff: Bool { Managed.rules.noClipboard && connection.terminal == nil }

    private var details: String {
        [isPasteOff ? Managed.blocked : "", state.name, state.liveMissing == nil ? "" : "No live video: this iPad can't show it"].filter { !$0.isEmpty }.joined(separator: "\n")
    }

    @ViewBuilder private var waiting: some View {
        VStack(spacing: 16) {
            if state.status == .closed {
                Text("Disconnected").font(.title3.weight(.semibold)).foregroundStyle(Look.ink)
                if let why = state.reason { Text(why).foregroundStyle(Look.ink2).multilineTextAlignment(.center).textSelection(.enabled) }
                HStack(spacing: 20) {
                    Button("Back") { model.disconnect(session.id) }.frame(minHeight: 44)
                    Button("Reconnect") { model.connectAgain(session) }.buttonStyle(MainButton())
                }
            } else {
                ProgressView()
                Text(state.status == .connected ? "Waiting for the picture" : Optional(state.status).words).foregroundStyle(Look.ink2)
                Button("Cancel") { model.disconnect(session.id) }.frame(minHeight: 44)
            }
        }
        .frame(maxWidth: 420).padding(24)
    }

    private func pill(_ text: String) -> some View {
        Text(text).font(.callout).foregroundStyle(Look.ink).padding(.horizontal, 14).padding(.vertical, 8)
            .background(Look.solid, in: .capsule).padding(.top, 12)
    }

    static let combinations: [KeyCombination] = [
        .init("Spotlight", [.leftCommand, .space]),
        .init("Switch app", [.leftCommand, .tab]),
        .init("Close window", [.leftCommand, HIDKey(0x1A)]),
        .init("Force Quit", [.leftCommand, .leftOption, .escape]),
        .init("Mission Control", [.leftControl, .up]),
        .init("Lock screen", [.leftCommand, .leftControl, HIDKey(0x14)]),
    ]
    /// The right Command key stands for the Windows key.
    static let forWindows: [KeyCombination] = [
        .init("Ctrl+Alt+Del", [.leftControl, .leftOption, .deleteForward]),
        .init("Start menu", [.rightCommand]),
        .init("Switch window", [.leftOption, .tab]),
        .init("Close window", [.leftOption, .function(4)]),
        .init("Show desktop", [.rightCommand, HIDKey(0x07)]),
        .init("Task Manager", [.leftControl, .leftShift, .escape]),
        .init("Lock", [.rightCommand, HIDKey(0x0F)]),
    ]

    static let forTerminal: [KeyCombination] = [
        .init("Stop (Ctrl+C)", [.leftControl, .c]),
        .init("End (Ctrl+D)", [.leftControl, HIDKey(0x07)]),
        .init("Clear (Ctrl+L)", [.leftControl, HIDKey(0x0F)]),
        .init("Search history (Ctrl+R)", [.leftControl, HIDKey(0x15)]),
    ]
}

/// What the other computer, or the core, wants to know before going on.
private struct Questions: ViewModifier {
    let connection: Connection

    private var question: Connection.Question? { connection.state.question }
    private var yesOrNo: Connection.Question? { question.flatMap { $0.isYesOrNo ? $0 : nil } }

    func body(content: Content) -> some View {
        content
            .alert(title, isPresented: .init(get: { yesOrNo != nil }, set: { _ in }), presenting: yesOrNo) { q in
                if q.type == .hostKey {
                    Button("Yes, connect") { connection.answer(q, .always) }
                } else if q.changed == true {
                    Button("Trust the new certificate", role: .destructive) { connection.answer(q, .always) }
                } else {
                    Button("Connect and remember") { connection.answer(q, .always) }
                    Button("Connect once") { connection.answer(q, .yes) }
                }
                Button("Cancel", role: .cancel) { connection.answer(q, .no) }
            } message: { q in Text(message(q)) }
            .sheet(item: .init(get: { question.flatMap { $0.isYesOrNo ? nil : $0 } }, set: { _ in })) { TextQuestion(connection: connection, question: $0) }
    }

    private var title: String {
        switch yesOrNo {
        case let q? where q.changed == true: "The PC's certificate has changed"
        case let q? where q.type == .hostKey: "Is this your server?"
        default: "Do you trust this Windows PC?"
        }
    }

    private func message(_ q: Connection.Question) -> String {
        let server = q.server ?? "", fingerprint = q.fingerprint ?? ""
        if q.type == .hostKey {
            return "You haven't connected to \(server) before. If you can, compare its key:\n\n\(fingerprint)"
        }
        if q.changed == true {
            return "\(server) showed another certificate than last time. That happens after a reinstall, or when someone is in between. Go on only if you know why.\n\n\(fingerprint)"
        }
        return "\(server) can't prove who it is. That is normal for most PCs. Your password has not been sent yet. If you can, compare its certificate:\n\n\(fingerprint)"
    }
}

private struct TextQuestion: View {
    let connection: Connection
    let question: Connection.Question
    @State private var text = ""
    @FocusState private var isFocused: Bool

    private var prompt: String {
        switch question.type {
        case .username: "Username for \(question.server ?? "")"
        case .passphrase: "Password of your private key"
        default: question.prompt.flatMap { $0.trimmed.isEmpty ? nil : $0.trimmed } ?? "Password"
        }
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if question.again == true { Text("That was wrong. Try again.").foregroundStyle(Look.red) }
                    if let note = question.note?.trimmed, !note.isEmpty { Text(note).foregroundStyle(Look.ink2) }
                    Text(prompt).foregroundStyle(Look.ink2)
                    Group {
                        if question.type == .username || question.echo == true {
                            TextField("Answer", text: $text, prompt: Text("")).exact()
                        } else {
                            SecureField("Answer", text: $text, prompt: Text("")).secret()
                        }
                    }
                    .softField().accessibilityLabel(prompt).focused($isFocused).submitLabel(.go).onSubmit(send)
                }
                .frame(maxWidth: .infinity, alignment: .leading).padding(24)
            }
            .background(Look.solid)
            .navigationTitle(connection.session.title).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { connection.answer(question, .no) } }
                ToolbarItem(placement: .confirmationAction) { Button("Go on", action: send) }
            }
        }
        .presentationDetents([.medium, .large]).interactiveDismissDisabled()
        .onAppear { isFocused = true }
    }

    private func send() {
        let answer = text
        // Empty before it goes, or iOS offers to save it in its own app.
        text = ""
        Task {
            try? await Task.sleep(for: .milliseconds(60))
            connection.answer(question, .yes, text: answer)
        }
    }
}
