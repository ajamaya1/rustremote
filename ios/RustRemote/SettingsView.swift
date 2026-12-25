import RustRemoteCore
import SwiftUI
import UniformTypeIdentifiers

struct SettingsView: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var editing: Login?
    @State private var isPicking = false
    @State private var file: ImportFile?
    @State private var isBusy = false

    private var here: Int? { model.vault.open?.passkeys.firstIndex(where: \.here) }

    var body: some View {
        NavigationStack {
            List {
                Section("Vault") {
                    Toggle("Unlock with \(Device.unlock)", isOn: .init(get: { here != nil }, set: setPasskey))
                        .tint(Look.accent).disabled(isBusy || (here == nil && model.vault.passkeyUnavailable != nil))
                    if let why = model.vault.passkeyUnavailable, here == nil { Text(why).font(.footnote).foregroundStyle(Look.ink2) }
                    Picker("Lock when not used", selection: .init(get: { model.vault.open?.autoLockMinutes ?? 0 }, set: model.setAutoLock)) {
                        ForEach(minutes, id: \.self) { Text($0 == 0 ? "Never" : $0 == 1 ? "After 1 minute" : "After \($0) minutes").tag($0) }
                    }
                    Button("Lock now") {
                        dismiss()
                        model.lockNow()
                    }
                }
                Section {
                    ForEach(model.logins) { l in
                        Button { editing = l } label: {
                            LabeledContent(l.name, value: l.username).foregroundStyle(Look.ink)
                        }
                        .swipeActions { Button("Delete") { model.delete(l) }.tint(Look.red) }
                    }
                    Button("New login") { editing = Login() }
                } header: { Text("Shared logins") } footer: { Text("One name and password for several sessions.") }
                Section {
                    NavigationLink("Tailscale") { TailscaleSettings() }
                } footer: { Text(model.tailnet.hasKey ? "Your Tailscale computers show in the list." : "Shows the computers on your Tailscale network in the list.") }
                Section {
                    Button("Import from your computer") { isPicking = true }
                } footer: { Text("In the app on your computer, choose Export. Then save the file to iCloud Drive, or send it here with AirDrop.") }
                Section {
                    LabeledContent("Version", value: "\(info("CFBundleShortVersionString")) (\(info("CFBundleVersion")))")
                } footer: { Text("Not on \(Device.name) yet: Windows 365 and live video.") }
            }
            .scrollContentBackground(.hidden).background(Look.side)
            .navigationTitle("Settings").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } } }
            .sheet(item: $editing) { LoginEditor(login: $0) }
            .sheet(item: $file) { ImportView(file: $0) }
            .fileImporter(isPresented: $isPicking, allowedContentTypes: [.data], onCompletion: read)
            .alert("LabCommander", isPresented: .init(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
                Button("OK") {}
            } message: { Text(model.message ?? "") }
        }
    }

    private var minutes: [Int] { Array(Set([0, 1, 5, 15, 30, 60, model.vault.open?.autoLockMinutes ?? 0])).sorted() }
    private func info(_ key: String) -> String { Bundle.main.object(forInfoDictionaryKey: key) as? String ?? "" }

    private func setPasskey(_ on: Bool) {
        if !on { return here.map(model.removePasskey) ?? () }
        isBusy = true
        Task {
            await model.addPasskey()
            isBusy = false
        }
    }

    private func read(_ picked: Result<URL, any Error>) {
        do {
            let url = try picked.get()
            let isScoped = url.startAccessingSecurityScopedResource()
            defer { if isScoped { url.stopAccessingSecurityScopedResource() } }
            let size = try url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
            guard size <= 64 << 20 else {
                model.message = "That file is too large to be an export of your sessions."
                return
            }
            file = ImportFile(name: url.lastPathComponent, data: try Data(contentsOf: url))
        } catch {
            model.message = error.shown
        }
    }
}

private struct TailscaleSettings: View {
    @Environment(Model.self) private var model
    @State private var key = ""

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if model.tailnet.hasKey {
                    Text("A key is saved in your vault.").foregroundStyle(Look.ink)
                    if let problem = model.tailnet.problem {
                        Text(problem).foregroundStyle(Look.red)
                    } else if model.isAskingTailscale {
                        ProgressView()
                    } else {
                        Text(model.tailnet.computers.isEmpty ? "No computers found." : "\(model.tailnet.computers.count) found.").foregroundStyle(Look.ink2)
                    }
                    HStack(spacing: 20) {
                        Button("Look again") { model.askTailscale(byHand: true) }.buttonStyle(MainButton())
                        Button("Remove key") { _ = model.setTailscaleKey("") }.foregroundStyle(Look.red).frame(minHeight: 44)
                    }
                } else {
                    Text("The app needs a key that can only read your list of devices.").foregroundStyle(Look.ink)
                    VStack(alignment: .leading, spacing: 8) {
                        Text("1. Open Tailscale's admin page, then Settings, then Trust credentials.")
                        Text("2. Make an OAuth credential. Under Devices, turn on Core: Read, and nothing else.")
                        Text("3. Copy the client secret and paste it here.")
                    }
                    .foregroundStyle(Look.ink2)
                    SecureField("Client secret", text: $key).secret().softField().submitLabel(.done).onSubmit(save)
                    Button("Save", action: save).buttonStyle(MainButton()).disabled(key.trimmed.isEmpty)
                    Text("Tailscale must also be on, on this \(Device.name), to connect to them.").font(.footnote).foregroundStyle(Look.ink2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(24)
        }
        .background(Look.solid)
        .navigationTitle("Tailscale").navigationBarTitleDisplayMode(.inline)
    }

