import SwiftUI

enum Tailscale {
    /// Where Tailscale's own instructions send you to make a credential.
    static let page = URL(string: "https://console.tailscale.com/admin/settings/trust-credentials")!
    /// Tailscale doesn't document a way to open its app from another one. This
    /// page has a button for it, or to get it.
    static let store = URL(string: "https://apps.apple.com/app/tailscale/id1470499037")!
}

/// Three steps, and the key is checked as soon as it is pasted.
struct LinkTailscale: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var problem: String?
    @State private var isChecking = false

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    Text("Your Tailscale computers will show in the list by themselves.").foregroundStyle(Look.ink2)
                    step(1, "Open Tailscale's page and sign in.") {
                        Link("Open the page", destination: Tailscale.page).buttonStyle(MainButton())
                    }
                    step(2, "Choose Credential, then OAuth. Under Devices, tick Read for Core, and nothing else. Then choose Generate credential.") { EmptyView() }
                    step(3, "Copy the client secret, come back here and paste it.") {
                        HStack(spacing: 14) {
                            // Apple's own button: it may read the clipboard without asking.
                            PasteButton(payloadType: String.self) { texts in
                                let count = UIPasteboard.general.changeCount
                                Task { @MainActor in check(texts.first ?? "", count) }
                            }
                            .buttonBorderShape(.capsule).controlSize(.large).tint(Look.accent).disabled(isChecking)
                            if isChecking { ProgressView() }
                        }
                        if let problem { Text(problem).foregroundStyle(Look.red) }
                    }
                    Text("The secret can only read your list of computers. It stays in your vault.").font(.footnote).foregroundStyle(Look.ink2)
                }
                .foregroundStyle(Look.ink).frame(maxWidth: .infinity, alignment: .leading).padding(24)
            }
            .background(Look.solid)
            .navigationTitle("Link Tailscale").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
        }
        .interactiveDismissDisabled(isChecking)
    }

    private func step(_ n: Int, _ text: String, @ViewBuilder _ more: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text("\(n)").fontWeight(.semibold).foregroundStyle(Look.ink3).frame(width: 14)
            VStack(alignment: .leading, spacing: 12) {
                Text(text)
                more()
            }
        }
    }

    private func check(_ secret: String, _ count: Int) {
        guard !isChecking else { return }
        (isChecking, problem) = (true, nil)
        Task {
            problem = await model.linkTailscale(secret)
            isChecking = false
            guard problem == nil else { return }
            // Nothing newer was copied: don't leave the secret there. Comparing
            // the text itself would make iPadOS ask about pasting.
            if UIPasteboard.general.changeCount == count { UIPasteboard.general.items = [] }
            dismiss()
        }
    }
}

/// In Settings, once it is linked.
struct TailscaleSettings: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Linked. The key is in your vault.").foregroundStyle(Look.ink)
                if let problem = model.tailnet.problem {
                    Text(problem).foregroundStyle(Look.red)
                } else if model.isAskingTailscale {
                    ProgressView()
                } else {
                    Text(model.tailnet.count).foregroundStyle(Look.ink2)
                }
                HStack(spacing: 20) {
                    Button("Look again") { model.askTailscale(byHand: true) }.buttonStyle(MainButton())
                    Button("Unlink") {
                        model.unlinkTailscale()
                        dismiss()
                    }
                    .foregroundStyle(Look.red).frame(minHeight: 44)
                }
                Text("To connect to them, Tailscale must be on, on this iPad.").font(.footnote).foregroundStyle(Look.ink2)
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(24)
        }
        .background(Look.solid)
        .navigationTitle("Tailscale").navigationBarTitleDisplayMode(.inline)
    }
}

/// Always in the list, linked or not.
struct TailscaleRows<Row: View>: View {
    @Environment(Model.self) private var model
    @Environment(\.openURL) private var openURL
    @AppStorage("hidesTailscaleOff") private var hidesOff = false
    let computers: [Tailnet.Computer]
    let isSearching: Bool
    @ViewBuilder let row: (Tailnet.Computer) -> Row

    var body: some View {
        if !model.tailnet.hasKey {
            Button("Link Tailscale…") { model.linksTailscale = true }.foregroundStyle(Look.accentInk).frame(minHeight: 28)
        } else {
            if model.isTailscaleOff, !hidesOff, !isSearching {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Tailscale is off on this iPad").foregroundStyle(Look.ink2)
                    HStack(spacing: 22) {
                        Button("Show in App Store") { openURL(Tailscale.store) }
                        Button("Hide") { hidesOff = true }
                    }
                    .buttonStyle(.borderless).foregroundStyle(Look.accentInk).frame(minHeight: 36)
                }
                .font(.callout)
            }
            if let problem = model.tailnet.problem, !isSearching { Text(problem).font(.callout).foregroundStyle(Look.ink2) }
            ForEach(computers) { row($0) }
            if model.tailnet.computers.isEmpty, model.tailnet.problem == nil {
                Text(model.isAskingTailscale ? "Looking" : "No computers found").foregroundStyle(Look.ink3)
            }
        }
    }
}
