import RustRemoteCore
import SwiftUI
import UniformTypeIdentifiers

/// When the app was last used, for the automatic lock. Touches in its window
/// come from `TouchWatch`; keys, a mouse and typing are counted here.
@MainActor
enum Used {
    static var last = Date()

    static func watch() {
        for name in [UITextField.textDidChangeNotification, UITextView.textDidChangeNotification] {
            _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { _ in
                MainActor.assumeIsolated { last = Date() }
            }
        }
    }
}

/// Whether the vault is part of this device's own backups. The mark is on the
/// folder, so it covers everything in it.
@MainActor
enum Backups {
    private static let key = "vaultInBackups"
    static var isOn: Bool { UserDefaults.standard.bool(forKey: key) }

    /// Off unless the person chose otherwise. At every start, as a restored
    /// folder doesn't bring the mark along.
    static func apply(to folder: URL = .applicationSupportDirectory.appending(path: "RustRemote")) throws {
        var folder = folder
        var values = URLResourceValues()
        values.isExcludedFromBackup = !isOn
        try folder.setResourceValues(values)
    }

    static func set(_ on: Bool) throws {
        let before = isOn
        UserDefaults.standard.set(on, forKey: key)
        do { try apply() } catch {
            UserDefaults.standard.set(before, forKey: key)
            throw error
        }
        rr_vault_note_backups(on)
    }
}

/// Looking after the vault, in Settings.
struct VaultSection: View {
    /// Settings closes itself first.
    let lockNow: () -> Void
    @Environment(Model.self) private var model
    @State private var isBusy = false
    @State private var confirming: Bool?
    @State private var isInBackups = Backups.isOn
    @State private var isTyping = false
    @State private var typed = ""

    private var here: Int? { model.vault.open?.passkeys.firstIndex(where: \.here) }
    private var minutes: Int { model.vault.open?.autoLockMinutes ?? 0 }
    private var most: Int { Managed.rules.maxAutoLock ?? 1440 }

    var body: some View {
        Section("Vault") {
            Toggle("Unlock with \(Device.unlock)", isOn: .init(get: { here != nil }, set: { confirming = $0 }))
                .tint(Look.accent).disabled(isBusy || (here == nil && model.vault.passkeyUnavailable != nil))
                .sheet(item: .init(get: { confirming.map(Turn.init) }, set: { confirming = $0?.on })) { turn in
                    ConfirmPassword(title: turn.on ? "Turn on \(Device.unlock)" : "Turn off \(Device.unlock)", reason: turn.on
                        ? "Enter your master password, to show that it's you."
                        : "After this only your master password opens the vault. Enter it, to be sure that you still have it.") { change(turn.on) }
                }
            if let why = model.vault.passkeyUnavailable, here == nil { Text(why).font(.footnote).foregroundStyle(Look.ink2) }
            Picker("Lock when not used", selection: .init(get: { minutes }, set: pick)) {
                ForEach(choices, id: \.self) { Text($0 == 0 ? "Never" : $0 == 1 ? "After 1 minute" : "After \($0) minutes").tag($0) }
                Text("Other…").tag(-1)
            }
            .alert("Lock when not used", isPresented: $isTyping) {
                TextField("Minutes", text: $typed).keyboardType(.numberPad)
                Button("Set") { if let n = Int(typed), (1...most).contains(n) { model.setAutoLock(n) } else { model.message = "Enter a number from 1 to \(most)." } }
                Button("Cancel", role: .cancel) {}
            } message: { Text("After how many minutes?") }
            NavigationLink("Change master password") { ChangePassword() }
            NavigationLink("Recovery code") { RecoveryCode() }
            NavigationLink("Security log") { SecurityLog() }
            VStack(alignment: .leading, spacing: 4) {
                Toggle("Keep the vault in this iPad's backups", isOn: .init(get: { isInBackups }, set: setBackups)).tint(Look.accent)
                Text(isInBackups ? "Backups in iCloud or on a computer hold a copy. It stays encrypted, and needs your master password."
                    : "Lose this iPad, and the vault is gone, unless you have an export.")
                    .font(.footnote).foregroundStyle(Look.ink2)
            }
            Button("Lock now", action: lockNow)
        }
    }

    private struct Turn: Identifiable { let on: Bool; var id: Bool { on } }

    private var choices: [Int] {
        Set([0, 1, 5, 15, 30, 60, most, minutes]).sorted().filter { m in
            Managed.rules.maxAutoLock == nil ? m != 1440 || m == minutes : (1...most).contains(m)
        }
    }

