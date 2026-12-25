import PhotosUI
import RustRemoteCore
import SwiftUI
import WebKit

/// The open Windows 365 sessions, and the removal of sign-ins that must go.
@MainActor
@Observable
final class CloudPages {
    private var open: [String: CloudPage] = [:]
    @ObservationIgnored private var wiping: Task<Void, Never>?

    subscript(id: String) -> CloudPage? { open[id] }
    var ids: [String] { Array(open.keys) }

    func connect(_ s: Session) {
        disconnect(s.id)
        open[s.id] = CloudPage(s, self)
    }

    func disconnect(_ id: String) { open.removeValue(forKey: id)?.close() }

    private struct Store: Decodable { var key: String; var store: UUID }
    private var left: [Store] { (try? Core.decode([Store].self, Core.take(rr_cloud_to_wipe()))) ?? [] }

    /// Removes the sign-ins of deleted sessions, and those the user wants
    /// forgotten. WebKit refuses while a page is still closing: so again every
    /// second. What is left after two minutes goes at the next start.
    func wipe() {
        guard wiping == nil, !left.isEmpty else { return }
        wiping = Task {
            for _ in 0..<120 {
                for s in left where !open.values.contains(where: { $0.key == s.key }) {
                    guard (try? await WKWebsiteDataStore.remove(forIdentifier: s.store)) != nil else { continue }
                    _ = try? Core.take(Core.with(s.key) { rr_cloud_wiped($0) })
                }
                if left.isEmpty { break }
                try? await Task.sleep(for: .seconds(1))
            }
            wiping = nil
        }
    }

    struct Kept: Decodable { var kept = false; var wiping = false; var mayKeep = true }
    static func kept(_ s: Session) -> Kept {
        (try? Core.decode(Kept.self, Core.take(Core.with(s.id) { rr_cloud_state($0) }))) ?? Kept()
    }

    func forget(_ s: Session) {
        _ = try? Core.take(Core.with(s.id) { rr_cloud_forget($0) })
        wipe()
    }
}

/// One Windows 365 session: Microsoft's web client in Apple's web view. The
/// rules are the core's (src/cloud.rs), the same as on the desktop. Signing in
/// is Microsoft's own page; the app never sees the password.
@MainActor
@Observable
final class CloudPage: NSObject {
    /// A small window a page opened to sign in.
    @MainActor
    @Observable
    final class Popup: Identifiable {
        let view: WebView
        let size: CGSize
        fileprivate(set) var host = ""
        init(_ view: WebView, _ size: CGSize) { (self.view, self.size) = (view, size) }
    }

    let session: Session
    private(set) var status = Connection.Status.connecting
    private(set) var reason: String?
    /// An earlier sign-in is still being removed.
    private(set) var isWaiting = false
    private(set) var isPrivate = true
    /// The site on screen, so that nobody types a password into the wrong one.
    private(set) var host = ""
    /// Something the page couldn't do, shown for a moment.
    private(set) var notice: String?
    private(set) var view: WebView?
    private(set) var popups: [Popup] = []
    /// The core's name for the kept sign-in in use.
    @ObservationIgnored fileprivate private(set) var key: String?
    @ObservationIgnored private var home = ""
    @ObservationIgnored private weak var pages: CloudPages?

    init(_ session: Session, _ pages: CloudPages) {
        (self.session, self.pages) = (session, pages)
        super.init()
        start()
    }

    private func start() {
        struct Opened: Decodable { var home: String; var `private`: Bool; var store: UUID; var key: String; var wiping: Bool }
        guard status != .closed else { return }
        let o: Opened
        do {
            o = try Core.decode(Opened.self, Core.take(Core.with(session.json) { rr_cloud_open($0) }))
        } catch {
            return stop(error.shown)
        }
        pages?.wipe()
        isWaiting = o.wiping
        if o.wiping {
            Task {
                try? await Task.sleep(for: .seconds(1))
                start()
            }
            return
        }
        (isPrivate, home) = (o.private, o.home)
        key = o.private ? nil : o.key
        let c = WKWebViewConfiguration()
        c.websiteDataStore = o.private ? .nonPersistent() : WKWebsiteDataStore(forIdentifier: o.store)
        // Microsoft turns tablets and phones away; this asks for the page a Mac gets.
        c.defaultWebpagePreferences.preferredContentMode = .desktop
        // The Cloud PC stays connected behind another session or the lock screen.
        c.preferences.inactiveSchedulingPolicy = .none
        c.allowsInlineMediaPlayback = true
        c.mediaTypesRequiringUserActionForPlayback = []
        c.allowsAirPlayForMediaPlayback = false
        c.allowsPictureInPictureMediaPlayback = false
        // The share sheet has "Save to Files", and WebKit asks nobody before showing it.
        c.userContentController.addUserScript(WKUserScript(source: "delete Navigator.prototype.share; delete Navigator.prototype.canShare", injectionTime: .atDocumentStart, forMainFrameOnly: false))
        view = WebView(c, self)
        goHome()
    }

