// Secure Enclave keys for passkey.rs (CryptoKit has no C interface). Built by
// build.rs for the Mac, and by Xcode as part of the iPad app.
// An id is: length of the enclave's key blob (2 bytes), the blob, and a public
// key, and a checksum. The blob only works in the Secure Enclave that made it.
import CryptoKit
import Foundation
import LocalAuthentication

#if os(iOS)
/// A random number that stays in this device's keychain: apps can't ask for the
/// device's own id, and a backup restored on another one must not bring it along.
private func deviceID() -> Data? {
    let item: [CFString: Any] = [kSecClass: kSecClassGenericPassword, kSecAttrService: "RustRemote", kSecAttrAccount: "device-id"]
    var found: CFTypeRef?
    let status = SecItemCopyMatching(item.merging([kSecReturnData: true]) { $1 } as CFDictionary, &found)
    if status == errSecSuccess { return (found as? Data).flatMap { $0.count == 16 ? $0 : nil } }
    guard status == errSecItemNotFound else { return nil }
    let new = Data((0..<16).map { _ in UInt8.random(in: 0...255) })
    let add = item.merging([kSecValueData: new, kSecAttrAccessible: kSecAttrAccessibleWhenUnlockedThisDeviceOnly]) { $1 }
    return SecItemAdd(add as CFDictionary, nil) == errSecSuccess ? new : nil
}
#else
private func deviceID() -> Data? {
    var uuid = [UInt8](repeating: 0, count: 16)
    var wait = timespec(tv_sec: 5, tv_nsec: 0)
    _ = gethostuuid(&uuid, &wait)
    return Data(uuid)
}
#endif

/// Covers this device's id too: CryptoKit ends the program when it is given a
/// damaged key, so only intact keys made here may reach it.
private func checksum(_ data: Data) -> Data? {
    deviceID().map { Data(SHA256.hash(data: data + $0)) }
}

@_cdecl("rr_enclave_available")
public func rrEnclaveAvailable() -> Int32 { SecureEnclave.isAvailable ? 1 : 0 }

@_cdecl("rr_enclave_create")
public func rrEnclaveCreate(_ ask: Int32, _ out: UnsafeMutablePointer<UInt8>, _ cap: Int) -> Int {
    #if targetEnvironment(simulator)
    // A simulator can't make keys that ask; `simulatedQuestion` asks instead.
    let flags: SecAccessControlCreateFlags = [.privateKeyUsage]
    #else
    let flags: SecAccessControlCreateFlags = ask != 0 ? [.privateKeyUsage, .userPresence] : [.privateKeyUsage]
    #endif
    guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, flags, nil),
          let key = try? SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
    else { return -1 }
    let blob = key.dataRepresentation
    // Its private half is thrown away: only the enclave can redo the agreement.
    let other = P256.KeyAgreement.PrivateKey().publicKey.rawRepresentation
    var id = Data([UInt8(blob.count >> 8), UInt8(blob.count & 255)]) + blob + other
    guard let sum = checksum(id) else { return -1 }
    id += sum
    if blob.count > 65535 || id.count > cap { return -1 }
    id.copyBytes(to: out, count: id.count)
    return id.count
}

#if targetEnvironment(simulator)
private func simulatedQuestion(_ context: LAContext) throws {
    let done = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var problem: (any Error)?
    context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: context.localizedReason) { _, e in
        problem = e
        done.signal()
    }
    done.wait()
    if let problem { throw problem }
}
#endif

/// 0: done, 1: cancelled, 2: not a key of this Mac, 3: other failure.
@_cdecl("rr_enclave_open")
public func rrEnclaveOpen(_ idPtr: UnsafePointer<UInt8>, _ len: Int, _ salt: UnsafePointer<UInt8>, _ secret: UnsafeMutablePointer<UInt8>) -> Int32 {
    let all = [UInt8](UnsafeBufferPointer(start: idPtr, count: len))
    guard all.count > 34, let sum = checksum(Data(all.dropLast(32))), sum == Data(all.suffix(32)) else { return 2 }
    let id = Array(all.dropLast(32))
    let n = Int(id[0]) << 8 | Int(id[1])
    guard id.count == 2 + n + 64 else { return 2 }
    let context = LAContext()
    #if os(iOS)
    context.localizedReason = "Unlock your vault"
    #else // the Mac puts the app's name in front: "<name> is trying to ..."
    context.localizedReason = "unlock your vault"
    #endif
    guard let key = try? SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: Data(id[2..<2 + n]), authenticationContext: context),
          let other = try? P256.KeyAgreement.PublicKey(rawRepresentation: Data(id[(2 + n)...]))
    else { return 2 }
    do {
        #if targetEnvironment(simulator)
        try simulatedQuestion(context)
        #endif
        let shared = try key.sharedSecretFromKeyAgreement(with: other)
        let out = shared.hkdfDerivedSymmetricKey(
            using: SHA256.self, salt: Data(bytes: salt, count: 32), sharedInfo: Data("RustRemote vault".utf8), outputByteCount: 32)
        out.withUnsafeBytes { secret.update(from: $0.bindMemory(to: UInt8.self).baseAddress!, count: 32) }
        return 0
    } catch let e as LAError where [.userCancel, .appCancel, .systemCancel].contains(e.code) {
        return 1
    } catch {
        // CryptoKit reports a cancelled question as a Security error too.
        let code = (error as NSError).code
        return code == Int(errSecUserCanceled) || code == LAError.userCancel.rawValue ? 1 : 3
    }
}