    private func pick(_ m: Int) {
        if m >= 0 { return model.setAutoLock(m) }
        (typed, isTyping) = ("", true)
    }

    private func change(_ on: Bool) {
        if !on { return here.map(model.removePasskey) ?? () }
        isBusy = true
        Task {
            await model.addPasskey()
            isBusy = false
        }
    }

    private func setBackups(_ on: Bool) {
        do { try Backups.set(on) } catch { model.message = error.shown }
        isInBackups = Backups.isOn
    }
}

// MARK: Pieces

/// A page of text and boxes.
private struct Page<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) { content }
                .foregroundStyle(Look.ink).frame(maxWidth: 520, alignment: .leading).padding(24).frame(maxWidth: .infinity)
        }
        .background(Look.solid)
    }
}

private struct Outcome: View {
    let isBusy: Bool
    let error: String?
    var body: some View {
        if let error { Text(error).font(.callout).foregroundStyle(Look.red).fixedSize(horizontal: false, vertical: true) }
        if isBusy { ProgressView() }
    }
}

private struct Quiet: View {
    let text: String
    init(_ text: String) { self.text = text }
    var body: some View { Text(text).foregroundStyle(Look.ink2).fixedSize(horizontal: false, vertical: true) }
}

/// What the core thinks of a new password, as it is typed.
private func problem(_ new: String, _ again: String, forFile: Bool = false) -> String? {
    guard !new.isEmpty else { return nil }
    do { try Core.take(Core.with(new) { rr_vault_password_problem($0, forFile) }) } catch { return error.shown }
    return !again.isEmpty && again != new ? "The passwords are not the same." : nil
}

/// Boxes must be empty before they go, or iOS offers to save what was in them.
private func afterEmptying(_ then: @escaping @MainActor () -> Void) {
    Task { @MainActor in
        try? await Task.sleep(for: .milliseconds(60))
        then()
    }
}

private struct ConfirmPassword: View {
    let title: String
    let reason: String
    let then: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var password = ""
    @State private var isBusy = false
    @State private var error: String?

    var body: some View {
        NavigationStack {
            Page {
                Quiet(reason)
                SecureField("Master password", text: $password).secret().softField().submitLabel(.go).onSubmit(go)
                Outcome(isBusy: isBusy, error: error)
            }
            .navigationTitle(title).navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) { Button("Continue", action: go).disabled(password.isEmpty || isBusy) }
            }
        }
        .presentationDetents([.medium, .large])
    }

    private func go() {
        guard !password.isEmpty, !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task { [password] in
            do {
                try await Core.away { _ = try Core.take(Core.with(password) { rr_vault_check($0) }) }
                self.password = ""
                afterEmptying {
                    dismiss()
                    then()
                }
            } catch { self.error = error.shown }
            isBusy = false
        }
    }
}

// MARK: Master password

private struct ChangePassword: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(Model.self) private var model
    @State private var old = ""
    @State private var new = ""
    @State private var again = ""
    @State private var isBusy = false
    @State private var error: String?
    @State private var isDone = false

    var body: some View {
        Page {
            if isDone {
                Text("Your master password is changed.")
                Quiet("Exports, and copies of the vault in older backups, still open with the old one.")
            } else {
                Quiet("Four or more unrelated words are strong and easy to remember. Nobody can reset it for you.")
                SecureField("Current password or recovery code", text: $old).secret().softField()
                SecureField("New password", text: $new).secret().softField()
                SecureField("New password again", text: $again).secret().softField().submitLabel(.go).onSubmit(go)
                if let p = problem(new, again), error == nil { Text(p).font(.callout).foregroundStyle(Look.ink3) }
                Button("Change password", action: go).buttonStyle(MainButton()).disabled(!isReady || isBusy)
                Outcome(isBusy: isBusy, error: error)
            }
        }
        .navigationTitle("Master password").navigationBarTitleDisplayMode(.inline)
        .onChange(of: old + new + again) { error = nil }
        .onDisappear { (old, new, again) = ("", "", "") }
    }

    private var isReady: Bool { !old.isEmpty && !new.isEmpty && new == again && problem(new, again) == nil }

    private func go() {
        guard isReady, !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task { [old, new] in
            do {
                try await Core.away { _ = try Core.take(Core.with(old) { o in Core.with(new) { rr_vault_change_password(o, $0) } }) }
                (self.old, self.new, again) = ("", "", "")
                model.refresh()
                afterEmptying { isDone = true }
            } catch { self.error = error.shown }
            isBusy = false
        }
    }
}

