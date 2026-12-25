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
        .sheet(item: $model.question, onDismiss: model.connectQueued) { LoginSheet(question: $0) }
        .commandSheets()
        .alert(Device.appName, isPresented: .init(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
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
    @State private var isSearching = false
    @AppStorage("closedFolders") private var closed = ""
    @State private var isAdding = false
    @State private var isInSettings = false
    /// Chosen in Settings, which closes first.
    @State private var signsInNext = false
    @State private var saving: Session?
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

    private var nearby: [Nearby.Computer] {
        let words = search.trimmed
        return words.isEmpty ? model.nearby.computers : model.nearby.computers.filter { $0.name.localizedStandardContains(words) }
    }

    /// Nothing at all yet: the list makes room for a first step.
    private var isNew: Bool { model.sessions.isEmpty && !model.tailnet.hasKey && model.nearby.computers.isEmpty }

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
                            .contextMenu {
                                FolderMenu(name: folder.name, sessions: model.sessions.filter { $0.group == folder.name }) { (newName, renaming) = (folder.name, folder.name) }
                            }
                    }
                }
            }
            if !isNew {
                if !nearby.isEmpty {
                    Section(isExpanded: isShown(Session.nearby)) {
                        ForEach(nearby) { c in
                            found(c.session, isOnline: true) {
                                ForEach(c.ways.dropFirst(), id: \.self) { way in
                                    Button("Connect with \(way.protocol.name)", systemImage: "play") { model.open(c.session(way)) }
                                }
                            }
                        }
                    } header: { header("On this network") }
                }
                if search.trimmed.isEmpty || !found.isEmpty {
                    Section(isExpanded: isShown(Session.found)) {
                        TailscaleRows(computers: found, isSearching: !search.trimmed.isEmpty) { c in
                            found(c.session, isOnline: c.online) { EmptyView() }
                        }
                    } header: { header("Tailscale") }
                }
            }
            if model.nearby.isRefused, search.trimmed.isEmpty {
                Section {
                    Button("Allow Local Network in Settings to see computers nearby") {
                        URL(string: UIApplication.openSettingsURLString).map { UIApplication.shared.open($0) }
                    }
                    .font(.callout).foregroundStyle(Look.ink2)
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
            if isNew {
                VStack(spacing: 14) {
                    Text("No sessions yet").foregroundStyle(Look.ink2)
                    Button("New session") { isAdding = true }.buttonStyle(MainButton())
                    Button("Sign in to Tailscale", action: model.signInToTailscale).foregroundStyle(Look.accentInk).frame(minHeight: 44)
                }
            } else if !search.trimmed.isEmpty, folders.isEmpty, found.isEmpty, nearby.isEmpty {
                Text("Nothing found").foregroundStyle(Look.ink3)
            }
        }
        .overlay(alignment: .bottom) {
            if let notice = model.notice {
                Text(notice).font(.callout).foregroundStyle(Look.ink).padding(.horizontal, 16).padding(.vertical, 10)
                    .background(Look.solid, in: .rect(cornerRadius: 14)).shadow(color: .black.opacity(0.12), radius: 10, y: 3).padding(16)
                    .transition(.opacity)
            }
        }
        .animation(.default, value: model.notice)
        // The first search makes iPadOS ask about the local network: one question
        // at a time.
        .onChange(of: model.offersPasskey) { _, asks in if !asks { model.nearby.start() } }
        .onAppear { if !model.offersPasskey { model.nearby.start() } }
        .onDisappear { model.nearby.stop() }
        .task {
            // The core decides whether it is time to.
            while !Task.isCancelled {
                model.askTailscale()
                try? await Task.sleep(for: .seconds(30))
            }
        }
        .searchable(text: $search, isPresented: $isSearching, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search")
        .background { ListShortcuts(search: { isSearching = true }, settings: { isInSettings = true }) }
        .navigationTitle("Sessions")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .topBarLeading) {
                Button("Settings", systemImage: "gearshape") { isInSettings = true }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button("Quick connect", systemImage: "bolt") { model.ask = .quickConnect }.keyboardShortcut("k")
                Button("New session", systemImage: "plus") { isAdding = true }.keyboardShortcut("n")
            }
        }
        .sheet(isPresented: $isAdding) { NewSession() }
        .sheet(isPresented: $isInSettings) {
            if signsInNext {
                signsInNext = false
                model.signInToTailscale()
            }
        } content: { SettingsView(signsIn: $signsInNext) }
        .sheet(item: $saving) { NewSession($0) }
        .deleteQuestion($deleting)
        .alert("Rename", isPresented: .init(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $newName)
            Button("Rename") { if let from = renaming { model.renameFolder(from, to: newName) } }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func header(_ name: String) -> some View {
        Text(name).font(.footnote.weight(.medium)).foregroundStyle(Look.ink3).textCase(nil)
    }

    private func label(_ s: Session, isOnline: Bool = true) -> some View {
        let connection = model.connections[s.id]
        let isChosen = model.selection == s.id && width == .regular
        let state = connection == nil && !isOnline ? "Offline" : (connection?.state.status).words
        return HStack {
            Text(s.title).fontWeight(isChosen ? .semibold : .regular).foregroundStyle(s.protocol.works && isOnline ? Look.ink : Look.ink2).lineLimit(1)
            Spacer(minLength: 8)
            if connection == nil, !isOnline { Text("Offline").font(.footnote).foregroundStyle(Look.ink3) } else { Dot(status: connection?.state.status) }
        }
        .frame(minHeight: 28)
        .contentShape(.rect)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(s.title).accessibilityValue(state)
    }

    /// A computer nobody saved: there is nothing to look at first, so one tap
    /// connects.
    private func found(_ s: Session, isOnline: Bool, @ViewBuilder _ more: () -> some View) -> some View {
        Button { model.open(s) } label: { label(s, isOnline: isOnline) }
            .tag(s.id)
            .contextMenu {
                if model.connections[s.id] == nil {
                    Button("Connect", systemImage: "play") { model.open(s) }
                } else {
                    Button("Disconnect", systemImage: "stop") { model.disconnect(s.id) }
                }
                more()
                Button("Save as session", systemImage: "plus") { saving = model.savable(s) }
            }
    }

    private func row(_ s: Session) -> some View {
        let connection = model.connections[s.id]
        return label(s)
        .tag(s.id)
        // Beside the list there is room to choose first. In a narrow
        // window a tap opens the session at once: nothing to tap twice.
        .modifier(DoubleTap(isOn: width == .regular) { model.toggle(s) })
        .contextMenu { SessionMenu(session: s, deleting: $deleting) }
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
    private var isSaved: Bool { question.session.isSaved }
    /// A shared login keeps the password of its own name only.
    private var canRemember: Bool {
        question.canRemember && (question.session.credentialId == nil || username.trimmed == question.username)
    }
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
                    TextField("Username", text: $username).exact().softField()
                        .focused($focus, equals: 0).submitLabel(.next).onSubmit { focus = 1 }
                    SecureField("Password", text: $password).secret().softField()
                        .focused($focus, equals: 1).submitLabel(.go).onSubmit(connect)
                    if canRemember || !isSaved { Toggle(isSaved ? "Remember" : "Save in my list", isOn: $remember).tint(Look.accent) }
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
        let (name, secret, keeps) = (username.trimmed, password, remember && canRemember)
        // Empty before they go, or iOS offers to save them in its own app.
        (username, password) = ("", "")
        Task {
            try? await Task.sleep(for: .milliseconds(60))
            dismiss()
            if !isSaved, remember {
                var s = model.savable(question.session)
                s.username = name
                guard let id = model.save(s, password: secret), let saved = model.session(id) else { return }
                return model.connect(saved)
            }
            model.connect(question.session, username: name, password: secret, remember: keeps)
        }
    }
}
