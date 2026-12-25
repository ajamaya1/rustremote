import SwiftUI

/// Makes the vault the first time, and opens it after that.
struct LockView: View {
    @Environment(Model.self) private var model
    @State private var password = ""
    @State private var again = ""
    @State private var code = ""
    @State private var needsCode = false
    @State private var isBusy = false
    @State private var error: String?
    @FocusState private var focus: Field?
    enum Field { case password, again, code }

    private var isNew: Bool { !model.vault.exists }
    private var hasPasskey: Bool { model.vault.passkey && model.vault.passkeyUnavailable == nil }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(isNew ? "Create your vault" : "Unlock your vault").font(.title2.bold()).foregroundStyle(Look.ink)
                Text(isNew ? "Your sessions and passwords are kept in it, encrypted. Choose a master password you will remember: nobody can reset it."
                    : needsCode ? "This vault needs its passkey, or your master password and the recovery code." : "Enter your master password.")
                    .foregroundStyle(Look.ink2).fixedSize(horizontal: false, vertical: true).padding(.bottom, 4)

                SecureField("Master password", text: $password).secret().softField()
                    .focused($focus, equals: .password).submitLabel(isNew || needsCode ? .next : .go).onSubmit(next)
                if isNew {
                    SecureField("Same password again", text: $again).secret().softField()
                        .focused($focus, equals: .again).submitLabel(.go).onSubmit(go)
                }
                if needsCode {
                    TextField("Recovery code", text: $code).secret().softField()
                        .focused($focus, equals: .code).submitLabel(.go).onSubmit(go)
                }
                if let problem = error ?? hint { Text(problem).font(.callout).foregroundStyle(error == nil ? Look.ink3 : Look.red) }

                HStack(spacing: 16) {
                    Button(isNew ? "Create vault" : "Unlock", action: go).buttonStyle(MainButton()).disabled(!isReady)
                    if hasPasskey {
                        Button(action: askPasskey) { Label("Use \(Device.unlock)", systemImage: Device.unlockIcon) }
                            .frame(minHeight: 44)
                    }
                    if isBusy { ProgressView() }
                }
                .disabled(isBusy).padding(.top, 6)
                CodeInsteadOfPassword().disabled(isBusy)
            }
            .frame(maxWidth: 380, alignment: .leading)
            .padding(24)
            .frame(maxWidth: .infinity)
            .containerRelativeFrame(.vertical, alignment: .center) { h, _ in max(h * 0.8, 0) }
        }
        .scrollBounceBehavior(.basedOnSize)
        .background(Look.solid)
        .onChange(of: model.isActive, initial: true) { if model.isActive, hasPasskey, model.asksByItself { askPasskey() } }
        .onAppear { needsCode = model.vault.exists && !model.vault.password }
        .onDisappear { (password, again, code) = ("", "", "") }
    }

    private var hint: String? {
        guard isNew, !password.isEmpty else { return nil }
        if password.count < model.vault.minPassword { return "At least \(model.vault.minPassword) characters." }
        return !again.isEmpty && again != password ? "The passwords are not the same." : nil
    }

    private var isReady: Bool {
        isNew ? password.count >= model.vault.minPassword && again == password : !password.isEmpty && (!needsCode || !code.isEmpty)
    }

    private func next() {
        if isNew { focus = .again } else if needsCode { focus = .code } else { go() }
    }

    private func go() {
        guard isReady else { return }
        run { [isNew, password, code] in
            if isNew { try await model.create(password: password) } else { try await model.unlock(password: password, code: code) }
        }
    }

    private func askPasskey() {
        model.asksByItself = false
        run { try await model.unlockWithPasskey() }
    }

    private func run(_ work: @escaping () async throws -> Void) {
        guard !isBusy else { return }
        (isBusy, error) = (true, nil)
        Task {
            do { try await work() } catch {
                if (error as? Core.Failure)?.kind == .needsPasskey { needsCode = true } else { self.error = error.shown }
            }
            isBusy = false
        }
    }
}
