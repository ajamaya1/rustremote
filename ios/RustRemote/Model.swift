import LocalAuthentication
import RustRemoteCore
import SwiftUI

struct VaultState: Decodable {
    struct Passkey: Decodable { var name: String; var here: Bool }
    struct Open: Decodable {
        var autoLockMinutes: Int
        var passkeys: [Passkey]
        var passkeyRequired: Bool
    }
    var exists: Bool
    var password: Bool
    var passkey: Bool
    /// Why there is no Face ID or Touch ID here, if so.
    var passkeyUnavailable: String?
    var waitSeconds: Int
    var minPassword: Int
    var open: Open?
}

enum Kind: String, Codable, CaseIterable {
    case vnc = "Vnc", rdp = "Rdp", ssh = "Ssh", cloud = "CloudPc"

    var name: String {
        switch self {
        case .vnc: "VNC"
        case .rdp: "RDP"
        case .ssh: "SSH"
        case .cloud: "Windows 365"
        }
    }
    var port: Int {
        switch self {
        case .vnc: 5900
        case .rdp: 3389
        case .ssh: 22
        case .cloud: 443
        }
    }
}

/// The parts of a saved session the app shows. The core keeps the rest.
struct Session: Decodable, Identifiable, Hashable {
    struct Vnc: Decodable, Hashable {
        var viewOnly = false
        var clipboard = true
        var allowPublic = false
        var allowOldLogin = false
        var live = true
        var quality = "Auto"
    }
    struct Rdp: Decodable, Hashable {
        var clipboard = true
        var sound = true
        var admin = false
        var strictCert = false
        var allowNoNla = false
        var gateway = ""
        var network = "Auto"
        var autoReconnect = true
        var dynamicResolution = true
        var width = 0
        var height = 0
        var ignoreCert = false
    }
    struct Ssh: Decodable, Hashable {
        /// A file on the user's computer: only to say that it isn't here.
        var identityFile = ""
        var jumpHost = ""
        var tmuxSession = ""
        var autoReconnect = true
        var legacyAlgorithms = false
        var forwards = ""
        var remoteCommand = ""
        var keepalive = true
        var compression = false
    }
    struct Cloud: Decodable, Hashable {
        var staySignedIn = false
    }
    var id = ""
    var name = ""
    var group = ""
    var `protocol` = Kind.vnc
    var host = ""
    var port = Kind.vnc.port
    var credentialId: String?
    var username = ""
    var domain = ""
    var notes = ""
    var vnc = Vnc()
    var rdp = Rdp()
    var ssh = Ssh()
    var cloud = Cloud()
    var hasPassword = false
    var hasKey = false
    /// "Connect with": another shared login, while this connection is open.
    var with: String?

    var title: String { !name.isEmpty ? name : `protocol` == .cloud ? `protocol`.name : host }
    /// Is there enough to connect with?
    var isComplete: Bool { `protocol` == .cloud || !host.trimmed.isEmpty }
    /// How the ids of computers start that Tailscale found and nobody saved.
    static let found = "tailscale:"
    /// And of those on the same Wi-Fi.
    static let nearby = "nearby:"
    /// And of those typed into Quick connect.
    static let quick = "quick:"
    var isSaved: Bool { !id.isEmpty && !id.hasPrefix(Self.found) && !id.hasPrefix(Self.nearby) && !id.hasPrefix(Self.quick) }

    var json: String { Core.json(fields) }

    var fields: [String: Any] {
        var f: [String: Any] = [
            "name": name.trimmed.isEmpty ? (`protocol` == .cloud ? `protocol`.name : host.trimmed) : name.trimmed, "group": group.trimmed, "protocol": `protocol`.rawValue,
            "host": host.trimmed, "port": port, "credential_id": credentialId ?? NSNull(), "username": username.trimmed, "domain": domain.trimmed, "notes": notes,
            "vnc": [
                "view_only": vnc.viewOnly, "clipboard": vnc.clipboard, "allow_public": vnc.allowPublic,
                "allow_old_login": vnc.allowOldLogin, "live": vnc.live, "quality": vnc.quality,
            ] as [String: Any],
            "rdp": [
                "clipboard": rdp.clipboard, "sound": rdp.sound, "admin": rdp.admin, "strict_cert": rdp.strictCert,
                "allow_no_nla": rdp.allowNoNla, "gateway": rdp.gateway.trimmed, "network": rdp.network, "auto_reconnect": rdp.autoReconnect,
                "dynamic_resolution": rdp.dynamicResolution, "width": rdp.width, "height": rdp.height, "ignore_cert": rdp.ignoreCert,
            ] as [String: Any],
            "ssh": [
                "jump_host": ssh.jumpHost.trimmed, "tmux_session": ssh.tmuxSession.trimmed,
                "auto_reconnect": ssh.autoReconnect, "legacy_algorithms": ssh.legacyAlgorithms, "forwards": ssh.forwards,
                "remote_command": ssh.remoteCommand, "keepalive": ssh.keepalive, "compression": ssh.compression,
            ] as [String: Any],
            "cloud": ["stay_signed_in": cloud.staySignedIn],
        ]
        if isSaved { f["id"] = id }
        return f
    }
}

