#if canImport(UIKit)
import SwiftUI
import UIKit

/// A remote screen with its key bar, for SwiftUI. Give it the whole space under the
/// app's own toolbar; it looks after the keyboard and the bottom edge itself.
public struct PictureSession: View {
    let controller: SessionController
    let picture: SessionPicture
    let bar: KeyBarLayout?

    /// Leave out `bar` for no key bar, for example while a real keyboard is connected.
    public init(controller: SessionController, picture: SessionPicture, bar: KeyBarLayout? = .mac()) {
        self.controller = controller
        self.picture = picture
        self.bar = bar
    }

    public var body: some View {
        SessionHost(controller: controller, bar: bar) { PictureView(controller: controller, picture: picture) }
            .ignoresSafeArea(.keyboard)
            .ignoresSafeArea(.container, edges: .bottom)
            .id(ObjectIdentifier(picture))
    }
}

/// A terminal with its key bar, for SwiftUI.
public struct TerminalSession: View {
    let controller: SessionController
    let terminal: TerminalScreen
    let bar: KeyBarLayout?

    public init(controller: SessionController, terminal: TerminalScreen, bar: KeyBarLayout? = .terminal()) {
        self.controller = controller
        self.terminal = terminal
        self.bar = bar
    }

    public var body: some View {
        SessionHost(controller: controller, bar: bar) { TerminalView(controller: controller, terminal: terminal) }
            .ignoresSafeArea(.keyboard)
            .ignoresSafeArea(.container, edges: .bottom)
            .id(ObjectIdentifier(terminal))
    }
}

private struct SessionHost: UIViewControllerRepresentable {
    let controller: SessionController
    let bar: KeyBarLayout?
    let make: @MainActor () -> KeyInputView

    func makeUIViewController(context: Context) -> SessionViewController {
        SessionViewController(content: make(), bar: bar)
    }

    func updateUIViewController(_ vc: SessionViewController, context: Context) { vc.bar = bar }
}

/// The same for UIKit: a session view above its key bar, above the keyboard.
@MainActor
public final class SessionViewController: UIViewController {
    public let content: KeyInputView
    public var bar: KeyBarLayout? { didSet { if bar != oldValue { updateBar() } } }

    private var controller: SessionController { content.controller }
    private let host = UIHostingController(rootView: AnyView(EmptyView()))
    private let floor = UIView()
    private var lockWatch: NSObjectProtocol?
    private var isWatching = false

    /// `content` is a `PictureView` or a `TerminalView`.
    public init(content: KeyInputView, bar: KeyBarLayout?) {
        self.content = content
        self.bar = bar
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used from a storyboard") }

    public override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = SessionStyle.page
        floor.backgroundColor = SessionStyle.solid
        host.sizingOptions = .intrinsicContentSize
        host.safeAreaRegions = []
        host.view.backgroundColor = .clear
        addChild(host)
        for v in [floor, content, host.view!] {
            v.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(v)
        }
        host.didMove(toParent: self)
        host.view.setContentCompressionResistancePriority(.required, for: .vertical)
        host.view.setContentHuggingPriority(.required, for: .vertical)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: view.topAnchor),
            content.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            content.bottomAnchor.constraint(equalTo: host.view.topAnchor),
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            floor.topAnchor.constraint(equalTo: host.view.topAnchor),
            floor.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            floor.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            floor.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
        updateBar()
        lockWatch = NotificationCenter.default.addObserver(
            forName: UIPointerLockState.didChangeNotification, object: nil, queue: .main
        ) { [weak self] _ in MainActor.assumeIsolated { self?.checkCapture() } }
        watchSettings()
    }

    private func updateBar() {
        guard isViewLoaded else { return }
        host.rootView = bar.map { AnyView(KeyBar(controller: controller, layout: $0)) }
            ?? AnyView(Color.clear.frame(height: 0))
    }

    public override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let room = view.bounds.height - view.safeAreaInsets.bottom - host.view.frame.height
        (content as? PictureView)?.fitArea = CGSize(width: view.bounds.width, height: max(room, 1))
    }

    /// Passes changes made by the key bar or the app on to the view.
    private func watchSettings() {
        withObservationTracking {
            _ = (controller.showsKeyboard, controller.pointerMode, controller.isSuspended, controller.isAsking)
            _ = (controller.wantsPointerCapture, controller.terminalTextSize)
        } onChange: { [weak self] in
            DispatchQueue.main.async {
                guard let self else { return }
                self.content.settingsChanged()
                self.setNeedsUpdateOfPrefersPointerLocked()
                self.checkCapture()
                self.watchSettings()
            }
        }
    }

    // MARK: Capturing a mouse

    public override var prefersPointerLocked: Bool {
        controller.wantsPointerCapture && !controller.isSuspended && content is PictureView
    }

    public override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        setNeedsUpdateOfPrefersPointerLocked()
        checkCapture()
    }

    public override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        controller.releaseEverything()
        (content as? PictureView)?.captureChanged(false)
    }

    private func checkCapture() {
        let locked = view.window?.windowScene?.pointerLockState?.isLocked ?? false
        (content as? PictureView)?.captureChanged(locked && prefersPointerLocked)
    }
}

/// Use this as the window's root for mouse capture to work. SwiftUI's own root doesn't
/// ask the views inside it whether they want the mouse.
@MainActor
public final class SessionHostingController<Content: View>: UIHostingController<Content> {
    public override var childViewControllerForPointerLock: UIViewController? {
        func find(_ vc: UIViewController) -> UIViewController? {
            if let vc = vc as? SessionViewController, vc.viewIfLoaded?.window != nil, vc.prefersPointerLocked { return vc }
            return vc.children.lazy.compactMap(find).first
        }
        return children.lazy.compactMap(find).first
    }
}
#endif
