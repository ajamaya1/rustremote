import SessionView
import SwiftUI
import UIKit

/// A small app to try the package without a connection: a drawn desktop that answers
/// clicks, and a pretend terminal that echoes what is typed. Launch arguments:
/// `-page terminal`, `-trackpad`, `-keyboard`, `-sticky`, `-zoomed`,
/// `-select`, `-capture`, `-plainroot`, `-locked`, `-selftest`.
@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _ application: UIApplication, configurationForConnecting session: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let c = UISceneConfiguration(name: nil, sessionRole: session.role)
        c.delegateClass = SceneDelegate.self
        return c
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.rootViewController = launched(with: "-plainroot")
            ? UIHostingController(rootView: DemoRoot()) : SessionHostingController(rootView: DemoRoot())
        window.makeKeyAndVisible()
        self.window = window
    }
}

private func launched(with argument: String) -> Bool { CommandLine.arguments.contains(argument) }

struct DemoRoot: View {
    @State private var page = UserDefaults.standard.string(forKey: "page") ?? "picture"
    @State private var desktop = FakeDesktop()
    @State private var shell = FakeShell()

    private var controller: SessionController { page == "picture" ? desktop.controller : shell.controller }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 14) {
                Picker("Session", selection: $page) {
                    Text("Picture").tag("picture")
                    Text("Terminal").tag("terminal")
                }
                .pickerStyle(.segmented)
                .frame(width: 220)
                Text(page == "picture" ? desktop.log : shell.log)
                    .font(.footnote.monospaced())
                    .lineLimit(1)
                    .truncationMode(.head)
                    .frame(maxWidth: .infinity, alignment: .trailing)
                    .foregroundStyle(.secondary)
                    .accessibilityIdentifier("log")
                Button("Clear") { desktop.log = ""; shell.log = "" }
                Button(controller.isSuspended ? "Unlock" : "Lock") {
                    if controller.isSuspended { controller.resume() } else { controller.suspend() }
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 8)
            .background(Color(SessionStyle.solid))
            if page == "picture" {
                PictureSession(controller: desktop.controller, picture: desktop.picture, bar: .mac([
                    KeyCombination("Force quit", [.leftOption, .leftCommand, .escape]),
                    KeyCombination("Spotlight", [.leftCommand, .space]),
                    KeyCombination("Switch app", [.leftCommand, .tab]),
                    KeyCombination("Lock screen", [.leftControl, .leftCommand, HIDKey(0x14)]),
                ]))
            } else {
                TerminalSession(controller: shell.controller, terminal: shell.screen, bar: .terminal([
                    KeyCombination("Stop (Ctrl C)", [.leftControl, .c]),
                    KeyCombination("End (Ctrl D)", [.leftControl, HIDKey(0x07)]),
                ]))
            }
        }
        .tint(Color(SessionStyle.accent))
        .onAppear {
            for c in [desktop.controller, shell.controller] {
                if launched(with: "-trackpad") { c.pointerMode = .trackpad }
                if launched(with: "-capture") { c.wantsPointerCapture = true }
            }
            // After the first layout, as a person would.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) {
                if launched(with: "-keyboard") { controller.showsKeyboard = true }
                if launched(with: "-sticky") {
                    controller.setModifier(.control, .locked)
                    controller.tapModifier(.shift)
                }
                if launched(with: "-zoomed") { SelfTest.zoom(3) }
                if launched(with: "-select") { Task { await SelfTest.select() } }
                if launched(with: "-capture") {
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
                        print("CAPTURED", desktop.controller.isPointerCaptured)
                    }
                }
                if launched(with: "-locked") { controller.suspend() }
                if launched(with: "-selftest") { Task { await SelfTest.run(desktop, shell) { page = $0 } } }
            }
        }
    }
}

/// Short words for the last few events, for people and for the UI tests.
@MainActor
func describe(_ e: KeyEvent) -> String {
    let phase = e.phase == .down ? "down" : e.phase == .up ? "up" : "repeat"
    return "\(phase):\(String(e.key.rawValue, radix: 16))"
}
