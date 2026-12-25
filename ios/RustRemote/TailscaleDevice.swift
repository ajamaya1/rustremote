import AuthenticationServices
import Network
import RustRemoteCore
import TailscaleNode
import UIKit
import os

/// The app's own small device in the user's Tailscale network (ios/Tailscale).
/// It is there from signing in until signing out, and runs while the app is in
/// front or a connection is open.
@MainActor
@Observable
final class TailscaleDevice: NSObject {
    enum Link { case none, connecting, on, signInAgain, approval }
    /// What the device says, see Core/tailnode.h.
    private struct Said: Decodable {
        var seq: UInt64
        var state: String
        var url: String
        var problem: String
        var name: String
    }

    private(set) var link = Link.none
    private(set) var problem: String?
    private(set) var computers: [Tailnet.Computer] = []
    /// What this iPad is called in the user's Tailscale account.
    private(set) var name = ""
    /// Between the tap and the end of signing in, or while signing out.
    private(set) var isBusy = false

    @ObservationIgnored var changed: () -> Void = {}
    /// Good news, and bad.
    @ObservationIgnored var tell: (String) -> Void = { _ in }
    @ObservationIgnored var warn: (String) -> Void = { _ in }

    @ObservationIgnored private var isRunning = false
    @ObservationIgnored private var isInFront = false
    @ObservationIgnored private var isSigningIn = false
    @ObservationIgnored private var page: ASWebAuthenticationSession?
    /// Where to sign in, while the device waits for that.
    @ObservationIgnored private var url = ""
    /// Goes up with every start and stop, so that old news is dropped.
    @ObservationIgnored private var round = 0
    @ObservationIgnored private var paths: NWPathMonitor?
    @ObservationIgnored private var time = UIBackgroundTaskIdentifier.invalid

    /// Starting, stopping and the like wait a moment, and must stay in order.
    private nonisolated static let queue = DispatchQueue(label: "tailscale", qos: .userInitiated)
    private nonisolated static let folder = URL.applicationSupportDirectory.appending(path: "Tailscale")
    /// There once somebody has signed in: otherwise the folder is a leftover.
    private nonisolated static let mark = folder.appending(path: "signed-in")
    private static let ownName = Device.appName.lowercased().filter { $0.isASCII && ($0.isLetter || $0.isNumber) } + "-ipad"

    override init() {
        super.init()
        if FileManager.default.fileExists(atPath: Self.mark.path) { link = .connecting } else { Self.wipe() }
    }

    // MARK: Coming and going

    func show() {
        isInFront = true
        if isRunning { wake() } else if link != .none { start() }
    }

    /// iPadOS lets an app run on for a moment only. With open connections the
    /// device stays, so that they are still there after a quick look elsewhere.
    func hide(isNeeded: Bool) {
        isInFront = false
        if isRunning, !isNeeded, !isSigningIn { stop() }
    }

    /// Nothing to ask, news comes by itself; but look at the network afresh.
    func wake() {
        guard isRunning else { return }
        let way = Self.way.withLock { $0 }
        Self.queue.async { lc_node_wake(way) }
    }

    private func start() {
        guard !isRunning else { return }
        isRunning = true
        round += 1
        let (round, name, control) = (round, Self.ownName, Self.control)
        if link != .signInAgain, link != .approval { link = link == .none ? .none : .connecting }
        problem = nil
        Self.queue.async {
            Self.prepare()
            let isStarted = lc_node_start(Self.folder.path, name, control) == LC_NODE_DONE
            if isStarted {
                var node = RrNode(dial: lc_node_dial, udp: lc_node_udp, udp_end: lc_node_udp_end, rtt: lc_node_rtt)
                rr_tailnet_through(&node, !control.isEmpty)
            }
            Task { @MainActor in
                guard self.round == round else { return }
                if isStarted { self.listen() } else { self.failed() }
            }
        }
        let paths = NWPathMonitor()
        paths.pathUpdateHandler = { [weak self] path in
            // Not Tailscale's own app, or another VPN on top.
            let way = path.availableInterfaces.first { $0.type != .other && $0.type != .loopback }?.name ?? ""
            let isNew = Self.way.withLock { old in
                defer { old = way }
                return old != way
            }
            if isNew { Task { @MainActor in self?.wake() } }
        }
        paths.start(queue: Self.queue)
        self.paths = paths
    }

    private nonisolated static let way = OSAllocatedUnfairLock(initialState: "")

    private func stop(then: @escaping @Sendable () -> Void = {}) {
        isRunning = false
        round += 1
        paths?.cancel()
        paths = nil
        // It has to be closed before iPadOS stops the app.
        let task = UIApplication.shared.beginBackgroundTask()
        Self.queue.async {
            rr_tailnet_through(nil, false)
            lc_node_stop()
            then()
            Task { @MainActor in UIApplication.shared.endBackgroundTask(task) }
        }
    }

    private func failed() {
        stop()
        problem = "Tailscale couldn't start."
        if isSigningIn { endSignIn(warning: problem) } else { changed() }
    }

