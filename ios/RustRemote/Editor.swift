import RustRemoteCore
import SwiftUI

/// A saved session's page: change it, or connect.
struct Editor: View {
    @Environment(Model.self) private var model
    @State var session: Session
    @State private var password = ""
    @State private var deleting: Session?

    private var saved: Session? { model.session(session.id) }
    private var isChanged: Bool { !password.isEmpty || saved != session }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text(session.title).font(.title2.bold()).foregroundStyle(Look.ink).lineLimit(2)
                HStack(spacing: 8) {
                    Dot()
                    Text("Not connected").foregroundStyle(Look.ink2)
                }
                .padding(.top, 2).padding(.bottom, 22)
                Fields(session: $session, password: $password)
                HStack(spacing: 14) {
                    if session.isSaved {
                        Button("Delete") { deleting = session }.foregroundStyle(Look.red)
                        Button("Duplicate") { model.duplicate(session) }.foregroundStyle(Look.ink)
                    }
                    Spacer(minLength: 0)
                    Button("Save") { if let s = save() { model.selection = s.id } }
                        .foregroundStyle(Look.ink2).disabled(!canSave).opacity(canSave ? 1 : 0.45)
                    Button("Connect") { connect() }.buttonStyle(MainButton()).layoutPriority(1)
                        .disabled(session.host.trimmed.isEmpty)
                }
                .lineLimit(1).fixedSize(horizontal: false, vertical: true).minimumScaleFactor(0.8).frame(minHeight: 44).padding(.top, 28)
            }
            .frame(maxWidth: 600)
            .padding(.horizontal, 20).padding(.vertical, 16)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(Look.solid)
        .navigationBarTitleDisplayMode(.inline)
        .deleteQuestion($deleting)
    }

    /// A computer Tailscale found can be saved as it is.
    private var canSave: Bool { isChanged || !session.isSaved }

    /// Something found but not changed can be tried without saving it.
    private func connect() {
        if !isChanged { model.connect(session) } else if let s = save() { model.connect(s) }
    }

    /// What is saved now, or nil if saving failed.
    private func save() -> Session? {
        guard canSave else { return session }
        guard let id = model.save(session, password: password) else { return nil }
        password = ""
        return model.sessions.first { $0.id == id }
    }
}

struct NewSession: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var session = Session()
    @State private var password = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                Fields(session: $session, password: $password).frame(maxWidth: 600).padding(20).frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Look.solid)
            .navigationTitle("New session").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        guard let id = model.save(session, password: password) else { return }
                        // Empty before it goes, or iOS offers to save it in its own app.
                        password = ""
                        Task {
                            try? await Task.sleep(for: .milliseconds(60))
                            dismiss()
                            model.selection = id
                        }
                    }
                    .disabled(session.host.trimmed.isEmpty)
                }
            }
        }
        .interactiveDismissDisabled(!session.host.isEmpty || !session.name.isEmpty)
    }
}

/// The fields both share: grey names on the left, soft fields on the right.
struct Fields: View {
    @Environment(Model.self) private var model
    @Binding var session: Session
    @Binding var password: String
    @State private var showsMore = false
    @State private var isNaming = false
    @State private var folder = ""

    private var folders: [String] {
        Set(model.sessions.map(\.group) + [session.group]).subtracting([""]).sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }

    var body: some View {
        VStack(spacing: 10) {
            line("Name") { TextField("Name", text: $session.name, prompt: Text(session.host.isEmpty ? "Mac mini" : session.host)).softField() }
            line("Type") {
                choice(session.protocol.name) {
                    Picker("Type", selection: $session.protocol) { ForEach(Kind.allCases, id: \.self) { Text($0.name).tag($0) } }
                }
                .onChange(of: session.protocol) { old, new in if session.port == old.port { session.port = new.port } }
            }
            if !session.protocol.works { note("\(session.protocol.missing) You can save it, and use it on your computer.") }
            line("Folder") {
                choice(session.group.isEmpty ? "None" : session.group) {
                    Picker("Folder", selection: $session.group) {
                        Text("None").tag("")
                        ForEach(folders, id: \.self) { Text($0).tag($0) }
                    }
                    Button("New folder", systemImage: "folder.badge.plus") { (folder, isNaming) = ("", true) }
                }
            }
            line("Host") { TextField("Host", text: $session.host, prompt: Text("Name or address")).keyboardType(.URL).exact().softField() }
            if isPublic {
                note("That looks like an address on the open internet. VNC is not encrypted, so use Tailscale or another VPN.")
            }
            line("Login") {
                choice(model.logins.first { $0.id == session.credentialId }?.name ?? "Its own") {
                    Picker("Login", selection: $session.credentialId) {
                        Text("Its own").tag(String?.none)
                        ForEach(model.logins) { Text($0.name).tag(Optional($0.id)) }
                    }
                }
            }
            if session.credentialId == nil {
                line("User name") { TextField("User name", text: $session.username, prompt: Text("Ask when connecting")).exact().softField() }
                line("Password") {
                    HStack {
                        SecureField("Password", text: $password, prompt: Text(session.hasPassword ? "Saved" : "Ask when connecting")).secret()
                        if session.hasPassword {
                            Button("Forget") {
                                model.forgetPassword(session)
                                session.hasPassword = false
                            }
                            .font(.callout)
                        }
                    }
                    .softField()
                }
            }
            Divider().overlay(Look.line).padding(.vertical, 6)
            DisclosureGroup("More", isExpanded: $showsMore) { more.padding(.top, 12) }.foregroundStyle(Look.ink2).tint(Look.ink3)
            TextField("Notes", text: $session.notes, prompt: Text("Notes"), axis: .vertical).lineLimit(2...8).padding(.vertical, 10).softField().padding(.top, 6)
        }
        .alert("New folder", isPresented: $isNaming) {
            TextField("Name", text: $folder)
            Button("Add") { session.group = folder.trimmed }
            Button("Cancel", role: .cancel) {}
        }
    }

    @ViewBuilder private var more: some View {
        VStack(spacing: 10) {
            line("Port") {
                TextField("Port", value: $session.port, format: .number.grouping(.never)).keyboardType(.numberPad).softField()
                    .onChange(of: session.port) { _, p in session.port = min(max(p, 1), 65535) }
            }
            if session.protocol == .vnc {
                option("Only watch", "Your touches and keys are not sent.", $session.vnc.viewOnly)
                option("Share the clipboard", nil, $session.vnc.clipboard)
                option("Allow the old login", "For older Macs. It can't check that it really is your Mac.", $session.vnc.allowOldLogin)
                option("Allow addresses on the internet", "Without a VPN others could read along.", $session.vnc.allowPublic)
            }
        }
    }

    private var isPublic: Bool {
        session.protocol == .vnc && !session.vnc.allowPublic && !Core.with(session.host) { rr_host_is_private($0) }
    }

    private func line(_ name: String, @ViewBuilder _ field: () -> some View) -> some View {
        HStack(spacing: 12) {
            Text(name).foregroundStyle(Look.ink2).frame(width: 92, alignment: .leading).accessibilityHidden(true)
            field().frame(maxWidth: .infinity)
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).font(.footnote).foregroundStyle(Look.ink2).frame(maxWidth: .infinity, alignment: .leading).padding(.leading, 104)
    }

    private func choice(_ now: String, @ViewBuilder _ items: () -> some View) -> some View {
        Menu(content: items) {
            HStack {
                Text(now).foregroundStyle(Look.ink).lineLimit(1)
                Spacer(minLength: 8)
                Image(systemName: "chevron.up.chevron.down").font(.footnote).foregroundStyle(Look.ink3)
            }
            .softField().contentShape(.rect)
        }
    }

    private func option(_ name: String, _ why: String?, _ on: Binding<Bool>) -> some View {
        Toggle(isOn: on) {
            Text(name).foregroundStyle(Look.ink)
            if let why { Text(why).font(.footnote).foregroundStyle(Look.ink2) }
        }
        .tint(Look.accent).frame(minHeight: 44)
    }
}