// MARK: Recovery codes

/// A code to write down, shown once.
private struct CodeToKeep: View {
    let code: String
    @Binding var isSaved: Bool
    @Environment(Model.self) private var model
    @State private var isCopied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(code).font(.title3.monospaced()).textSelection(.enabled)
                .padding(14).frame(maxWidth: .infinity, alignment: .leading).background(Look.field, in: .rect(cornerRadius: 10))
                .accessibilityLabel("Recovery code").accessibilityValue(code)
            // Only on this device, and not for long.
            Button(isCopied ? "Copied for 2 minutes" : "Copy") {
                UIPasteboard.general.setItems([["public.utf8-plain-text": code]], options: [.localOnly: true, .expirationDate: Date().addingTimeInterval(120)])
                isCopied = true
            }
            .frame(minHeight: 44)
            Quiet("Write it down and keep it away from this iPad. It is shown only now.")
            Toggle("I have saved this code", isOn: $isSaved).tint(Look.accent)
        }
        .onAppear { model.showsCode = true }
        .onDisappear { model.showsCode = false }
    }
}

private func newCode() -> String {
    struct New: Decodable { var code: String }
    return (try? Core.decode(New.self, Core.take(rr_vault_new_code())))?.code ?? ""
}

private struct RecoveryCode: View {
    @Environment(Model.self) private var model
    private enum Step { case choose, renew, require, stop, done(String) }
    @State private var step = Step.choose
    @State private var code = ""
    @State private var isSaved = false
    @State private var password = ""
    @State private var isBusy = false
    @State private var error: String?

    private var isRequired: Bool { model.vault.open?.passkeyRequired == true }
    private var hasPasskey: Bool { model.vault.open?.passkeys.contains(where: \.here) == true }

    var body: some View {
        Page {
            switch step {
            case .choose: choose
            case .renew:
                Quiet("This code takes the place of your master password (or first recovery code), which stops working. \(isRequired ? "The second code, for when \(Device.unlock) is lost, stays as it is. Keep both." : "\(Device.unlock) keeps working.")")
                CodeToKeep(code: code, isSaved: $isSaved)
                buttons("Use this code", isReady: isSaved) { [code] in
                    _ = try Core.take(Core.with(code) { rr_vault_use_code($0) })
                } done: { "Done. The new code is now your master password." }
            case .require:
                Quiet("This second code does not replace your master password. Without \(Device.unlock) the vault opens only with both together. If you lose \(Device.unlock) and one of the two, nobody can open it.")
                CodeToKeep(code: code, isSaved: $isSaved)
                SecureField("Master password", text: $password).secret().softField()
                buttons("Always ask for \(Device.unlock)", isReady: isSaved && !password.isEmpty) { [code, password] in
                    _ = try Core.take(Core.with(password) { p in Core.with(code) { rr_vault_require_passkey(p, $0) } })
                } done: { "Done. The master password alone no longer opens the vault." }
            case .stop:
                Quiet("Your master password alone will open the vault again. Enter it, to be sure that you still have it.")
                SecureField("Master password", text: $password).secret().softField()
                buttons("Stop asking", isReady: !password.isEmpty) { [password] in
                    _ = try Core.take(Core.with(password) { rr_vault_stop_requiring_passkey($0) })
                } done: { "Done. The master password opens the vault again." }
            case .done(let news):
                Text(news)
            }
        }
        .navigationTitle("Recovery code").navigationBarTitleDisplayMode(.inline)
        .onDisappear { (password, code) = ("", "") }
    }

    @ViewBuilder private var choose: some View {
        if hasPasskey {
            Text("New recovery code").font(.headline)
            Quiet("If you lost your master password or first recovery code: confirm with \(Device.unlock) and get a new code in its place.")
            Button("Make a new code") { begin(.renew) }.buttonStyle(MainButton())
            Divider().padding(.vertical, 6)
            Text("Always ask for \(Device.unlock)").font(.headline)
            if isRequired {
                Quiet("On. Without \(Device.unlock) the vault needs both your master password and the second recovery code.")
                Button("Turn off") { begin(.stop) }.frame(minHeight: 44)
            } else {
                Quiet("Two locks: the master password alone no longer opens the vault. You get a second recovery code for when \(Device.unlock) is lost.")
                Button("Turn on") { begin(.require) }.frame(minHeight: 44)
            }
        } else {
            Quiet(isRequired ? "This vault always asks for a passkey that is on another device. You can turn that off with your master password."
                : "Turn on \(Device.unlock) in Settings first. Then you can get a recovery code here, also when you have forgotten your master password.")
            if isRequired { Button("Turn off") { begin(.stop) }.buttonStyle(MainButton()) }
        }
    }

