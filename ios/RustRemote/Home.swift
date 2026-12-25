import SwiftUI

/// The list on the left, the chosen session on the right. In a narrow
/// window one after the other.
struct Home: View {
    @Environment(Model.self) private var model
    @State private var columns = NavigationSplitViewVisibility.all

    var body: some View {
        @Bindable var model = model
        NavigationSplitView(columnVisibility: $columns) {
            SessionList()
        } detail: {
            if let id = model.selection, let s = model.session(id) {
                if let c = model.connections[id] {
                    ConnectionView(connection: c, session: s).id(ObjectIdentifier(c))
                } else {
                    Editor(session: s).id(s)
                }
            } else {
                Text(model.sessions.isEmpty && model.found.isEmpty ? "" : "Choose a session.")
                    .foregroundStyle(Look.ink3).frame(maxWidth: .infinity, maxHeight: .infinity).background(Look.solid)
            }
        }
        .navigationSplitViewStyle(.balanced)
        .onChange(of: model.selection.map { model.connections[$0] != nil } ?? false, initial: true) { _, shown in
            // All the room for the other computer's screen.
            withAnimation { columns = shown ? .detailOnly : .all }
        }
        .sheet(item: $model.question) { LoginSheet(question: $0) }
        .alert("LabCommander", isPresented: .init(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
            Button("OK") {}
        } message: { Text(model.message ?? "") }
        .alert("Unlock with \(Device.unlock)?", isPresented: $model.offersPasskey) {
            Button("Use \(Device.unlock)") { Task { await model.addPasskey() } }
            Button("Not now", role: .cancel) {}
        } message: { Text("Your master password keeps working too. You can change this in Settings.") }
    }
}

struct SessionList: View {
    @Environment(Model.self) private var model
    @Environment(\.horizontalSizeClass) private var width
    @State private var search = ""
    @AppStorage("closedFolders") private var closed = ""
    @State private var isAdding = false
    @State private var isInSettings = false
    @State private var deleting: Session?
    @State private var renaming: String?
    @State private var newName = ""