struct Login: Decodable, Identifiable, Hashable {
    var id = ""
    var name = ""
    var username = ""
    var domain = ""
    var hasPassword = false
    /// Its password is in a password manager on the user's computer: asked for each time here.
    var link: Link?

    struct Link: Decodable, Hashable {
        var manager = ""
        var shown: String { ["1password": "1Password", "keepass": "KeePass"][manager] ?? "a password manager" }
    }

    var json: String {
        var f: [String: Any] = ["name": name.trimmed, "username": username.trimmed, "domain": domain.trimmed]
        if !id.isEmpty { f["id"] = id }
        return Core.json(f)
    }
}

/// What Tailscale says is on the user's network.
struct Tailnet {
    struct Computer: Decodable, Identifiable {
        var name: String
        var host: String
        var knownAs: [String]
        var `protocol`: Kind
        var online: Bool
        var mine: Bool
        var id: String { Session.found + host }
        /// As a session that isn't saved, so no saved password is used for it.
        var session: Session { Session(id: id, name: name, protocol: `protocol`, host: host, port: `protocol`.port) }
    }
    var isLinked = false
    var computers: [Computer] = []

    var count: String {
        switch computers.count {
        case 0: "No computers found."
        case 1: "1 computer found."
        case let n: "\(n) computers found."
        }
    }
}

extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}

@MainActor
enum Device {
    /// As under its icon: set in Info.plist only.
    static let appName = Bundle.main.object(forInfoDictionaryKey: "CFBundleDisplayName") as? String ?? ""

    /// "Face ID", "Touch ID", or the passcode if neither is set up.
    static let unlock: String = {
        let context = LAContext()
        _ = context.canEvaluatePolicy(.deviceOwnerAuthentication, error: nil)
        return switch context.biometryType {
        case .faceID: "Face ID"
        case .touchID: "Touch ID"
        case .opticID: "Optic ID"
        default: "passcode"
        }
    }()
    static var unlockIcon: String {
        switch unlock {
        case "Face ID": "faceid"
        case "Touch ID": "touchid"
        case "Optic ID": "opticid"
        default: "lock.open"
        }
    }
}

/// Asks for a name and password before connecting.
struct LoginQuestion: Identifiable {
    var session: Session
    var username: String
    var canRemember: Bool
    var id: String { session.id }
}

@MainActor
@Observable
final class Model {
    private(set) var vault: VaultState
    private(set) var sessions: [Session] = []
    private(set) var logins: [Login] = []
    private(set) var tailnet = Tailnet()
    let tailscale = TailscaleDevice()
    let nearby = Nearby()
    /// Good news, shown for a moment.
    private(set) var notice: String?
    /// Open connections, by session.
    private(set) var connections: [String: Connection] = [:]
    /// The same for Windows 365.
    let cloud = CloudPages()
    var selection: String?
    /// What a command still needs from the person.
    var ask: CommandAsk?
    /// Waiting for "Connect all".
    var queue: [String] = []
    /// Shared logins chosen with "Connect with", by session.
    var with: [String: String] = [:]
    var message: String?
    var question: LoginQuestion?
    /// Just made a vault: offer Face ID.
    var offersPasskey = false
    /// The lock screen asks by itself, but only once each time it appears.
    var asksByItself = true
    /// On the screen, and not behind the app switcher.
    var isActive = false

    @ObservationIgnored var lastTouch: Date {
        get { Used.last }
        set { Used.last = newValue }
    }
    /// A recovery code is on the screen, maybe before there is a vault.
    @ObservationIgnored var showsCode = false

