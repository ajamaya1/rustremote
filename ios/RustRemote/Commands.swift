import RustRemoteCore
import SessionView
import SwiftUI

/// Something a command still needs from the person.
enum CommandAsk: Identifiable {
    case edit(Session), new(Session), quickConnect, rename(Session), newFolder(Session), shortcut(Connection)

    var id: String {
        switch self {
        case .edit(let s): "edit \(s.id)"
        case .new: "new"
        case .quickConnect: "quick"
        case .rename(let s): "rename \(s.id)"
        case .newFolder(let s): "folder \(s.id)"
        case .shortcut: "shortcut"
        }
    }
}

// MARK: What the commands do

extension Model {
    /// Connected, or busy connecting.
    func isLive(_ id: String) -> Bool { connections[id].map { $0.state.status != .closed } ?? false }

    /// The folders there are.
    var folderNames: [String] {
        Set(sessions.map(\.group)).subtracting([""]).sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }

    /// One after the other: whoever has to be asked for a login holds up the rest.
    func connectAll(_ list: [Session]) {
        queue = list.map(\.id).filter { !isLive($0) }
        connectQueued()
    }

    func connectQueued() {
        while question == nil, !queue.isEmpty {
            if let s = session(queue.removeFirst()), !isLive(s.id) { connect(s) }
        }
    }

    func disconnectAll(_ list: [Session]) {
        queue = []
        list.forEach { disconnect($0.id) }
    }

    /// Again with the saved login, or asking if that one was refused.
    func reconnect(_ s: Session) {
        guard connections[s.id] != nil else { return connect(s) }
        if connections[s.id]?.state.loginRefused == true { connectAgain(s) } else { connect(s) }
    }

    /// With a login typed now.
    func connectAs(_ s: Session) {
        with[s.id] = nil
        let shared = logins.first { $0.id == s.credentialId }
        question = LoginQuestion(session: s, username: shared?.username ?? s.username, canRemember: s.isSaved)
    }

    /// With another shared login than its own, until it is closed.
    func connect(_ s: Session, with login: Login) {
        with[s.id] = login.id
        connect(s)
    }

    /// Only that setting changes: the core keeps every other one.
    private func change(_ s: Session, _ fields: [String: Any]) {
        attempt {
            var f = fields
            f["id"] = s.id
            try Core.take(Core.with(Core.json(f)) { j in Core.with("") { rr_session_save(j, $0) } })
        }
    }

    func move(_ s: Session, to folder: String) { change(s, ["group": folder.trimmed]) }
    func rename(_ s: Session, to name: String) { if !name.trimmed.isEmpty { change(s, ["name": name.trimmed]) } }

    /// A session that isn't saved, for Quick connect. Nil: that is no address.
    func typed(_ address: String, _ kind: Kind) -> Session? {
        struct Address: Decodable { var host: String; var port: Int }
        guard let a = Words.ask(["do": "address", "text": address, "port": kind.port], as: Address.self) else { return nil }
        return Session(id: Session.quick + UUID().uuidString, name: a.host, protocol: kind, host: a.host, port: a.port)
    }
}

// MARK: The menus

/// A saved session's menu in the list, in the desktop's order and words.
struct SessionMenu: View {
    @Environment(Model.self) private var model
    let session: Session
    @Binding var deleting: Session?

    var body: some View {
        let live = model.isLive(session.id), open = model.connections[session.id] != nil
        if live { Button("Disconnect", systemImage: "stop") { model.disconnect(session.id) } }
        if open {
            Button("Reconnect", systemImage: "arrow.clockwise") { model.reconnect(session) }
        } else {
            Button("Connect", systemImage: "play") { model.connect(session) }
        }
        if session.protocol.works { LoginChoices(session: session, verb: open ? "Reconnect" : "Connect") }
        if session.isSaved {
            Divider()
            Button("Edit", systemImage: "slider.horizontal.3") {
                // A connection covers its session's page.
                if open { model.ask = .edit(session) } else { model.selection = session.id }
            }
            Button("Rename", systemImage: "pencil") { model.ask = .rename(session) }
            Button("Duplicate", systemImage: "plus.square.on.square") { model.duplicate(session) }
            Menu("Move to folder", systemImage: "folder") {
                ForEach(model.folderNames.filter { $0 != session.group }, id: \.self) { name in
                    Button(name) { model.move(session, to: name) }
                }
                if !session.group.isEmpty { Button("No folder") { model.move(session, to: "") } }
                Divider()
                Button("New folder", systemImage: "folder.badge.plus") { model.ask = .newFolder(session) }
            }
            Divider()
            Button("New session in this folder", systemImage: "plus") { model.ask = .new(Session(group: session.group)) }
            Button("Delete", systemImage: "trash", role: .destructive) { deleting = session }
        }
    }
}

/// "Connect as…", or the saved logins to choose from.
struct LoginChoices: View {
    @Environment(Model.self) private var model
    let session: Session
    let verb: String

    var body: some View {
        if model.logins.isEmpty {
            Button("\(verb) as…", systemImage: "person") { model.connectAs(session) }
        } else {
            Menu("\(verb) with", systemImage: "person") {
                ForEach(model.logins) { login in Button(login.name) { model.connect(session, with: login) } }
                Divider()
                Button("Another login…") { model.connectAs(session) }
            }
        }
    }
}