    private func save() { if model.setTailscaleKey(key) { key = "" } }
}

private struct LoginEditor: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State var login: Login
    @State private var password = ""

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 12) {
                    TextField("Name", text: $login.name, prompt: Text("Name, such as Office")).softField()
                    TextField("User name", text: $login.username).exact().softField()
                    SecureField("Password", text: $password, prompt: Text(login.hasPassword ? "Password (saved)" : "Password")).secret().softField()
                }
                .padding(24)
            }
            .background(Look.solid)
            .navigationTitle(login.id.isEmpty ? "New login" : login.name).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        if login.name.trimmed.isEmpty { login.name = login.username }
                        guard model.save(login, password: password) else { return }
                        password = ""
                        Task {
                            try? await Task.sleep(for: .milliseconds(60))
                            dismiss()
                        }
                    }
                    .disabled(login.username.trimmed.isEmpty)
                }
            }
        }
        .presentationDetents([.medium, .large])
        .alert("LabCommander", isPresented: .init(get: { model.message != nil }, set: { if !$0 { model.message = nil } })) {
            Button("OK") {}
        } message: { Text(model.message ?? "") }
    }
}

struct ImportFile: Identifiable {
    let id = UUID()
    var name: String
    var data: Data
}

/// Password first, then what is inside, then adding it.
struct ImportView: View {
    struct Found: Decodable { var id: UInt64; var sessions: Int; var credentials: Int; var passwords: Int; var existing: Int }

    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    let file: ImportFile
    @State private var password = ""
    @State private var code = ""
    @State private var needsCode = false
    @State private var found: Found?
    @State private var replace = false
    @State private var isBusy = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    if let found {
                        Text("In this file: \(count(found.sessions, "session")), \(count(found.credentials, "shared login")) and \(count(found.passwords, "password")).")
                        if found.existing > 0 {
                            Text(found.existing == 1 ? "One of them is here already." : "\(found.existing) of them are here already.")
                            Toggle("Replace what is here", isOn: $replace).tint(Look.accent)
                        }
                    } else {
                        Text("Enter the password you chose when you exported it.").foregroundStyle(Look.ink2)
                        SecureField("Password of the file", text: $password).secret().softField().submitLabel(.go).onSubmit(open)
                        if needsCode { TextField("Recovery code", text: $code).secret().softField() }
                    }
                    if let error { Text(error).font(.callout).foregroundStyle(Look.red) }
                    if isBusy { ProgressView() }
                }
                .foregroundStyle(Look.ink).frame(maxWidth: .infinity, alignment: .leading).padding(24)
            }
            .background(Look.solid)
            .navigationTitle(file.name).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    if found == nil { Button("Open", action: open).disabled(password.isEmpty || isBusy) } else { Button("Add", action: add) }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .onDisappear { if let found { rr_import_close(found.id) } }
    }

    private func count(_ n: Int, _ what: String) -> String { "\(n) \(what)\(n == 1 ? "" : "s")" }

    private func open() {
        guard !password.isEmpty, !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task { [data = file.data, password, code] in
            do {
                let body = try await Core.away {
                    try data.withUnsafeBytes { raw in
                        let f = RrStr(data: raw.bindMemory(to: UInt8.self).baseAddress, len: raw.count)
                        return try Core.take(Core.with(password) { p in Core.with(code) { rr_import_open(f, p, $0) } })
                    }
                }
                // Empty before it goes, or iOS offers to save it in its own app.
                (self.password, self.code) = ("", "")
                try? await Task.sleep(for: .milliseconds(60))
                found = try Core.decode(Found.self, body)
            } catch {
                if (error as? Core.Failure)?.kind == .needsCode { needsCode = true }
                self.error = error.shown
            }
            isBusy = false
        }
    }

    private func add() {
        guard let f = found else { return }
        do {
            try Core.take(rr_import_apply(f.id, replace))
            found = nil
            model.refresh()
            dismiss()
        } catch {
            self.error = error.shown
        }
    }
}
