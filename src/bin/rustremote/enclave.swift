// Secure Enclave keys for passkey.rs (CryptoKit has no C interface).
// An id is: length of the enclave's key blob (2 bytes), the blob, and a public
// key, and a checksum. The blob only works in the Secure Enclave that made it.
import CryptoKit
import Foundation
import LocalAuthentication

/// Covers this Mac's id too: CryptoKit ends the program when it is given a
/// damaged key, so only intact keys made here may reach it.
private func checksum(_ data: Data) -> Data {
    var uuid = [UInt8](repeating: 0, count: 16)
    var wait = timespec(tv_sec: 5, tv_nsec: 0)
    _ = gethostuuid(&uuid, &wait)
    return Data(SHA256.hash(data: data + Data(uuid)))
}

@_cdecl("rr_enclave_available")
public func rrEnclaveAvailable() -> Int32 { SecureEnclave.isAvailable ? 1 : 0 }

@_cdecl("rr_enclave_create")
public func rrEnclaveCreate(_ ask: Int32, _ out: UnsafeMutablePointer<UInt8>, _ cap: Int) -> Int {
    let flags: SecAccessControlCreateFlags = ask != 0 ? [.privateKeyUsage, .userPresence] : [.privateKeyUsage]
    guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, flags, nil),
          let key = try? SecureEnclave.P256.KeyAgreement.PrivateKey(accessControl: access)
    else { return -1 }
    let blob = key.dataRepresentation
    // Its private half is thrown away: only the enclave can redo the agreement.
    let other = P256.KeyAgreement.PrivateKey().publicKey.rawRepresentation
    var id = Data([UInt8(blob.count >> 8), UInt8(blob.count & 255)]) + blob + other
    id += checksum(id)
    if blob.count > 65535 || id.count > cap { return -1 }
    id.copyBytes(to: out, count: id.count)
    return id.count
}

/// `reason`: what the Touch ID question says it is for.
/// 0: done, 1: cancelled, 2: not a key of this Mac, 3: other failure.
@_cdecl("rr_enclave_open")
public func rrEnclaveOpen(_ idPtr: UnsafePointer<UInt8>, _ len: Int, _ salt: UnsafePointer<UInt8>, _ secret: UnsafeMutablePointer<UInt8>, _ reason: UnsafePointer<CChar>) -> Int32 {
    let all = [UInt8](UnsafeBufferPointer(start: idPtr, count: len))
    guard all.count > 34, checksum(Data(all.dropLast(32))) == Data(all.suffix(32)) else { return 2 }
    let id = Array(all.dropLast(32))
    let n = Int(id[0]) << 8 | Int(id[1])
    guard id.count == 2 + n + 64 else { return 2 }
    let context = LAContext()
    context.localizedReason = String(cString: reason)
    guard let key = try? SecureEnclave.P256.KeyAgreement.PrivateKey(dataRepresentation: Data(id[2..<2 + n]), authenticationContext: context),
          let other = try? P256.KeyAgreement.PublicKey(rawRepresentation: Data(id[(2 + n)...]))
    else { return 2 }
    do {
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
