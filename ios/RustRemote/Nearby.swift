import Foundation
import Network
import RustRemoteCore
import dnssd
import os

/// Computers on the same Wi-Fi that announce themselves. Runs only while the
/// list shows. The first search makes iPadOS ask about the local network.
@MainActor
@Observable
final class Nearby {
    /// The same rules as on the desktop clean these: see `rr_nearby`.
    struct Computer: Decodable, Identifiable {
        struct Way: Decodable, Hashable { var `protocol`: Kind; var port: Int }
        var name: String
        var ip: String
        /// "studio.local": stays, where an address can change.
        var host: String?
        var ways: [Way]
        var id: String { ip }

        /// Not saved, so it never gets a saved password: anyone on the network
        /// can use any name.
        func session(_ way: Way) -> Session {
            Session(id: "\(Session.nearby)\(ip):\(way.port)", name: name, protocol: way.protocol, host: ip, port: way.port)
        }
        var session: Session { session(ways[0]) }
    }

    private struct Service: Hashable { var name: String; var type: String; var domain: String; var interface: UInt32 }

    private(set) var computers: [Computer] = []
    /// iPadOS doesn't let the app look.
    private(set) var isRefused = false

    @ObservationIgnored private var browsers: [NWBrowser] = []
    @ObservationIgnored private var heard: [Service: Heard?] = [:]
    @ObservationIgnored private var services: [String: Set<Service>] = [:]
    @ObservationIgnored private var known: [String] = []
    private static let queue = DispatchQueue(label: "nearby")
    /// As in Info.plist (NSBonjourServices).
    private static let types = ["_rfb._tcp", "_rdp._tcp", "_ssh._tcp"]

    func start() {
        guard browsers.isEmpty else { return }
        isRefused = false
        for type in Self.types {
            let b = NWBrowser(for: .bonjour(type: type, domain: "local."), using: .init())
            b.browseResultsChangedHandler = { [weak self] results, _ in
                let found = results.prefix(100).compactMap { r -> Service? in
                    guard case let .service(name, type, domain, _) = r.endpoint else { return nil }
                    return Service(name: name, type: type, domain: domain, interface: UInt32(clamping: r.interfaces.first?.index ?? 0))
                }
                Task { @MainActor in self?.changed(type, Set(found)) }
            }
            b.stateUpdateHandler = { [weak self] state in
                guard case let .waiting(error) = state, case let .dns(code) = error, Int(code) == kDNSServiceErr_PolicyDenied else { return }
                Task { @MainActor in self?.isRefused = true }
            }
            b.start(queue: Self.queue)
            browsers.append(b)
        }
    }

    func stop() {
        browsers.forEach { $0.cancel() }
        (browsers, heard, services) = ([], [:], [:])
    }

    /// `known`: the hosts of computers that are in the list already.
    func refresh(known: [String]) {
        self.known = known
        refresh()
    }

    private func refresh() {
        let all = heard.values.compactMap { $0 }.sorted { ($0.name, $0.service) < ($1.name, $1.service) }
        guard let json = try? JSONEncoder().encode(all), let hosts = try? JSONEncoder().encode(known) else { return }
        let list = Core.with(String(decoding: json, as: UTF8.self)) { h in Core.with(String(decoding: hosts, as: UTF8.self)) { rr_nearby(h, $0) } }
        computers = (try? Core.decode([Computer].self, Core.take(list))) ?? []
    }

    private func changed(_ type: String, _ now: Set<Service>) {
        guard !browsers.isEmpty else { return }
        for gone in services[type, default: []].subtracting(now) { heard.removeValue(forKey: gone) }
        services[type] = now
        for s in now where heard[s] == nil {
            heard[s] = .some(nil) // being asked
            Resolver.run(s.name, s.type, s.domain, s.interface, on: Self.queue) { [weak self] answer in
                Task { @MainActor in
                    guard let self, self.services[type]?.contains(s) == true else { return }
                    self.heard[s] = .some(answer)
                    self.refresh()
                }
            }
        }
        refresh()
    }
}

/// What the core wants to know (src/nearby.rs, `Heard`).
struct Heard: Encodable, Sendable {
    var name: String
    var service: String
    var host = ""
    var ips: [String] = []
    var port: UInt16 = 0
}

/// Asks where a service is, without connecting to it. Everything happens on
/// one queue; it keeps itself alive until it has answered.
private final class Resolver: @unchecked Sendable {
    private var heard: Heard
    private var asking: DNSServiceRef?
    private var interface: UInt32
    private let queue: DispatchQueue
    private var answer: (@Sendable (Heard?) -> Void)?

    static func run(_ name: String, _ type: String, _ domain: String, _ interface: UInt32, on queue: DispatchQueue, answer: @escaping @Sendable (Heard?) -> Void) {
        let r = Resolver(Heard(name: name, service: type), interface, queue, answer)
        queue.async { r.resolve(domain) }
        queue.asyncAfter(deadline: .now() + 6) { r.finish(nil) }
    }

    private init(_ heard: Heard, _ interface: UInt32, _ queue: DispatchQueue, _ answer: @escaping @Sendable (Heard?) -> Void) {
        (self.heard, self.interface, self.queue, self.answer) = (heard, interface, queue, answer)
    }

    // The timer above holds on to `self` for as long as these can be called.
    private var me: UnsafeMutableRawPointer { Unmanaged.passUnretained(self).toOpaque() }

    private func resolve(_ domain: String) {
        start(DNSServiceResolve(&asking, 0, interface, heard.name, heard.service, domain, { _, _, interface, error, _, host, port, _, _, me in
            let r = Unmanaged<Resolver>.fromOpaque(me!).takeUnretainedValue()
            guard error == kDNSServiceErr_NoError, let host else { return r.finish(nil) }
            r.heard.host = String(cString: host)
            r.heard.port = UInt16(bigEndian: port)
            r.interface = interface
            r.address()
        }, me))
    }

    private func address() {
        stop()
        start(DNSServiceGetAddrInfo(&asking, 0, interface, DNSServiceProtocol(kDNSServiceProtocol_IPv4), heard.host, { _, flags, _, error, _, address, _, me in
            let r = Unmanaged<Resolver>.fromOpaque(me!).takeUnretainedValue()
            guard error == kDNSServiceErr_NoError, let address else { return r.finish(nil) }
            if flags & DNSServiceFlags(kDNSServiceFlagsAdd) != 0, Int32(address.pointee.sa_family) == AF_INET, r.heard.ips.count < 8 {
                var a = UnsafeRawPointer(address).loadUnaligned(as: sockaddr_in.self).sin_addr
                var text = [CChar](repeating: 0, count: Int(INET_ADDRSTRLEN))
                if inet_ntop(AF_INET, &a, &text, socklen_t(text.count)) != nil {
                    r.heard.ips.append(String(decoding: text.prefix { $0 != 0 }.map(UInt8.init(bitPattern:)), as: UTF8.self))
                }
            }
            if flags & DNSServiceFlags(kDNSServiceFlagsMoreComing) == 0 { r.finish(r.heard) }
        }, me))
    }

    private func start(_ error: DNSServiceErrorType) {
        guard error == kDNSServiceErr_NoError, let asking, DNSServiceSetDispatchQueue(asking, queue) == kDNSServiceErr_NoError else { return finish(nil) }
    }

    private func stop() {
        asking.map(DNSServiceRefDeallocate)
        asking = nil
    }

    private func finish(_ result: Heard?) {
        stop()
        answer?(result)
        answer = nil
    }
}