    private func buttons(_ title: String, isReady: Bool, _ work: @escaping @Sendable () throws -> Void, done: @escaping () -> String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 16) {
                Button(title) { run(work, done) }.buttonStyle(MainButton()).disabled(!isReady)
                Button("Cancel") {
                    password = ""
                    afterEmptying { step = .choose }
                }
                .frame(minHeight: 44)
            }
            .disabled(isBusy)
            Outcome(isBusy: isBusy, error: error)
        }
    }

    private func begin(_ next: Step) {
        (code, isSaved, password, error) = (newCode(), false, "", nil)
        step = next
    }

    private func run(_ work: @escaping @Sendable () throws -> Void, _ done: @escaping () -> String) {
        guard !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task {
            do {
                try await Core.away(work)
                (password, code) = ("", "")
                model.refresh()
                afterEmptying { step = .done(done()) }
            } catch { self.error = error.shown }
            isBusy = false
        }
    }
}

/// On the first screen: Face ID or Touch ID from the start, and a code in place
/// of a password.
struct CodeInsteadOfPassword: View {
    @Environment(Model.self) private var model
    @State private var isOpen = false
    @State private var code = ""
    @State private var isSaved = false
    @State private var isBusy = false
    @State private var error: String?

    var body: some View {
        if !model.vault.exists, model.vault.passkeyUnavailable == nil {
            Button("Use \(Device.unlock) and no password") { (code, isSaved, error, isOpen) = (newCode(), false, nil, true) }
                .frame(minHeight: 44)
                .sheet(isPresented: $isOpen) {
                    NavigationStack {
                        Page {
                            Quiet("You will unlock with \(Device.unlock). This recovery code is the way in without it, for example on another device. It is also your master password.")
                            CodeToKeep(code: code, isSaved: $isSaved)
                            Button("Make vault", action: go).buttonStyle(MainButton()).disabled(!isSaved || isBusy)
                            Outcome(isBusy: isBusy, error: error)
                        }
                        .navigationTitle("Your recovery code").navigationBarTitleDisplayMode(.inline)
                        .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { isOpen = false }.disabled(isBusy) } }
                    }
                    .interactiveDismissDisabled()
                }
        }
    }

    private func go() {
        guard !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task { [model, code] in
            do {
                try await model.create(password: code)
                model.offersPasskey = false
                await model.addPasskey()
                if model.isOpen, model.vault.open?.passkeys.isEmpty != false {
                    model.message = "Your vault is made, but \(Device.unlock) isn't on yet. Until you turn it on in Settings, your recovery code opens the vault."
                }
            } catch { self.error = error.shown }
            isBusy = false
        }
    }
}

// MARK: Security log

private struct SecurityLog: View {
    private struct Log: Decodable {
        struct Entry: Decodable { var time: String; var text: String }
        var intact: Bool
        var entries: [Entry]
    }
    @State private var log: Log?

    var body: some View {
        List {
            if let log {
                if !log.intact {
                    Section { Text("This log was edited or damaged: entries don't follow on from each other.").foregroundStyle(Look.red) }
                }
                Section {
                    ForEach(Array(log.entries.enumerated()), id: \.offset) { _, e in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(e.text).foregroundStyle(Look.ink)
                            Text(Self.shown(e.time)).font(.footnote).foregroundStyle(Look.ink3)
                        }
                        .accessibilityElement(children: .combine)
                    }
                } footer: { Text("The newest 200 entries. It never holds passwords, addresses or user names.") }
            }
        }
        .scrollContentBackground(.hidden).background(Look.side)
        .navigationTitle("Security log").navigationBarTitleDisplayMode(.inline)
        .onAppear { log = try? Core.decode(Log.self, Core.take(rr_security_log())) }
    }

    private static func shown(_ time: String) -> String {
        (try? Date(time, strategy: .iso8601))?.formatted(date: .abbreviated, time: .standard) ?? time
    }
}

// MARK: Export

/// The encrypted file on its way to where the person wants it.
private struct ExportFile: FileDocument {
    static let type = UTType(filenameExtension: "rrexport", conformingTo: .data) ?? .data
    static let readableContentTypes = [type]
    let data: Data
    init(_ data: Data) { self.data = data }
    init(configuration: ReadConfiguration) throws { throw CocoaError(.featureUnsupported) }
    func fileWrapper(configuration: WriteConfiguration) throws -> FileWrapper { FileWrapper(regularFileWithContents: data) }
}

