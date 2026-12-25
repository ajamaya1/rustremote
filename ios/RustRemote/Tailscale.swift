import SwiftUI

/// In Settings, once signed in.
struct TailscaleSettings: View {
    @Environment(Model.self) private var model
    @Environment(\.dismiss) private var dismiss
    private var device: TailscaleDevice { model.tailscale }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if device.link == .on, device.problem == nil {
                    Text("Signed in.").foregroundStyle(Look.ink)
                    Text(model.tailnet.count).foregroundStyle(Look.ink2)
                } else {
                    TailscaleState()
                }
                Button("Sign out of Tailscale", action: device.signOut).foregroundStyle(Look.red).frame(minHeight: 44).disabled(device.isBusy)
                if !device.name.isEmpty {
                    Text("This iPad is in your Tailscale account as “\(device.name)”.").font(.footnote).foregroundStyle(Look.ink2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading).padding(24)
        }
        .background(Look.solid)
        .navigationTitle("Tailscale").navigationBarTitleDisplayMode(.inline)
        .onChange(of: device.link) { if device.link == .none { dismiss() } }
    }
}

/// What to do or wait for, unless all is well.
struct TailscaleState: View {
    @Environment(Model.self) private var model
    private var device: TailscaleDevice { model.tailscale }

    var body: some View {
        if let problem = device.problem {
            Text(problem).font(.callout).foregroundStyle(Look.ink2)
        } else if device.link == .approval {
            Text("Someone who manages your Tailscale network has to approve this iPad.").font(.callout).foregroundStyle(Look.ink2)
        } else if device.link == .connecting {
            Text("Connecting").foregroundStyle(Look.ink3)
        }
        if device.link == .signInAgain { TailscaleSignIn() }
    }
}

struct TailscaleSignIn: View {
    @Environment(Model.self) private var model

    var body: some View {
        HStack(spacing: 10) {
            Button("Sign in to Tailscale", action: model.signInToTailscale).foregroundStyle(Look.accentInk).disabled(model.tailscale.isBusy)
            if model.tailscale.isBusy { ProgressView() }
        }
        .frame(minHeight: 28)
    }
}

/// Always in the list, signed in or not.
struct TailscaleRows<Row: View>: View {
    @Environment(Model.self) private var model
    let computers: [Tailnet.Computer]
    let isSearching: Bool
    @ViewBuilder let row: (Tailnet.Computer) -> Row

    var body: some View {
        if model.tailscale.link == .none {
            TailscaleSignIn()
        } else {
            if !isSearching { TailscaleState() }
            ForEach(computers) { row($0) }
            if model.tailscale.link == .on, model.tailscale.problem == nil, model.tailnet.computers.isEmpty {
                Text("No computers found").foregroundStyle(Look.ink3)
            }
        }
    }
}