    init() {
        Self.protectFiles()
        try? Backups.apply()
        Used.watch()
        rr_start()
        Managed.shared.read() // before the vault: rules count from the start
        vault = Self.readState()
        tailscale.changed = { [weak self] in self?.readTailnet() }
        tailscale.tell = { [weak self] in self?.tell($0) }
        tailscale.warn = { [weak self] in self?.message = $0 }
        cloud.wipe()
        Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.lockWhenIdle() }
        }
        Managed.shared.watch(self)
    }

    var isOpen: Bool { vault.open != nil }

    // MARK: Vault

    /// The vault's folder can't be read while the device is locked.
    private static func protectFiles() {
        let folder = URL.applicationSupportDirectory.appending(path: "RustRemote")
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try? FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: folder.path)
    }

    private static func readState() -> VaultState {
        let state = try? Core.decode(VaultState.self, Core.take(rr_vault_state()))
        return state ?? VaultState(exists: true, password: true, passkey: false, waitSeconds: 0, minPassword: 12)
    }

    func refresh() {
        struct All: Decodable { var sessions: [Session]; var credentials: [Login] }
        vault = Self.readState()
        guard isOpen, let all = try? Core.decode(All.self, Core.take(rr_sessions())) else {
            (sessions, logins, tailnet) = ([], [], Tailnet())
            nearby.refresh(known: [])
            return
        }
        sessions = all.sessions.sorted { $0.title.localizedStandardCompare($1.title) == .orderedAscending }
        logins = all.credentials.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        readTailnet()
    }

    func create(password: String) async throws {
        try await Core.away { _ = try Core.take(Core.with(password) { rr_vault_create($0) }) }
        opened()
        offersPasskey = vault.passkeyUnavailable == nil
    }

    func unlock(password: String, code: String) async throws {
        try await Core.away { _ = try Core.take(Core.with(password) { p in Core.with(code) { rr_vault_open(p, $0) } }) }
        opened()
    }

    func unlockWithPasskey() async throws {
        try await Core.away { _ = try Core.take(rr_vault_open_passkey()) }
        opened()
    }

    private func opened() {
        lastTouch = Date()
        refresh()
        for c in connections.values { c.wake() }
    }

    func addPasskey() async {
        do { try await Core.away { _ = try Core.take(rr_vault_add_passkey()) } } catch { message = error.shown }
        refresh()
    }

    func removePasskey(_ index: Int) { attempt { try Core.take(rr_vault_remove_passkey(index)) } }
    func setAutoLock(_ minutes: Int) { attempt { try Core.take(rr_vault_set_auto_lock(UInt32(minutes))) } }

    /// Connections stay, hidden, and carry on after unlocking.
    func lock() {
        for c in connections.values { c.sleep() }
        nearby.stop()
        rr_vault_lock()
        (question, message, notice, offersPasskey) = (nil, nil, nil, false)
        // "Connect all" must not carry on after the next unlock.
        (ask, queue) = (nil, [])
        asksByItself = true
        isActive = false
        refresh()
    }

    /// While the app stays on the screen: it only asks when told to.
    func lockNow() {
        lock()
        (asksByItself, isActive) = (false, true)
    }

    private func lockWhenIdle() {
        guard let minutes = vault.open?.autoLockMinutes, minutes > 0 else { return }
        if Date().timeIntervalSince(lastTouch) > Double(minutes) * 60 {
            lockNow()
        }
    }

    // MARK: Sessions

    func attempt(_ work: () throws -> Void) {
        do { try work() } catch { message = error.shown }
        refresh()
    }

    /// The id of the saved session, or nil if it wasn't saved.
    @discardableResult
    func save(_ s: Session, password: String = "", key: String = "") -> String? {
        struct Saved: Decodable { var id: String }
        var id: String?
        attempt {
            id = try Core.decode(Saved.self, Core.take(Core.with(s.json) { j in Core.with(password) { rr_session_save(j, $0) } })).id
            if !key.isEmpty, let id { try Core.take(Core.with(id) { i in Core.with(key) { rr_session_set_key(i, $0) } }) }
        }
        return id
    }

    func forgetPassword(_ s: Session) { attempt { try Core.take(Core.with(s.id) { rr_session_forget_password($0) }) } }

    func forgetKey(_ s: Session) { attempt { try Core.take(Core.with(s.id) { i in Core.with("") { rr_session_set_key(i, $0) } }) } }

    func forgetServer(_ s: Session) {
        attempt {
            let known = try Core.decode(Bool.self, Core.take(Core.with(s.id) { rr_session_forget_server($0) }))
            message = known ? "Forgotten. The next time you connect, the app asks about this computer's key again." : "There was no key for this computer."
        }
    }

    func delete(_ s: Session) {
        disconnect(s.id)
        if selection == s.id { selection = nil }
        attempt { try Core.take(Core.with(s.id) { rr_session_delete($0) }) }
        cloud.wipe()
    }

    /// By the core, so that the copy has every setting and the saved password.
    func duplicate(_ s: Session) {
        struct Copy: Decodable { var id: String }
        var id: String?
        attempt { id = try Core.decode(Copy.self, Core.take(Core.with(Core.json(["do": "duplicate", "id": s.id])) { rr_editor($0) })).id }
        if let id { selection = id }
    }

    /// False if it wasn't saved; `message` says why.
    func save(_ l: Login, password: String) -> Bool {
        attempt { try Core.take(Core.with(l.json) { j in Core.with(password) { rr_credential_save(j, $0) } }) }
        return message == nil
    }

    func renameFolder(_ from: String, to: String) {
        attempt { try Core.take(Core.with(from) { f in Core.with(to) { rr_folder_rename(f, $0) } }) }
    }

    func delete(_ l: Login) { attempt { try Core.take(Core.with(l.id) { rr_credential_delete($0) }) } }

    // MARK: Tailscale

    /// Computers there is no session for yet.
    var found: [Tailnet.Computer] {
        let hosts = Set(sessions.map { $0.host.lowercased() })
        return tailnet.computers.filter { hosts.isDisjoint(with: $0.knownAs) && !hosts.contains($0.host) }
    }

    func session(_ id: String) -> Session? {
        sessions.first { $0.id == id } ?? tailnet.computers.first { $0.id == id }?.session
            ?? connections[id]?.session ?? nearby.computers.lazy.flatMap { c in c.ways.map(c.session) }.first { $0.id == id }
    }

    /// As a new session to save. On a home network an address can change, so
    /// there it goes by name.
    func savable(_ s: Session) -> Session {
        var new = s
        if s.id.hasPrefix(Session.nearby), let host = nearby.computers.first(where: { $0.ip == s.host })?.host { new.host = host }
        new.id = ""
        return new
    }

    /// The one place where the Tailscale computers in the list are set,
    /// wherever they come from.
    func setTailnet(_ new: Tailnet) {
        tailnet = new
        nearby.refresh(known: knownHosts)
    }

    /// What a computer nearby can't be called too, or it would be there twice.
    private var knownHosts: [String] { sessions.map(\.host) + tailnet.computers.flatMap(\.knownAs) }

    /// Names of computers are as secret as the list: not while it is locked.
    private func readTailnet() {
        guard isOpen else { return }
        setTailnet(Tailnet(isLinked: tailscale.link != .none, computers: tailscale.computers))
    }

    func signInToTailscale() { tailscale.signIn() }

    /// Shows good news for a moment.
    func tell(_ news: String) {
        notice = news
        UIAccessibility.post(notification: .announcement, argument: news)
        Task {
            try? await Task.sleep(for: .seconds(5))
            if notice == news { notice = nil }
        }
    }

    // MARK: Connections

    func connect(_ s: Session, username: String? = nil, password: String? = nil, remember: Bool = false) {
        if s.protocol == .cloud { return openCloud(s) }
        connections.removeValue(forKey: s.id)?.close()
        var s = s
        s.with = with[s.id]
        do {
            connections[s.id] = try Connection(s, username: username, password: password, remember: remember)
            selection = s.id
            if username != nil { refresh() }
        } catch let f as Core.Failure where f.kind == .needsLogin {
            struct Ask: Decodable { var username: String; var canRemember: Bool }
            let ask = try? Core.decode(Ask.self, Data(f.message.utf8))
            question = LoginQuestion(session: s, username: ask?.username ?? "", canRemember: ask?.canRemember ?? false)
        } catch {
            message = error.shown
        }
    }

    /// After a refused login: ask, also if one is saved.
    func connectAgain(_ s: Session) {
        guard connections[s.id]?.state.loginRefused == true else { return connect(s) }
        let shared = logins.first { $0.id == s.credentialId }
        question = LoginQuestion(session: s, username: shared?.username ?? s.username, canRemember: s.isSaved && shared?.link == nil)
    }

    func disconnect(_ id: String) {
        with[id] = nil
        connections.removeValue(forKey: id)?.close()
        cloud.disconnect(id)
    }

    /// One tap on a computer nobody saved: to its screen, connected or not yet.
    func open(_ s: Session) {
        if status(s.id) == nil { connect(s) } else { selection = s.id }
    }

    func toggle(_ s: Session) {
        if status(s.id) == nil { connect(s) } else { disconnect(s.id) }
    }
}
