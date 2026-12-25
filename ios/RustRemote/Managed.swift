import RustRemoteCore
import SwiftUI

/// The organisation's rules. A device-management system puts them in the app's
/// settings under Apple's own name for that. Read here, at start and whenever
/// they change, and handed to the core, which enforces them. The screens only
/// use them to grey out what is off.
@MainActor
@Observable
final class Managed {
    struct Rules: Decodable {
        var changed = false
        var any = false
        /// In plain words.
        var rules: [String] = []
        var maxAutoLock: Int?
        var noClipboard = false
        var noPublicVnc = false
        var validRdpCertificate = false
        var noSavedPasswords = false
        var noExport = false
        var noLegacySsh = false
    }

    static let shared = Managed()
    /// The words of the Windows and Mac versions.
    static let blocked = "Your organization's policy doesn't allow this."
    static var rules: Rules { shared.current }

    private(set) var current = Rules()

    /// True if they are not what they were.
    @discardableResult
    func read() -> Bool {
        let json = Self.json(UserDefaults.standard.object(forKey: "com.apple.configuration.managed"))
        guard let new = try? Core.decode(Rules.self, Core.take(Core.with(json) { rr_policy_set($0) })) else { return false }
        if new.changed { current = new }
        return new.changed
    }

    /// Reads again when the settings change, and on coming back to the app.
    func watch(_ model: Model) {
        for name in [UserDefaults.didChangeNotification, UIApplication.didBecomeActiveNotification] {
            _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak model] _ in
                MainActor.assumeIsolated {
                    guard Managed.shared.read(), let model else { return }
                    // What is open was made under the old rules.
                    let open = Array(model.connections.keys) + model.cloud.ids
                    open.forEach(model.disconnect)
                    model.refresh()
                    if !open.isEmpty { model.message = "Your organization's rules changed, so open connections were closed." }
                }
            }
        }
    }

    /// The core decides what counts. A value of a kind JSON has none for goes as
    /// text, which restricts.
    private static func json(_ settings: Any?) -> String {
        guard let settings else { return "null" }
        guard let rules = settings as? [String: Any] else { return "\"wrong\"" }
        return Core.json(rules.mapValues { JSONSerialization.isValidJSONObject([$0]) ? $0 : "wrong" })
    }
}

extension View {
    /// Greyed, with the reason under it, when a rule forbids it.
    func managed(_ isOff: Bool) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            disabled(isOff)
            if isOff { Text(Managed.blocked).font(.footnote).foregroundStyle(Look.ink2) }
        }
    }
}

extension Binding where Value == Bool {
    /// Shows what the rule makes of a switch, and leaves the saved choice alone.
    @MainActor func held(_ isHeld: Bool, at value: Bool) -> Binding<Bool> { isHeld ? .constant(value) : self }
}

/// In Settings, when any rule is set.
struct ManagedSection: View {
    var body: some View {
        let managed = Managed.rules
        if managed.any {
            Section("Managed by your organization") {
                Text("Some settings are managed by your organization.")
                ForEach(managed.rules, id: \.self) { Text($0).font(.callout).foregroundStyle(Look.ink2) }
            }
        }
    }
}