    func goHome() {
        guard let url = URL(string: home) else { return }
        view?.load(URLRequest(url: url))
    }

    func goBack() { view?.goBack() }
    func reload() { if view?.url == nil { goHome() } else { view?.reload() } }

    func close() { stop(nil) }

    private func stop(_ why: String?) {
        guard status != .closed else { return }
        (status, reason) = (.closed, why)
        popups.forEach { $0.view.end() }
        view?.end()
        (view, popups, key) = (nil, [], nil)
    }

    func close(_ p: Popup) {
        p.view.end()
        popups.removeAll { $0 === p }
    }

    func say(_ text: String) {
        notice = text
        UIAccessibility.post(notification: .announcement, argument: text)
        Task {
            try? await Task.sleep(for: .seconds(8))
            if notice == text { notice = nil }
        }
    }

    func dismissNotice() { notice = nil }

    fileprivate func refuse(_ what: Int) { say(String(decoding: Core.bytes(rr_cloud_refusal(Int32(what))), as: UTF8.self)) }

    /// The core's yes or no. A no is shown.
    private func permits(_ ask: () -> RrReply) -> Bool {
        guard status != .closed else { return false }
        do { try Core.take(ask()) } catch {
            error.shown.map(say)
            return false
        }
        return true
    }

    private static func site(_ v: WKWebView) -> String {
        String(decoding: Core.bytes(Core.with(v.url?.absoluteString ?? "") { rr_cloud_host($0) }), as: UTF8.self)
    }
}

extension CloudPage: WKNavigationDelegate {
    func webView(_ v: WKWebView, decidePolicyFor action: WKNavigationAction, decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy) -> Void) {
        // No frame: a new window, which is asked about further down.
        let isMain = action.targetFrame?.isMainFrame ?? false
        let ok = permits { Core.with(action.request.url?.absoluteString ?? "") { rr_cloud_may_open($0, isMain, action.shouldPerformDownload) } }
        decisionHandler(ok ? .allow : .cancel)
    }

    func webView(_ v: WKWebView, decidePolicyFor answer: WKNavigationResponse, decisionHandler: @escaping @MainActor @Sendable (WKNavigationResponsePolicy) -> Void) {
        let how = (answer.response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition") ?? ""
        decisionHandler(permits { Core.with(how) { rr_cloud_may_show(answer.canShowMIMEType, $0) } } ? .allow : .cancel)
    }

    /// Only now is this the page on screen, not one still being asked for.
    func webView(_ v: WKWebView, didCommit _: WKNavigation!) {
        if v === view {
            (notice, host) = (nil, Self.site(v))
        } else {
            popups.first { $0.view === v }?.host = Self.site(v)
        }
    }

    func webView(_ v: WKWebView, didFinish _: WKNavigation!) {
        if v === view, status == .connecting { status = .connected }
    }

    func webView(_ v: WKWebView, didFailProvisionalNavigation _: WKNavigation!, withError error: any Error) { failed(v, error) }
    func webView(_ v: WKWebView, didFail _: WKNavigation!, withError error: any Error) { failed(v, error) }

    private func failed(_ v: WKWebView, _ error: any Error) {
        let e = error as NSError
        // Stopped by us or by the next page (cancelled; "frame load interrupted").
        if (e.domain, e.code) == (NSURLErrorDomain, NSURLErrorCancelled) || (e.domain, e.code) == ("WebKitErrorDomain", 102) { return }
        let why = "The page did not load: \(e.localizedDescription)"
        // Nothing to go back to: the whole session failed.
        if v === view, status == .connecting { stop(why) } else { say(why) }
    }

    /// iPadOS also ends pages in the background when it needs the memory. The
    /// sign-in is kept elsewhere and survives this.
    func webViewWebContentProcessDidTerminate(_ v: WKWebView) { v.reload() }
}

extension CloudPage: WKUIDelegate {
    func webView(_ v: WKWebView, createWebViewWith c: WKWebViewConfiguration, for action: WKNavigationAction, windowFeatures f: WKWindowFeatures) -> WKWebView? {
        guard status != .closed else { return nil }
        let url = action.request.url?.absoluteString ?? ""
        do {
            let body = try Core.take(Core.with(url.isEmpty ? "about:blank" : url) { rr_cloud_window($0, f.width != nil || f.height != nil) })
            guard try Core.decode(Bool.self, body) else {
                v.load(action.request)
                return nil
            }
        } catch {
            error.shown.map(say)
            return nil
        }
        func side(_ n: NSNumber?, _ most: Double) -> Double { min(max(n?.doubleValue ?? 600, 300), most) }
        let p = Popup(WebView(c, self), CGSize(width: side(f.width, 1000), height: side(f.height, 800)))
        popups.append(p)
        return p.view
    }

    func webViewDidClose(_ v: WKWebView) { popups.first { $0.view === v }.map(close) }

