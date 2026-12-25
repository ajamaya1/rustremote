import SwiftUI

@main
struct RustRemoteApp: App {
    @UIApplicationDelegateAdaptor private var guardian: Guardian

    var body: some Scene {
        WindowGroup {
            Root().environment(guardian.model).tint(Look.accentInk)
        }
    }
}

struct Root: View {
    @Environment(Model.self) private var model

    var body: some View {
        // Leaving this branch also closes every sheet in it.
        if model.isOpen { Home() } else { LockView() }
    }
}

/// Locks when the app leaves the screen, and covers it in the app switcher.
@MainActor
final class Guardian: NSObject, UIApplicationDelegate {
    let model = Model()
    private var cover: UIWindow?

    func application(_ app: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        let center = NotificationCenter.default
        center.addObserver(self, selector: #selector(leaves), name: UIScene.willDeactivateNotification, object: nil)
        center.addObserver(self, selector: #selector(hidden), name: UIScene.didEnterBackgroundNotification, object: nil)
        center.addObserver(self, selector: #selector(returns), name: UIScene.didActivateNotification, object: nil)
        center.addObserver(self, selector: #selector(windowAppears), name: UIWindow.didBecomeKeyNotification, object: nil)
        return true
    }

    /// A window of its own, so that it also covers sheets.
    @objc private func leaves(_ n: Notification) {
        guard model.isOpen, cover == nil, let scene = n.object as? UIWindowScene else { return }
        let w = UIWindow(windowScene: scene)
        w.windowLevel = .alert + 1
        w.rootViewController = UIHostingController(rootView: Cover())
        w.isHidden = false
        cover = w
    }

    @objc private func hidden() { model.lock() }

    @objc private func returns() {
        cover?.isHidden = true
        cover = nil
    }

    @objc private func windowAppears(_ n: Notification) {
        guard let w = n.object as? UIWindow, !(w.gestureRecognizers ?? []).contains(where: { $0 is TouchWatch }) else { return }
        w.addGestureRecognizer(TouchWatch { [model] in model.lastTouch = Date() })
    }
}

/// Notices touches for the automatic lock, and leaves them to everyone else.
private final class TouchWatch: UIGestureRecognizer {
    private let touched: () -> Void

    init(_ touched: @escaping () -> Void) {
        self.touched = touched
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesEnded = false
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        touched()
        state = .failed
    }
}

private struct Cover: View {
    var body: some View {
        ZStack {
            Look.solid.ignoresSafeArea()
            Image(systemName: "lock.fill").font(.system(size: 34)).foregroundStyle(Look.ink3)
        }
    }
}
