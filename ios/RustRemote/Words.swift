import RustRemoteCore
import Foundation

/// The desktop's commands and choices, asked from the core so that the names
/// and keys are the same everywhere.
struct Words: Decodable {
    struct Command: Decodable, Hashable { var label: String; var keys: String; var mods: [UInt32]; var key: UInt32 }
    struct Group: Decodable, Hashable { var group: String; var items: [Command] }
    struct Choice: Decodable, Hashable { var value: String; var label: String }
    var commands: [Group] = []
    var qualities: [Choice] = []
    var networks: [Choice] = []
    var noClipboard = false

    static var now: Words { ask(["do": "words"], as: Words.self) ?? Words() }

    static func ask<T: Decodable>(_ question: [String: Any], as type: T.Type) -> T? {
        guard let data = try? Core.take(Core.with(Core.json(question)) { rr_editor($0) }) else { return nil }
        // A bare number or null is an answer too.
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try? decoder.decode(type, from: data)
    }
}