    func webView(_ v: WKWebView, decideMediaCapturePermissionsFor _: WKSecurityOrigin, initiatedBy _: WKFrameInfo, type _: WKMediaCaptureType) async -> WKPermissionDecision {
        refuse(RR_USES_CAMERA)
        return .deny
    }

    /// Before iPadOS 27 there is no question: the app has no reason for asking
    /// in its Info.plist, so iPadOS says no by itself.
    @available(iOS 27.0, *)
    func webView(_ v: WKWebView, requestGeolocationPermissionFor _: WKSecurityOrigin, initiatedBy _: WKFrameInfo) async -> WKPermissionDecision {
        refuse(RR_USES_LOCATION)
        return .deny
    }

    func webView(_ v: WKWebView, requestDeviceOrientationAndMotionPermissionFor _: WKSecurityOrigin, initiatedByFrame _: WKFrameInfo, decisionHandler: @escaping @MainActor @Sendable (WKPermissionDecision) -> Void) {
        decisionHandler(.deny)
    }

    @available(iOS 18.4, *)
    func webView(_ v: WKWebView, runOpenPanelWith _: WKOpenPanelParameters, initiatedByFrame _: WKFrameInfo, completionHandler: @escaping @MainActor @Sendable ([URL]?) -> Void) {
        refuse(RR_USES_FILES)
        completionHandler(nil)
    }

    /// No menu with "Share" or "Save" on a long press: the Cloud PC has its own.
    func webView(_ v: WKWebView, contextMenuConfigurationFor _: WKContextMenuElementInfo) async -> UIContextMenuConfiguration? { nil }
}

final class WebView: WKWebView {
    fileprivate init(_ c: WKWebViewConfiguration, _ page: CloudPage) {
        super.init(frame: CGRect(x: 0, y: 0, width: 1024, height: 768), configuration: c)
        navigationDelegate = page
        uiDelegate = page
        allowsLinkPreview = false
        scrollView.bounces = false
        scrollView.contentInsetAdjustmentBehavior = .never
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used from a storyboard") }

    /// iPadOS closes the app's window with Command+W, which ends the app and
    /// every session in it. In a web page that key is pressed out of habit.
    override var keyCommands: [UIKeyCommand]? {
        let close = UIKeyCommand(input: "w", modifierFlags: .command, action: #selector(stayOpen))
        close.wantsPriorityOverSystemBehavior = true
        return (super.keyCommands ?? []) + [close]
    }

    @objc private func stayOpen() {}

    fileprivate func end() {
        (navigationDelegate, uiDelegate) = (nil, nil)
        stopLoading()
        removeFromSuperview()
    }
}

/// Puts a page on the screen. The page outlives it: behind the lock screen or
/// another session it carries on, out of reach of the keyboard.
struct WebArea: UIViewControllerRepresentable {
    let page: CloudPage
    let view: WebView

    func makeUIViewController(context: Context) -> Host { Host(page, view) }
    func updateUIViewController(_ host: Host, context: Context) {}

    final class Host: UIViewController {
        private let page: CloudPage
        private let web: WebView

        init(_ page: CloudPage, _ web: WebView) {
            (self.page, self.web) = (page, web)
            super.init(nibName: nil, bundle: nil)
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used from a storyboard") }

        override func viewWillAppear(_ animated: Bool) {
            super.viewWillAppear(animated)
            web.frame = view.bounds
            web.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            view.addSubview(web)
        }

        /// A real keyboard types into the page at once.
        override func viewDidAppear(_ animated: Bool) {
            super.viewDidAppear(animated)
            web.becomeFirstResponder()
        }

        override func viewWillDisappear(_ animated: Bool) {
            super.viewWillDisappear(animated)
            web.endEditing(true)
        }

        /// WebKit shows its choice of files or photos (before iPadOS 18.4, which
        /// asks) from here. Told that they were cancelled, the page goes on.
        override func present(_ vc: UIViewController, animated: Bool, completion: (() -> Void)? = nil) {
            switch vc {
            case let p as UIDocumentPickerViewController:
                page.refuse(RR_USES_FILES)
                p.delegate?.documentPickerWasCancelled?(p)
            case let p as UIImagePickerController:
                page.refuse(RR_USES_FILES)
                p.delegate?.imagePickerControllerDidCancel?(p)
            case let p as PHPickerViewController:
                page.refuse(RR_USES_FILES)
                p.delegate?.picker(p, didFinishPicking: [])
            default:
                super.present(vc, animated: animated, completion: completion)
            }
        }
    }
}

/// Counts everything done in the app as "in use" for the automatic lock, also
/// typing and pointing, which no touch comes with.
final class WatchedWindow: UIWindow {
    var used: (() -> Void)?

    override func sendEvent(_ event: UIEvent) {
        used?()
        super.sendEvent(event)
    }

    /// Command+W: see AppDelegate.
    @available(iOS 26, *)
    override func performClose(_ sender: Any?) {}
}