    private var folders: [(name: String, sessions: [Session])] {
        let words = search.trimmed
        let found = words.isEmpty ? model.sessions : model.sessions.filter {
            [$0.name, $0.host, $0.group, $0.notes].contains { $0.localizedStandardContains(words) }
        }
        return Dictionary(grouping: found, by: \.group).map { ($0.key, $0.value) }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    private var found: [Tailnet.Computer] {
        let words = search.trimmed
        return words.isEmpty ? model.found : model.found.filter { $0.name.localizedStandardContains(words) }
    }

    /// Folder names stay on this device only as long as they are closed ones,
    /// and as numbers: the list itself is secret.
    private func key(_ folder: String) -> String {
        var h: UInt64 = 0xCBF2_9CE4_8422_2325
        for b in folder.utf8 { h = (h ^ UInt64(b)) &* 0x100_0000_01B3 }
        return String(h, radix: 36)
    }

    private func isShown(_ folder: String) -> Binding<Bool> {
        let k = key(folder)
        return .init(
            get: { !search.isEmpty || !closed.split(separator: " ").contains(Substring(k)) },
            set: { show in
                let rest = closed.split(separator: " ").filter { $0 != Substring(k) }
                closed = (rest + (show ? [] : [Substring(k)])).joined(separator: " ")
            })
    }

    var body: some View {
        @Bindable var model = model
        List(selection: $model.selection) {
            ForEach(folders, id: \.name) { folder in
                if folder.name.isEmpty {
                    Section { ForEach(folder.sessions, content: row) }
                } else {
                    Section(isExpanded: isShown(folder.name)) { ForEach(folder.sessions, content: row) } header: {
                        Text(folder.name).font(.footnote.weight(.medium)).foregroundStyle(Look.ink3).textCase(nil)
                            .contextMenu { Button("Rename folder") { (newName, renaming) = (folder.name, folder.name) } }
                    }
                }
            }
            if !found.isEmpty {
                Section(isExpanded: isShown(Session.found)) { ForEach(found) { row($0.session, isOnline: $0.online) } } header: {
                    Text("Tailscale").font(.footnote.weight(.medium)).foregroundStyle(Look.ink3).textCase(nil)
                }
            }
        }
        // The chosen row's colour: soft grey, not the app's accent.
        .tint(Look.selected)
        .refreshable { model.askTailscale(byHand: true) }
        .listStyle(.sidebar)
        .scrollContentBackground(.hidden)
        .background(Look.side)
        .overlay {
            if model.sessions.isEmpty, model.found.isEmpty {
                VStack(spacing: 14) {
                    Text("No sessions yet").foregroundStyle(Look.ink2)
                    Button("New session") { isAdding = true }.buttonStyle(MainButton())
                }
            } else if folders.isEmpty, found.isEmpty {
                Text("Nothing found").foregroundStyle(Look.ink3)
            }
        }
        .searchable(text: $search, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search")
        .navigationTitle("Sessions")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button("Settings", systemImage: "gearshape") { isInSettings = true }
            }
            ToolbarItem(placement: .topBarTrailing) {
                Button("New session", systemImage: "plus") { isAdding = true }.keyboardShortcut("n")
            }
        }
        .sheet(isPresented: $isAdding) { NewSession() }
        .sheet(isPresented: $isInSettings) { SettingsView() }
        .deleteQuestion($deleting)
        .alert("Rename folder", isPresented: .init(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $newName)
            Button("Rename") { if let from = renaming { model.renameFolder(from, to: newName) } }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func row(_ s: Session) -> some View { row(s, isOnline: true) }

    private func row(_ s: Session, isOnline: Bool) -> some View {
        let connection = model.connections[s.id]
        let isChosen = model.selection == s.id && width == .regular
        return HStack {
            Text(s.title).fontWeight(isChosen ? .semibold : .regular).foregroundStyle(s.protocol.works && isOnline ? Look.ink : Look.ink2).lineLimit(1)
            Spacer(minLength: 8)
            Dot(status: connection?.state.status)
        }
        .frame(minHeight: 28)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
        .accessibilityValue(connection.map { Optional($0.state.status).words } ?? "Not connected")
        .tag(s.id)
        // Beside the list there is room to choose first. In a narrow
        // window a tap opens the session at once: nothing to tap twice.
        .modifier(DoubleTap(isOn: width == .regular) { model.toggle(s) })
        .contextMenu {
            Button(connection == nil ? "Connect" : "Disconnect", systemImage: connection == nil ? "play" : "stop") { model.toggle(s) }
            if s.isSaved {
                Button("Duplicate", systemImage: "plus.square.on.square") { model.duplicate(s) }
                Button("Delete", systemImage: "trash", role: .destructive) { deleting = s }
            }
        }
        .swipeActions(edge: .trailing, allowsFullSwipe: false) {
            if s.isSaved { Button("Delete") { deleting = s }.tint(Look.red) }
        }
        .swipeActions(edge: .leading) {
            Button(connection == nil ? "Connect" : "Disconnect") { model.toggle(s) }.tint(Look.accent)
        }
    }
}

/// Taps still choose the row at once; the second one connects.
private struct DoubleTap: ViewModifier {
    var isOn: Bool
    var action: () -> Void
    func body(content: Content) -> some View {
        if isOn { content.simultaneousGesture(TapGesture(count: 2).onEnded(action)) } else { content }
    }
}

extension View {
    func deleteQuestion(_ s: Binding<Session?>) -> some View { modifier(DeleteQuestion(session: s)) }
}

private struct DeleteQuestion: ViewModifier {
    @Environment(Model.self) private var model
    @Binding var session: Session?
    func body(content: Content) -> some View {
        content.alert("Delete \"\(session?.title ?? "")\"?", isPresented: .init(get: { session != nil }, set: { if !$0 { session = nil } }), presenting: session) { s in
            Button("Delete", role: .destructive) { model.delete(s) }
            Button("Cancel", role: .cancel) {}
        } message: { _ in Text("Its saved password goes too.") }
    }
}

struct LoginSheet: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let question: LoginQuestion
    @State private var username = ""
    @State private var password = ""
    @State private var remember = true
    @FocusState private var focus: Int?

    private var hint: String {
        question.session.protocol == .rdp
            ? "Use a name and password from that PC. A work account looks like name@company.com or COMPANY\\name."
            : "Use a name and password from that Mac."
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    Text(hint).foregroundStyle(Look.ink2)
                    TextField("User name", text: $username).exact().softField()
                        .focused($focus, equals: 0).submitLabel(.next).onSubmit { focus = 1 }
                    SecureField("Password", text: $password).secret().softField()
                        .focused($focus, equals: 1).submitLabel(.go).onSubmit(connect)
                    if question.canRemember { Toggle("Remember", isOn: $remember).tint(Look.accent) }
                }
                .padding(24)
            }
            .background(Look.solid)
            .navigationTitle(question.session.title).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Connect", action: connect).disabled(username.trimmed.isEmpty || password.isEmpty) }
            }
        }
        .presentationDetents([.medium, .large])
        .onAppear {
            username = question.username
            focus = username.isEmpty ? 0 : 1
        }
    }

    private func connect() {
        guard !username.trimmed.isEmpty, !password.isEmpty else { return }
        let (name, secret) = (username.trimmed, password)
        // Empty before they go, or iOS offers to save them in its own app.
        (username, password) = ("", "")
        Task {
            try? await Task.sleep(for: .milliseconds(60))
            dismiss()
            model.connect(question.session, username: name, password: secret, remember: remember && question.canRemember)
        }
    }
}
