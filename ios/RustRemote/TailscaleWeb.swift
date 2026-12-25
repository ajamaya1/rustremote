import Foundation
import RustRemoteCore
import os

/// Tailscale's web API, through URLSession. The core (src/tailnet.rs) decides
/// what to ask and reads the answers; this only carries them.
enum TailscaleWeb {
    static func refresh(byHand: Bool) throws {
        let own = String(decoding: try JSONEncoder().encode(ownAddresses()), as: UTF8.self)
        let carrier = Carrier()
        try withExtendedLifetime(carrier) {
            let context = Unmanaged.passUnretained(carrier).toOpaque()
            _ = try Core.take(Core.with(own) { rr_tailnet_refresh($0, byHand, send, context) })
        }
    }

    private static let send: RrWeb = { context, url, post, bearer, timeout, answer in
        guard let context, let answer, let address = text(url).flatMap(URL.init(string:)) else { return 0 }
        var request = URLRequest(url: address, timeoutInterval: TimeInterval(timeout))
        if post.data != nil {
            request.httpMethod = "POST"
            request.httpBody = Data(bytes: post.data, count: post.len)
            request.setValue("application/x-www-form-urlencoded", forHTTPHeaderField: "Content-Type")
        }
        if let pass = text(bearer) { request.setValue("Bearer \(pass)", forHTTPHeaderField: "Authorization") }
        return Unmanaged<Carrier>.fromOpaque(context).takeUnretainedValue().send(request, answer: answer)
    }

    private static func text(_ s: RrStr) -> String? {
        s.data.map { String(decoding: UnsafeBufferPointer(start: $0, count: s.len), as: UTF8.self) }
    }

    /// This device's own addresses: they tell the core which computers are the
    /// user's.
    static func ownAddresses() -> [String] { addresses().map(\.address) }

    /// Is Tailscale on, on this iPad? Mobile networks hand out 100.x addresses
    /// too, so those only count on a VPN.
    static func isOn() -> Bool {
        addresses().contains { a in
            if a.address.lowercased().hasPrefix("fd7a:115c:a1e0:") { return true }
            let parts = a.address.split(separator: ".").compactMap { UInt8($0) }
            return a.interface.hasPrefix("utun") && parts.count == 4 && parts[0] == 100 && parts[1] & 0xC0 == 64
        }
    }

    private static func addresses() -> [(interface: String, address: String)] {
        var first: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&first) == 0 else { return [] }
        defer { freeifaddrs(first) }
        return sequence(first: first, next: { $0?.pointee.ifa_next }).compactMap { item in
            guard let a = item?.pointee.ifa_addr, [AF_INET, AF_INET6].contains(Int32(a.pointee.sa_family)) else { return nil }
            var name = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            guard getnameinfo(a, socklen_t(a.pointee.sa_len), &name, socklen_t(name.count), nil, 0, NI_NUMERICHOST) == 0 else { return nil }
            let end = name.firstIndex(of: 0) ?? name.count
            // Without "%en0", which only means something here.
            let address = String(decoding: name[..<end].map(UInt8.init(bitPattern:)), as: UTF8.self).split(separator: "%").first
            return address.map { (String(cString: item!.pointee.ifa_name), String($0)) }
        }
    }
}

/// One request at a time. Nothing is cached or remembered, and a redirect is
/// handed back instead of followed, since requests carry secrets.
private final class Carrier: NSObject, URLSessionDataDelegate, @unchecked Sendable {
    private struct State: @unchecked Sendable { var answer: UnsafeMutableRawPointer?; var status: UInt16 = 0 }
    private let state = OSAllocatedUnfairLock(uncheckedState: State())
    private let done = DispatchSemaphore(value: 0)

    func send(_ request: URLRequest, answer: UnsafeMutableRawPointer) -> UInt16 {
        let how = URLSessionConfiguration.ephemeral
        how.urlCache = nil
        how.httpCookieStorage = nil
        how.urlCredentialStorage = nil
        how.requestCachePolicy = .reloadIgnoringLocalCacheData
        how.timeoutIntervalForResource = request.timeoutInterval
        how.tlsMinimumSupportedProtocolVersion = .TLSv12
        let session = URLSession(configuration: how, delegate: self, delegateQueue: nil)
        state.withLockUnchecked { $0 = State(answer: answer) }
        session.dataTask(with: request).resume()
        done.wait()
        session.invalidateAndCancel()
        // After this the core's answer must not be touched any more.
        return state.withLockUnchecked { s in
            s.answer = nil
            return s.status
        }
    }

    func urlSession(_: URLSession, dataTask task: URLSessionDataTask, didReceive data: Data) {
        let goesOn = state.withLockUnchecked { s in
            guard let answer = s.answer else { return false }
            return data.withUnsafeBytes { rr_answer_add(answer, RrStr(data: $0.bindMemory(to: UInt8.self).baseAddress, len: $0.count)) }
        }
        if !goesOn { task.cancel() }
    }

    func urlSession(_: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest: URLRequest) async -> URLRequest? { nil }

    func urlSession(_: URLSession, task: URLSessionTask, didCompleteWithError error: (any Error)?) {
        // A download stopped for its size still has its status; the core knows.
        let status = (task.response as? HTTPURLResponse).map { UInt16(clamping: $0.statusCode) } ?? 0
        let isWhole = error == nil || (error as? URLError)?.code == .cancelled
        state.withLockUnchecked { $0.status = isWhole ? status : 0 }
        done.signal()
    }
}