    /// Its folder: for this app alone, encrypted with the passcode, and not in
    /// backups, since it holds this device's private key.
    private nonisolated static func prepare() {
        let files = FileManager.default
        try? files.createDirectory(at: folder, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        // Not "complete": it may have to save something just after the iPad locks.
        try? files.setAttributes([.protectionKey: FileProtectionType.completeUnlessOpen], ofItemAtPath: folder.path)
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        var folder = folder
        try? folder.setResourceValues(values)
    }

    private nonisolated static func wipe() { try? FileManager.default.removeItem(at: folder) }

    /// The simulator's tests use a made-up Tailscale on the same Mac.
    private static var control: String {
        #if targetEnvironment(simulator)
        ProcessInfo.processInfo.environment["TAILSCALE_STAND_IN"] ?? ""
        #else
        ""
        #endif
    }

    // MARK: News

    private func listen() {
        let round = round
        Thread.detachNewThread { [weak self] in
            var seen: UInt64 = 0
            while let text = lc_node_wait(seen, 60_000) {
                let data = Data(bytes: text, count: strlen(text))
                lc_node_free(text)
                guard let said = try? JSONDecoder().decode(Said.self, from: data) else { return }
                if said.seq > seen {
                    seen = said.seq
                    let list = data.withUnsafeBytes { rr_tailnet_list(RrStr(data: $0.bindMemory(to: UInt8.self).baseAddress, len: $0.count)) }
                    let computers = (try? Core.decode([Tailnet.Computer].self, Core.take(list))) ?? []
                    let isDone = DispatchQueue.main.sync {
                        MainActor.assumeIsolated {
                            guard let self, self.round == round else { return true }
                            self.heard(said, computers)
                            return false
                        }
                    }
                    if isDone { return }
                }
                if said.state == "Off" { return }
            }
        }
    }

    private func heard(_ s: Said, _ computers: [Tailnet.Computer]) {
        if !s.name.isEmpty { name = s.name }
        url = s.url
        problem = switch s.problem {
        case "": nil
        case "offline": "Can't reach Tailscale. Check your internet connection."
        case "locked": "Your Tailscale network is locked. Someone who manages it has to let this iPad in."
        case "logs": "Your Tailscale network only takes apps that send it activity logs. \(Device.appName) doesn't."
        case "expired": link == .none ? nil : "Tailscale asks you to sign in again."
        default: "Tailscale has a problem."
        }
        switch s.state {
        case "Running":
            // While it is offline it keeps what it knew.
            (link, self.computers) = (.on, computers)
            if isSigningIn, s.problem.isEmpty { signedIn("Signed in to Tailscale") }
        case "NeedsMachineAuth":
            (link, self.computers) = (.approval, [])
            if isSigningIn { signedIn("Signed in. Now someone who manages your Tailscale network has to approve this iPad.") }
        case "NeedsLogin":
            if link != .none {
                (link, self.computers) = (.signInAgain, [])
                if problem == nil { problem = "Tailscale asks you to sign in again." }
            }
            if isSigningIn, page == nil, !url.isEmpty { open(url) }
        default:
            if link == .on { link = .connecting }
        }
        if isSigningIn, ["offline", "logs", "locked"].contains(s.problem), page == nil || s.problem != "offline" { endSignIn(warning: problem) }
        changed()
    }

    // MARK: Signing in and out

    func signIn() {
        guard !isBusy else { return }
        (isBusy, isSigningIn) = (true, true)
        // Time to look something up in another app, such as a code.
        time = UIApplication.shared.beginBackgroundTask { [weak self] in self?.endTime() }
        if !isRunning { start() } else if !url.isEmpty { open(url) } else { Self.queue.async { _ = lc_node_sign_in() } }
        changed()
    }

    /// Tailscale's page in the system's own sheet: this app can't see what is
    /// typed there, and saved passwords and passkeys work.
    private func open(_ url: String) {
        guard let url = URL(string: url), let host = url.host()?.lowercased(),
              url.scheme == "https" && (host == "tailscale.com" || host.hasSuffix(".tailscale.com")) || !Self.control.isEmpty
        else { return endSignIn(warning: "Tailscale sent a page that isn't its own, so it wasn't opened.") }
        // Nothing comes back from the page: the device hears of it by itself.
        let page = ASWebAuthenticationSession(url: url, callbackURLScheme: nil) { [weak self] _, _ in
            Task { @MainActor in await self?.closed() }
        }
        page.presentationContextProvider = self
        self.page = page
        if !page.start() { endSignIn(warning: "The page to sign in couldn't be shown.") }
    }

    /// Somebody closed the sheet: to cancel, or because the page said it is done
    /// a moment before the device heard so.
    private func closed() async {
        guard isSigningIn, page != nil else { return }
        let round = round
        try? await Task.sleep(for: .seconds(4))
        if isSigningIn, self.round == round { endSignIn(warning: nil) }
    }

    private func signedIn(_ news: String) {
        FileManager.default.createFile(atPath: Self.mark.path, contents: Data())
        finish()
        tell(news)
        if !isInFront { show() }
    }

    private func finish() {
        (isBusy, isSigningIn) = (false, false)
        let page = page
        self.page = nil
        page?.cancel()
        endTime()
    }

    private func endTime() {
        UIApplication.shared.endBackgroundTask(time)
        time = .invalid
    }

    /// Without success. A first time leaves nothing behind.
    private func endSignIn(warning: String?) {
        finish()
        if link == .none || !FileManager.default.fileExists(atPath: Self.mark.path) { forget() }
        if let warning { warn(warning) }
        changed()
    }

    private func forget() {
        (link, problem, computers, name) = (.none, nil, [], "")
        stop { Self.wipe() }
    }

    func signOut() {
        guard !isBusy else { return }
        isBusy = true
        let name = name.isEmpty ? Self.ownName : name
        Self.queue.async {
            let isTold = lc_node_sign_out(8000) == LC_NODE_DONE
            Task { @MainActor in
                self.isBusy = false
                self.forget()
                if !isTold { self.warn("You are signed out on this iPad, but Tailscale couldn't be told. To finish, remove “\(name)” from the machines in your Tailscale account.") }
                self.changed()
            }
        }
    }
}

extension TailscaleDevice: ASWebAuthenticationPresentationContextProviding {
    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.lazy.compactMap(\.keyWindow).first ?? ASPresentationAnchor()
    }
}
