import SwiftUI

enum Tailscale {
    /// Tailscale doesn't document a way to open its app from another one. This
    /// page has a button for it, or to get it.
    static let store = URL(string: "https://apps.apple.com/app/tailscale/id1470499037")!
}

/// In Settings, once signed in.
struct TailscaleSettings: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text("Signed in.").foregroundStyle(Look.ink)
                if let problem = model.tailnet.problem {
                    Text(problem).foregroundStyle(Look.red)
                } else if model.isAskingTailscale {
                    ProgressView()
                } else {
                    Text(model.tailnet.count).foregroundStyle(Look.ink2)
                }
                HStack(spacing: 20) {
                    Button("Look again") { model.askTailscale(byHand: true) }.buttonStyle(MainButton())
                    Button("Sign out") {
                        model.signOutOfTailscale()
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

/// Always in the list, signed in or not.
struct TailscaleRows<Row: View>: View {
    @Environment(Model.self) private var model
    @Environment(\.openURL) private var openURL
    @AppStorage("hidesTailscaleOff") private var hidesOff = false
    let computers: [Tailnet.Computer]
    let isSearching: Bool
    @ViewBuilder let row: (Tailnet.Computer) -> Row

    var body: some View {
        if !model.tailnet.hasKey {
            Button("Sign in to Tailscale", action: model.signInToTailscale).foregroundStyle(Look.accentInk).frame(minHeight: 28)
                .managed(Managed.rules.noSavedPasswords)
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