/// "Export" in Settings.
struct ExportRow: View {
    @State private var isOpen = false
    var body: some View {
        Button("Export") { isOpen = true }.managed(Managed.rules.noExport)
            .sheet(isPresented: $isOpen) { ExportView() }
    }
}

private struct ExportView: View {
    @Environment(\.dismiss) private var dismiss
    @State private var withPasswords = true
    @State private var master = ""
    @State private var password = ""
    @State private var again = ""
    @State private var isBusy = false
    @State private var error: String?
    @State private var file: ExportFile?
    @State private var isSaving = false
    @State private var isDone = false

    var body: some View {
        NavigationStack {
            Page {
                if isDone {
                    Text("Export saved.")
                    Quiet("On the other device: open \(Device.appName), make a vault, then choose Import in Settings.")
                    if withPasswords { Quiet("The file holds your passwords, encrypted. Delete it once you no longer need it.") }
                } else {
                    Quiet("Your sessions and shared logins in one encrypted file. It opens on a Windows PC, a Mac or another iPad.")
                    Toggle(isOn: $withPasswords) {
                        Text("Include passwords and SSH keys")
                    }
                    .tint(Look.accent).managed(Managed.rules.noSavedPasswords)
                    SecureField("Your master password", text: $master).secret().softField()
                    Quiet("Choose a password for the file. You need it to import. Nobody can recover it.")
                    SecureField("Password of the file", text: $password).secret().softField()
                    SecureField("The same again", text: $again).secret().softField().submitLabel(.go).onSubmit(go)
                    if let p = problem(password, again, forFile: true), error == nil { Text(p).font(.callout).foregroundStyle(Look.ink3) }
                    Outcome(isBusy: isBusy, error: error)
                }
            }
            .navigationTitle("Export").navigationBarTitleDisplayMode(.inline)
            .toolbar {
                if isDone {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() } }
                } else {
                    ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                    ToolbarItem(placement: .confirmationAction) { Button("Export", action: go).disabled(!isReady || isBusy) }
                }
            }
            .onChange(of: master + password + again) { if !master.isEmpty || !password.isEmpty { error = nil } }
            .fileExporter(isPresented: $isSaving, document: file, contentType: ExportFile.type, defaultFilename: Device.appName) { result in
                file = nil
                switch result {
                case .success: isDone = true
                case .failure(let e): error = "The file was not saved. \(e.localizedDescription)"
                }
            }
        }
    }

    private var isReady: Bool { !master.isEmpty && !password.isEmpty && password == again && problem(password, again, forFile: true) == nil }

    private func go() {
        guard isReady, !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task { [withPasswords, master, password] in
            do {
                let data = try await Core.away {
                    try Core.take(Core.with(master) { m in Core.with(password) { rr_export(withPasswords, m, $0) } })
                }
                (self.master, self.password, again) = ("", "", "")
                file = ExportFile(data)
                afterEmptying { isSaving = true }
            } catch { self.error = error.shown }
            isBusy = false
        }
    }
}

// MARK: Import

/// What an import would do, item by item.
struct ImportItems: View {
    struct Item: Decodable { var name: String; var session: Bool; var fate: Fate }
    enum Fate: String, Decodable { case new, same, changed }

    let items: [Item]
    @Binding var replace: Bool

    var body: some View {
        group("Will be added", .new)
        if has(.changed) {
            group("Here already, but different", .changed)
            Picker("Here already, but different", selection: $replace) {
                Text("Keep mine").tag(false)
                Text("Use the file's").tag(true)
            }
            .pickerStyle(.segmented)
        }
        group("Here already, stays as it is", .same)
    }

    private func has(_ fate: Fate) -> Bool { items.contains { $0.fate == fate } }

    @ViewBuilder private func group(_ title: String, _ fate: Fate) -> some View {
        let some = items.filter { $0.fate == fate }
        if !some.isEmpty {
            VStack(alignment: .leading, spacing: 6) {
                Text("\(title) (\(some.count))").font(.headline)
                ForEach(Array(some.prefix(200).enumerated()), id: \.offset) { _, i in
                    Label(i.name.isEmpty ? "No name" : i.name, systemImage: i.session ? "display" : "person").foregroundStyle(Look.ink2)
                }
                if some.count > 200 { Quiet("and \(some.count - 200) more") }
            }
            .padding(.top, 4)
        }
    }
}
