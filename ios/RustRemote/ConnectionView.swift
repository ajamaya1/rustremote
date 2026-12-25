import SessionView
import SwiftUI

/// The other computer's screen, under a slim bar with its name.
struct ConnectionView: View {
    @Environment(Model.self) private var model
    let connection: Connection
    let session: Session

    private var state: Connection.State { connection.state }

    var body: some View {
        ZStack {
            Color(SessionStyle.page).ignoresSafeArea()
            if state.pictures > 0, state.status != .closed {
                PictureSession(controller: connection.controller, picture: connection.picture, bar: state.viewOnly ? nil : .mac(Self.combinations))
                    .overlay(alignment: .top) { if state.status == .reconnecting { pill("Connection lost. Reconnecting") } }
            } else {
                waiting
            }
        }
        .navigationTitle(session.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .topBarTrailing) {
                Menu("Session", systemImage: "ellipsis.circle") {
                    if state.status == .connected, !state.viewOnly {
                        Button("Paste", systemImage: "doc.on.clipboard") {
                            if let text = UIPasteboard.general.string { connection.controller.paste(text) }
                        }
                    }
                    Section(details) {
                        Button("Disconnect", systemImage: "stop.circle") { model.disconnect(session.id) }
                    }
                }
            }
        }
    }

    private var details: String {
        [state.name, state.liveMissing == nil ? nil : "Live video is not on \(Device.name) yet"].compactMap(\.self).filter { !$0.isEmpty }.joined(separator: "\n")
    }

    @ViewBuilder private var waiting: some View {
        VStack(spacing: 16) {
            if state.status == .closed {
                Text("Disconnected").font(.title3.weight(.semibold)).foregroundStyle(Look.ink)
                if let why = state.reason { Text(why).foregroundStyle(Look.ink2).multilineTextAlignment(.center).textSelection(.enabled) }
                HStack(spacing: 20) {
                    Button("Back") { model.disconnect(session.id) }.frame(minHeight: 44)
                    Button("Connect again") { model.connect(session) }.buttonStyle(MainButton())
                }
            } else {
                ProgressView()
                Text(state.status == .connected ? "Waiting for the picture" : Optional(state.status).words).foregroundStyle(Look.ink2)
                Button("Cancel") { model.disconnect(session.id) }.frame(minHeight: 44)
            }
        }
        .frame(maxWidth: 420).padding(24)
    }

    private func pill(_ text: String) -> some View {
        Text(text).font(.callout).foregroundStyle(Look.ink).padding(.horizontal, 14).padding(.vertical, 8)
            .background(Look.solid, in: .capsule).padding(.top, 12)
    }

    static let combinations: [KeyCombination] = [
        .init("Spotlight", [.leftCommand, .space]),
        .init("Switch app", [.leftCommand, .tab]),
        .init("Close window", [.leftCommand, HIDKey(0x1A)]),
        .init("Force quit", [.leftCommand, .leftOption, .escape]),
        .init("Mission Control", [.leftControl, .up]),
        .init("Lock screen", [.leftCommand, .leftControl, HIDKey(0x14)]),
    ]
}
