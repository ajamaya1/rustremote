import Foundation
import RustRemoteCore

/// Calls into the shared Rust core (Core/rustremote.h). Everything that crosses
/// goes through here, so ownership is handled in one place.
enum Core {
    /// An answer that isn't "done". `message` is meant to be shown.
    struct Failure: Error, Equatable {
        enum Kind: Equatable {
            case error, wrongPassword, needsPasskey, cancelled, locked, needsCode, wait, needsLogin, notYet
        }
        var kind: Kind
        var message: String
    }

    /// Hands text to the core for the length of one call.
    static func with<T>(_ text: String, _ body: (RrStr) -> T) -> T {
        var text = text
        return text.withUTF8 { body(RrStr(data: $0.baseAddress, len: $0.count)) }
    }

    /// Takes the body over, and gives its memory back (the core wipes it).
    @discardableResult
    static func take(_ reply: RrReply) throws -> Data {
        let body = bytes(reply.body)
        guard Int(reply.status) != RR_OK else { return body }
        let kind: Failure.Kind = switch Int(reply.status) {
        case RR_WRONG_PASSWORD: .wrongPassword
        case RR_NEEDS_PASSKEY: .needsPasskey
        case RR_CANCELLED: .cancelled
        case RR_LOCKED: .locked
        case RR_NEEDS_CODE: .needsCode
        case RR_WAIT: .wait
        case RR_NEEDS_LOGIN: .needsLogin
        case RR_NOT_YET: .notYet
        default: .error
        }
        throw Failure(kind: kind, message: String(decoding: body, as: UTF8.self))
    }

    static func bytes(_ b: RrBytes) -> Data {
        defer { rr_bytes_free(b) }
        return b.data.map { Data(bytes: $0, count: b.len) } ?? Data()
    }

    static func decode<T: Decodable>(_ type: T.Type, _ data: Data) throws -> T {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: data)
    }

    static func json(_ fields: [String: Any]) -> String {
        (try? JSONSerialization.data(withJSONObject: fields)).map { String(decoding: $0, as: UTF8.self) } ?? "{}"
    }

    private static let slow = DispatchQueue(label: "core", qos: .userInitiated, attributes: .concurrent)

    /// For calls that wait for a key derivation or a person.
    @discardableResult
    static func away<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async throws -> T {
        try await withCheckedThrowingContinuation { done in
            slow.async { done.resume(with: Result { try work() }) }
        }
    }
}

extension Error {
    /// What to show, or nil if the person cancelled and knows.
    var shown: String? {
        guard let f = self as? Core.Failure else { return localizedDescription }
        return f.kind == .cancelled ? nil : f.message
    }
}
