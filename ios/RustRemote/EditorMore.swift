import SwiftUI

/// Everything under "More": the desktop's options, in its words and order.
/// What an iPad can't do isn't shown, and stays as it was saved.
extension Fields {
    var more: some View {
        VStack(spacing: 10) {
            line("Port") {
                TextField("Port", value: $session.port, format: .number.grouping(.never)).keyboardType(.numberPad).softField()
                    .onChange(of: session.port) { _, p in session.port = min(max(p, 1), 65535) }
            }
            switch session.protocol {
            case .vnc: vncOptions
            case .rdp: rdpOptions
            case .ssh: sshOptions
            case .cloud: EmptyView()
            }
        }
    }

    @ViewBuilder private var vncOptions: some View {
        pick("Connection", "How fast the line is.", $session.vnc.quality, Words.now.qualities)
        option("Live video", "For Macs with Apple silicon. Needs your Mac user name. Off: the standard VNC mode.", $session.vnc.live)
        option("View only", "Don't send the keyboard and mouse.", $session.vnc.viewOnly)
        option("Share clipboard", "Both ways.", $session.vnc.clipboard.held(rules.noClipboard, at: false)).managed(rules.noClipboard)
        option("Allow unencrypted VNC over the internet", "Not recommended.", $session.vnc.allowPublic.held(rules.noPublicVnc, at: false))
            .managed(rules.noPublicVnc)
        if !session.vnc.live {
            option("Allow the old Mac login", "It can't check that it's really your Mac. Only for a Mac that is refused without it.", $session.vnc.allowOldLogin)
        }
    }

    @ViewBuilder private var rdpOptions: some View {
        pick("Network", "How fast the line is.", $session.rdp.network, Words.now.networks)
        option("Reconnect automatically", "If the connection drops.", $session.rdp.autoReconnect)
        line("Fixed size") {
            HStack(spacing: 8) {
                side("Width", $session.rdp.width)
                Text("×").foregroundStyle(Look.ink3)
                side("Height", $session.rdp.height)
            }
        }
        note("Width and height in pixels. Empty = automatic.")
        option("Resize with the window", "The remote desktop follows the size of the window.", $session.rdp.dynamicResolution)
        option("Share clipboard", nil, $session.rdp.clipboard.held(rules.noClipboard, at: false)).managed(rules.noClipboard)
        option("Play remote sound here", nil, $session.rdp.sound)
        option("Admin session", "Connects to the console of a server.", $session.rdp.admin)
        option("Only connect with a valid certificate", "PCs that signed their own are refused.", strict.held(rules.validRdpCertificate, at: true))
            .managed(rules.validRdpCertificate)
        option("Ignore certificate errors", "Not recommended.", $session.rdp.ignoreCert.held(rules.validRdpCertificate, at: false))
            .disabled(session.rdp.strictCert).managed(rules.validRdpCertificate)
        option("Allow PCs without Network Level Authentication", "Not recommended: such a PC gets your password before it has proved that it is the right one.", $session.rdp.allowNoNla.held(rules.validRdpCertificate, at: false))
            .managed(rules.validRdpCertificate)
        line("RD Gateway") { TextField("RD Gateway", text: $session.rdp.gateway, prompt: Text("gw.example.com")).keyboardType(.URL).exact().softField() }
    }

    @ViewBuilder private var sshOptions: some View {
        line("Jump host") { TextField("Jump host", text: $session.ssh.jumpHost, prompt: Text("me@bastion.example.com")).keyboardType(.URL).exact().softField() }
            .managed(rules.noLegacySsh && session.ssh.jumpHost.isEmpty)
        if rules.noLegacySsh, !session.ssh.jumpHost.isEmpty { note("\(Managed.blocked) Remove the jump host to connect.") }
        above("Port forwards, one per line") {
            TextField("Port forwards, one per line", text: $session.ssh.forwards, prompt: Text("L 8080:localhost:80\nR 9000:localhost:9000\nD 1080"), axis: .vertical)
                .lineLimit(3...8).exact().padding(.vertical, 8).softField()
        }
        above("tmux session") {
            TextField("tmux session", text: $session.ssh.tmuxSession, prompt: Text("main")).exact().softField()
        }
        above("Remote command") {
            TextField("Remote command", text: $session.ssh.remoteCommand, prompt: Text("Runs instead of a shell")).exact().softField()
                .disabled(!session.ssh.tmuxSession.trimmed.isEmpty)
        }
        option("Keepalives", "Notices dead links fast and keeps mobile connections open.", $session.ssh.keepalive)
        option("Reconnect automatically", "If the connection drops.", $session.ssh.autoReconnect)
        option("Compress traffic", "Good for slow or mobile links.", $session.ssh.compression)
        option("Allow old, weak algorithms (SHA-1)", "For old routers and switches.", $session.ssh.legacyAlgorithms.held(rules.noLegacySsh, at: false))
            .managed(rules.noLegacySsh)
        if session.isSaved {
            Button("Forget this computer's key") { model.forgetServer(session) }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
            Text("Only if you know why it changed, for example after a reinstall.").font(.footnote).foregroundStyle(Look.ink2)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    /// A valid certificate only, or whatever comes: never both.
    private var strict: Binding<Bool> {
        .init(get: { session.rdp.strictCert }, set: { on in
            session.rdp.strictCert = on
            if on { session.rdp.ignoreCert = false }
        })
    }

    private func pick(_ name: String, _ why: String, _ value: Binding<String>, _ choices: [Words.Choice]) -> some View {
        VStack(spacing: 4) {
            line(name) {
                choice(name, choices.first { $0.value == value.wrappedValue }?.label ?? value.wrappedValue) {
                    Picker(name, selection: value) { ForEach(choices, id: \.self) { Text($0.label).tag($0.value) } }
                }
            }
            note(why)
        }
    }

    /// Empty stands for 0, which is automatic.
    private func side(_ name: String, _ value: Binding<Int>) -> some View {
        TextField(name, text: .init(get: { value.wrappedValue == 0 ? "" : String(value.wrappedValue) },
                                    set: { value.wrappedValue = min(Int($0.filter(\.isNumber).prefix(5)) ?? 0, 8192) }),
                  prompt: Text("auto"))
            .keyboardType(.numberPad).softField().accessibilityLabel(name)
    }

    /// For names too long to stand beside their field.
    private func above(_ name: String, @ViewBuilder _ field: () -> some View) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(name).foregroundStyle(Look.ink2).accessibilityHidden(true)
            field()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