struct FolderMenu: View {
    @Environment(Model.self) private var model
    let name: String
    let sessions: [Session]
    let rename: () -> Void

    var body: some View {
        if sessions.contains(where: { !model.isLive($0.id) }) {
            Button("Connect all", systemImage: "play") { model.connectAll(sessions) }
        }
        if sessions.contains(where: { model.isLive($0.id) }) {
            Button("Disconnect all", systemImage: "stop") { model.disconnectAll(sessions) }
        }
        Divider()
        Button("New session here", systemImage: "plus") { model.ask = .new(Session(group: name)) }
        Button("Rename", systemImage: "pencil", action: rename)
    }
}

/// The keys of the list, which iPadOS also shows while Command is held. A
/// connected computer on screen keeps every key for itself.
struct ListShortcuts: View {
    @Environment(Model.self) private var model
    let search: () -> Void
    let settings: () -> Void

    var body: some View {
        let chosen = model.selection.flatMap { model.session($0) }
        Group {
            Button("Search", action: search).keyboardShortcut("f")
            Button("Settings", action: settings).keyboardShortcut(",")
            Button("Lock") { model.lockNow() }.keyboardShortcut("l")
            if let s = chosen, s.isSaved {
                Button("Edit") { if model.connections[s.id] != nil { model.ask = .edit(s) } }.keyboardShortcut("e")
                Button("Duplicate") { model.duplicate(s) }.keyboardShortcut("d")
            }
        }
        .disabled(model.selection.map { model.connections[$0] != nil } ?? false)
        .opacity(0).accessibilityHidden(true).allowsHitTesting(false)
    }
}

// MARK: The sheets

extension View {
    func commandSheets() -> some View { modifier(CommandSheets()) }
}

private struct CommandSheets: ViewModifier {
    @Environment(Model.self) private var model
    @State private var name = ""

    private var sheet: Binding<CommandAsk?> {
        .init(get: {
            switch model.ask {
            case .rename, .newFolder: nil
            case let other: other
            }
        }, set: { if $0 == nil { model.ask = nil } })
    }

    private var renaming: Session? { if case .rename(let s) = model.ask { s } else { nil } }
    private var foldering: Session? { if case .newFolder(let s) = model.ask { s } else { nil } }

    func body(content: Content) -> some View {
        content
            .sheet(item: sheet) { ask in
                switch ask {
                case .edit(let s): EditSheet(session: s)
                case .new(let s): NewSession(s)
                case .quickConnect: QuickConnect()
                case .shortcut(let c): CustomShortcut(connection: c)
                case .rename, .newFolder: EmptyView()
                }
            }
            .alert("Rename", isPresented: .init(get: { renaming != nil }, set: { if !$0 { model.ask = nil } }), presenting: renaming) { s in
                TextField("Name", text: $name)
                Button("Rename") { model.rename(s, to: name) }
                Button("Cancel", role: .cancel) {}
            }
            .alert("New folder", isPresented: .init(get: { foldering != nil }, set: { if !$0 { model.ask = nil } }), presenting: foldering) { s in
                TextField("Name", text: $name)
                Button("Add") { if !name.trimmed.isEmpty { model.move(s, to: name) } }
                Button("Cancel", role: .cancel) {}
            }
            .onChange(of: model.ask?.id) { name = renaming?.name ?? "" }
    }
}

/// A session's page over its connection.
private struct EditSheet: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let session: Session

    var body: some View {
        NavigationStack {
            Editor(session: session)
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Done") { dismiss() } } }
        }
        .onChange(of: model.sessions.contains { $0.id == session.id }) { _, there in if !there { dismiss() } }
    }
}

/// Type an address and go.
private struct QuickConnect: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @AppStorage("quickProtocol") private var kind = Kind.rdp
    @State private var address = ""
    @State private var isWrong = false
    @FocusState private var isFocused: Bool

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Picker("Protocol", selection: $kind) { ForEach([Kind.rdp, .vnc, .ssh], id: \.self) { Text($0.name).tag($0) } }
                        .pickerStyle(.segmented)
                    TextField("Address", text: $address, prompt: Text("host or host:port")).keyboardType(.URL).exact().softField()
                        .focused($isFocused).submitLabel(.go).onSubmit(connect)
                    if isWrong { Text("That isn't an address. Try a name or IP address, without spaces.").font(.footnote).foregroundStyle(Look.red) }
                }
                .padding(24)
            }
            .background(Look.solid)
            .navigationTitle("Quick connect").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Connect", action: connect).disabled(address.trimmed.isEmpty) }
            }
        }
        .presentationDetents([.medium, .large])
        .onAppear { isFocused = true }
    }

    private func connect() {
        guard !address.trimmed.isEmpty else { return }
        guard let session = model.typed(address, kind) else {
            isWrong = true
            return
        }
        dismiss()
        Task {
            // One sheet at a time: a question about the login may come at once.
            try? await Task.sleep(for: .milliseconds(500))
            model.connect(session)
        }
    }
}
