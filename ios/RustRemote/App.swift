import SessionView
import SwiftUI

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    /// Command+W would close the app's window, which ends the app and every
    /// session in it. People press it out of habit, for a page or a remote window.
    override func buildMenu(with builder: UIMenuBuilder) {
        super.buildMenu(with: builder)
        if builder.system == .main { builder.remove(menu: .close) }
    }

    func application(_ app: UIApplication, configurationForConnecting session: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let c = UISceneConfiguration(name: nil, sessionRole: session.role)
        c.delegateClass = Scene.self
        return c
    }
}

/// The app's one window. Locks when it leaves the screen, and is covered in the
/// app switcher.
final class Scene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private let model = Model()
    private var cover: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let w = WatchedWindow(windowScene: scene)
        w.used = { [model] in model.lastTouch = Date() }
        // Not SwiftUI's own root: only this one lets a session capture the mouse.
        w.rootViewController = SessionHostingController(rootView: Root().environment(model).tint(Look.accentInk))
        w.addGestureRecognizer(TouchWatch { [model] in model.lastTouch = Date() })
        w.makeKeyAndVisible()
        window = w
    }

    /// A window of its own, so that it also covers sheets.
    func sceneWillResignActive(_ scene: UIScene) {
        guard model.isOpen || model.showsCode, cover == nil, let scene = scene as? UIWindowScene else { return }
        let w = UIWindow(windowScene: scene)
        w.windowLevel = .alert + 1
        w.rootViewController = UIHostingController(rootView: Cover())
        w.isHidden = false
        cover = w
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        model.lock()
        model.tailscale.hide(isNeeded: !model.connections.isEmpty)
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        cover?.isHidden = true
        cover = nil
        model.isActive = true
        model.tailscale.show()
    }
}

struct Root: View {
    @Environment(Model.self) private var model

    var body: some View {
        // Leaving this branch also closes every sheet in it.
        if model.isOpen { Home() } else { LockView() }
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
