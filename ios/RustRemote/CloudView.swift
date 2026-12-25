import SwiftUI

extension Model {
    /// Of any kind of session; nil when it isn't open.
    func status(_ id: String) -> Connection.Status? { connections[id]?.state.status ?? cloud[id]?.status }

    func openCloud(_ s: Session) {
        cloud.connect(s)
        selection = s.id
    }
}

/// Microsoft's Windows 365 page, under a bar that always names the site.
struct CloudView: View {
    @Environment(Model.self) private var model
    let page: CloudPage
    let session: Session

    var body: some View {
        ZStack {
            Look.solid.ignoresSafeArea()
            if let view = page.view {
                WebArea(page: page, view: view).id(ObjectIdentifier(view))
                    .overlay(alignment: .top) { if page.status == .connecting { ProgressView().padding(.top, 60) } }
                if !page.popups.isEmpty { Color.black.opacity(0.25).ignoresSafeArea() }
                ForEach(page.popups) { SignInWindow(page: page, popup: $0) }
            } else {
                waiting
            }
        }
        .overlay(alignment: .bottom) {
            if let notice = page.notice {
                Button { page.dismissNotice() } label: {
                    Text(notice).font(.callout).foregroundStyle(Look.ink).multilineTextAlignment(.leading).padding(.horizontal, 16).padding(.vertical, 10)
                        .background(Look.solid, in: .rect(cornerRadius: 14)).shadow(color: .black.opacity(0.18), radius: 10, y: 3)
                }
                .buttonStyle(.plain).padding(16).transition(.opacity)
            }
        }
        .animation(.default, value: page.notice)
        .navigationTitle(session.title)
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(.visible, for: .navigationBar)
        .toolbar {
            ToolbarItem(placement: .principal) {
                VStack(spacing: 0) {
                    Text(session.title).font(.subheadline.weight(.semibold)).foregroundStyle(Look.ink).lineLimit(1)
                    if !page.host.isEmpty { Site(host: page.host) }
                }
            }
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button("Back", systemImage: "chevron.backward") { page.goBack() }.disabled(page.view == nil)
                Button("Load the page again", systemImage: "arrow.clockwise") { page.reload() }.disabled(page.view == nil)
                Menu("Session", systemImage: "ellipsis.circle") {
                    Button("My Cloud PCs", systemImage: "desktopcomputer") { page.goHome() }.disabled(page.view == nil)
                    Section(page.isPrivate ? "Private: you sign in each time" : "Stays signed in on this iPad") {
                        Button("Disconnect", systemImage: "stop.circle") { model.disconnect(session.id) }
                    }
                }
            }
        }
    }

    private var waiting: some View {
        VStack(spacing: 16) {
            if page.status == .closed {
                Text("Disconnected").font(.title3.weight(.semibold)).foregroundStyle(Look.ink)
                if let why = page.reason { Text(why).foregroundStyle(Look.ink2).multilineTextAlignment(.center).textSelection(.enabled) }
                HStack(spacing: 20) {
                    Button("Back") { model.disconnect(session.id) }.frame(minHeight: 44)
                    Button("Connect again") { model.connect(session) }.buttonStyle(MainButton())
                }
            } else {
                ProgressView()
                Text(page.isWaiting ? "Removing the earlier sign-in" : "Opening Windows 365").foregroundStyle(Look.ink2)
                Button("Cancel") { model.disconnect(session.id) }.frame(minHeight: 44)
            }
        }
        .frame(maxWidth: 420).padding(24)
    }
}

/// The end of a long name says whose site it is, so that is what stays.
private struct Site: View {
    let host: String
    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: "lock.fill").imageScale(.small)
            Text(host).lineLimit(1).truncationMode(.head)
        }
        .font(.caption).foregroundStyle(Look.ink2)
        .accessibilityElement(children: .ignore).accessibilityLabel("The site you are on: \(host)")
    }
}

private struct SignInWindow: View {
    let page: CloudPage
    let popup: CloudPage.Popup

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                if !popup.host.isEmpty { Site(host: popup.host) }
                Spacer(minLength: 12)
                Button("Close", systemImage: "xmark") { page.close(popup) }.labelStyle(.iconOnly).foregroundStyle(Look.ink2).frame(width: 44, height: 44)
            }
            .padding(.leading, 16)
            WebArea(page: page, view: popup.view)
        }
        .frame(maxWidth: popup.size.width, maxHeight: popup.size.height + 44)
        .background(Look.solid).clipShape(.rect(cornerRadius: 14)).shadow(color: .black.opacity(0.25), radius: 24, y: 8)
        .padding(12)
    }
}

/// A Windows 365 session in the editor: no address and no password.
struct CloudFields: View {
    @Environment(Model.self) private var model
    @Binding var session: Session
    @State private var kept = CloudPages.Kept()

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            quiet("Opens Microsoft's Windows 365 page. You sign in there with your work account, as in Windows App.")
            Toggle(isOn: $session.cloud.staySignedIn) {
                Text("Stay signed in on this iPad").foregroundStyle(Look.ink)
                quiet(session.cloud.staySignedIn ? "Kept by iPadOS for this app, outside the encrypted vault." : "Off: you sign in each time, and nothing is kept on this iPad.")
            }
            .tint(Look.accent).disabled(!kept.mayKeep)
            quiet("Passkeys, security keys, microphone, camera and file transfer don't work here. Use Microsoft's Windows App for those.")
            if kept.kept, !kept.wiping {
                Button("Forget the sign-in") {
                    model.cloud.forget(session)
                    kept = CloudPages.kept(session)
                    model.message = "The saved sign-in is being removed."
                }
                .frame(minHeight: 44)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onAppear { kept = CloudPages.kept(session) }
    }

    private func quiet(_ text: String) -> some View { Text(text).font(.footnote).foregroundStyle(Look.ink2) }
}
