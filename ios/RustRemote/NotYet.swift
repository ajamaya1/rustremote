/// What the Windows and Mac versions can do and this one can't yet, as Settings
/// says it. Take a line out when it is built.
enum NotYet {
    static let items = [
        "Windows 365",
        "signing in to Tailscale",
        "sync between devices",
        "export",
        "Quick connect",
        "tabs",
        "changing the master password",
        "the recovery code",
        "the security log",
        "some session settings, such as domain and port forwards",
    ]
    static var sentence: String { "Not on iPad yet: \(items.joined(separator: ", "))." }
}
