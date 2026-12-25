import RustRemoteCore
import SwiftUI

/// A saved session's page: change it, or connect.
struct Editor: View {
    @Environment(Model.self) private var model
    @State var session: Session
    @State private var password = ""
    @State private var key = ""
    @State private var deleting: Session?

    private var saved: Session? { model.session(session.id) }
    private var isChanged: Bool { !password.isEmpty || !key.isEmpty || saved != session }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text(session.title).font(.title2.bold()).foregroundStyle(Look.ink).lineLimit(2)
                HStack(spacing: 8) {
                    Dot()
                    Text("Not connected").foregroundStyle(Look.ink2)
                }
                .padding(.top, 2).padding(.bottom, 22)
                Fields(session: $session, password: $password, key: $key)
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
        guard let id = model.save(session, password: password, key: key) else { return nil }
        (password, key) = ("", "")
        return model.sessions.first { $0.id == id }
    }
}

struct NewSession: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var session: Session
    @State private var password = ""
    @State private var key = ""

    init(_ session: Session = Session()) { _session = State(initialValue: session) }

    var body: some View {
        NavigationStack {
            ScrollView {
                Fields(session: $session, password: $password, key: $key).frame(maxWidth: 600).padding(20).frame(maxWidth: .infinity)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Look.solid)
            .navigationTitle("New session").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        guard let id = model.save(session, password: password, key: key) else { return }
                        // Empty before it goes, or iOS offers to save it in its own app.
                        (password, key) = ("", "")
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
    /// A private key for SSH, not saved yet.
    @Binding var key: String
    @State private var isPickingKey = false
    @State private var showsMore = false
    @State private var isNaming = false
    @State private var folder = ""

    private var rules: Managed.Rules { Managed.rules }

    private var folders: [String] {
        Set(model.sessions.map(\.group) + [session.group]).subtracting([""]).sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }

    var body: some View {
        VStack(spacing: 10) {
            line("Name") { TextField("Name", text: $session.name, prompt: Text(session.host.isEmpty ? "Mac mini" : session.host)).softField() }
            line("Type") {
                choice("Type", session.protocol.name) {
                    Picker("Type", selection: $session.protocol) { ForEach(Kind.allCases, id: \.self) { Text($0.name).tag($0) } }
                }
                .onChange(of: session.protocol) { old, new in if session.port == old.port { session.port = new.port } }
            }
            if !session.protocol.works { note("\(session.protocol.missing) You can save it, and use it on your computer.") }
            line("Folder") {
                choice("Folder", session.group.isEmpty ? "None" : session.group) {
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
                choice("Login", model.logins.first { $0.id == session.credentialId }?.name ?? "Its own") {
                    Picker("Login", selection: $session.credentialId) {
                        Text("Its own").tag(String?.none)
                        ForEach(model.logins) { Text($0.name).tag(Optional($0.id)) }
                    }
                }
            }
            if session.credentialId == nil {
                line("User name") { TextField("User name", text: $session.username, prompt: Text("Ask when connecting")).exact().softField().accessibilityLabel("User name") }
                line("Password") {
                    HStack {
                        SecureField("Password", text: $password, prompt: Text(session.hasPassword && !rules.noSavedPasswords ? "Saved" : "Ask when connecting")).secret().accessibilityLabel("Password")
                            .disabled(rules.noSavedPasswords)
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
                if rules.noSavedPasswords { note(Managed.blocked) }
            }
            if session.protocol == .ssh { keyLine }
            Divider().overlay(Look.line).padding(.vertical, 6)
            DisclosureGroup("More", isExpanded: $showsMore) { more.padding(.top, 12) }.foregroundStyle(Look.ink2).tint(Look.ink3)
            TextField("Notes", text: $session.notes, prompt: Text("Notes"), axis: .vertical).lineLimit(2...8).padding(.vertical, 10).softField().padding(.top, 6)
        }
        .fileImporter(isPresented: $isPickingKey, allowedContentTypes: [.data]) { picked in
            guard let url = try? picked.get() else { return }
            let isScoped = url.startAccessingSecurityScopedResource()
            defer { if isScoped { url.stopAccessingSecurityScopedResource() } }
            guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize, size < 100_000,
                  let text = try? String(contentsOf: url, encoding: .utf8) else {
                model.message = "That file isn't a private key."
                return
            }
            key = text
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
                option("Live video", "For Macs with Apple silicon. Needs your Mac user name. Off: the standard mode.", $session.vnc.live)
                option("Only watch", "Your touches and keys are not sent.", $session.vnc.viewOnly)
                option("Share the clipboard", nil, $session.vnc.clipboard.held(rules.noClipboard, at: false)).managed(rules.noClipboard)
                if !session.vnc.live {
                    option("Allow the old login", "For older Macs. It can't check that it really is your Mac.", $session.vnc.allowOldLogin)
                }
                option("Allow addresses on the internet", "Without a VPN others could read along.", $session.vnc.allowPublic.held(rules.noPublicVnc, at: false))
                    .managed(rules.noPublicVnc)
            }
            if session.protocol == .rdp {
                option("Share the clipboard", nil, $session.rdp.clipboard.held(rules.noClipboard, at: false)).managed(rules.noClipboard)
                option("Play sound", nil, $session.rdp.sound)
                line("Gateway") { TextField("Gateway", text: $session.rdp.gateway, prompt: Text("Only for some companies")).keyboardType(.URL).exact().softField() }
                option("Only trusted certificates", "Never ask about a PC that can't prove who it is.", $session.rdp.strictCert.held(rules.validRdpCertificate, at: true))
                    .managed(rules.validRdpCertificate)
                option("Allow the old login", "The PC gets your password before it has proved who it is.", $session.rdp.allowNoNla.held(rules.validRdpCertificate, at: false))
                    .managed(rules.validRdpCertificate)
                option("Admin session", nil, $session.rdp.admin)
            }
            if session.protocol == .ssh {
                line("Jump host") { TextField("Jump host", text: $session.ssh.jumpHost, prompt: Text("name@server")).keyboardType(.URL).exact().softField() }
                    .managed(rules.noLegacySsh && session.ssh.jumpHost.isEmpty)
                if rules.noLegacySsh, !session.ssh.jumpHost.isEmpty { note("\(Managed.blocked) Remove the jump host to connect.") }
                line("tmux") { TextField("tmux session", text: $session.ssh.tmuxSession, prompt: Text("Keeps your shell when you leave")).exact().softField() }
                option("Reconnect by itself", nil, $session.ssh.autoReconnect)
                option("Allow old, weak algorithms", "For old routers and switches.", $session.ssh.legacyAlgorithms.held(rules.noLegacySsh, at: false))
                    .managed(rules.noLegacySsh)
                if session.isSaved {
                    Button("Forget the server's key") { model.forgetServer(session) }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    Text("Only if you know why it changed, for example after a reinstall.").font(.footnote).foregroundStyle(Look.ink2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    @ViewBuilder private var keyLine: some View {
        line("Key") {
            HStack(spacing: 16) {
                Text(!key.isEmpty ? "Not saved yet" : session.hasKey ? "Saved" : "None").foregroundStyle(key.isEmpty && !session.hasKey ? Look.ink3 : Look.ink)
                Spacer(minLength: 0)
                if !key.isEmpty {
                    Button("Remove") { key = "" }
                } else if session.hasKey {
                    Button("Forget") {
                        model.forgetKey(session)
                        session.hasKey = false
                    }
                } else if !rules.noSavedPasswords {
                    // Apple's own button: it may read the clipboard without asking.
                    PasteButton(payloadType: String.self) { texts in
                        Task { @MainActor in key = texts.first ?? "" }
                    }
                    .labelStyle(.titleOnly).tint(Look.accent).buttonBorderShape(.capsule)
                    Button("File") { isPickingKey = true }
                }
            }
            .font(.callout).softField()
        }
        if rules.noSavedPasswords { note(Managed.blocked) }
        if !session.ssh.identityFile.isEmpty, !session.hasKey, key.isEmpty {
            note("On your computer this uses a key file. To use it here, add the private key.")
        }
    }

    private var isPublic: Bool {
        session.protocol == .vnc && (!session.vnc.allowPublic || rules.noPublicVnc) && !Core.with(session.host) { rr_host_is_private($0) }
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

    private func choice(_ name: String, _ now: String, @ViewBuilder _ items: () -> some View) -> some View {
        Menu(content: items) {
            HStack {
                Text(now).foregroundStyle(Look.ink).lineLimit(1)
                Spacer(minLength: 8)
                Image(systemName: "chevron.up.chevron.down").font(.footnote).foregroundStyle(Look.ink3)
            }
            .softField().contentShape(.rect)
        }
        .accessibilityLabel(name).accessibilityValue(now)
    }

    private func option(_ name: String, _ why: String?, _ on: Binding<Bool>) -> some View {
        Toggle(isOn: on) {
            Text(name).foregroundStyle(Look.ink)
            if let why { Text(why).font(.footnote).foregroundStyle(Look.ink2) }
        }
        .tint(Look.accent).frame(minHeight: 44)
    }
}
