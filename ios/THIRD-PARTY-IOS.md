# Third-party software in the iPad app

Every Rust package linked into the iPad library (`librustremote.a`, target `aarch64-apple-ios`), made from
`cargo tree --target aarch64-apple-ios -e normal` and each package's `license` field in `cargo metadata`,
from the committed `Cargo.lock`. Build-time tools and macros are left out: their code is not in the app.
Some packages listed here may be removed by the linker; listing them does no harm.

**This file is a list, not the full notices.** The app shows it under Settings > Licences. Most of these licences
(MIT, BSD, ISC, Apache-2.0, Unicode) require their text and copyright line to travel with the app.
The "Licence text" column names the files in each package that hold them. Not legal advice.

333 packages.

## Also in the app, not a Cargo package

| What | Licence | Text |
|---|---|---|
| OrchardScreen, the design the live video code (`src/hp`) follows | MIT | `THIRD-PARTY.md` |
| Rust standard library (linked by the compiler) | MIT OR Apache-2.0 | https://github.com/rust-lang/rust |
| `ios/SessionView` (the app's own Swift package) | part of this project; it uses no outside packages | `ios/SessionView/Package.swift` |
| Apple's system frameworks | Apple's SDK terms | not redistributed |

## Packages with more than a simple licence: read these

- `aws-lc-rs` 1.20.0: ISC AND (Apache-2.0 OR ISC). Files: `LICENSE`
- `aws-lc-sys` 0.48.0: ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0). Files: `LICENSE`
- `ring` 0.17.14: Apache-2.0 AND ISC. Files: `LICENSE`, `LICENSE-BoringSSL`, `LICENSE-other-bits`
- `ringbuf` 0.5.3: MIT OR Apache-2.0. Files: `LICENSE-APACHE`, `LICENSE-MIT`
- `widestring` 1.2.1: MIT OR Apache-2.0. Files: `LICENSE-APACHE`, `LICENSE-MIT`

## Licences at a glance

| Licence field | Packages |
|---|---|
| MIT OR Apache-2.0 | 181 |
| Apache-2.0 OR MIT | 53 |
| MIT | 37 |
| Unicode-3.0 | 15 |
| Zlib OR Apache-2.0 OR MIT | 9 |
| Apache-2.0 | 8 |
| MIT/Apache-2.0 | 7 |
| BSD-3-Clause | 4 |
| ISC | 4 |
| Apache-2.0 OR ISC OR MIT | 3 |
| Unlicense OR MIT | 2 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| Apache-2.0 / MIT | 1 |
| Apache-2.0 AND ISC | 1 |
| BSD-2-Clause OR Apache-2.0 OR MIT | 1 |
| BSD-2-Clause OR MIT OR Apache-2.0 | 1 |
| BSD-3-Clause OR Apache-2.0 | 1 |
| ISC AND (Apache-2.0 OR ISC) | 1 |
| ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | 1 |
| MIT OR Zlib OR Apache-2.0 | 1 |
| Unlicense | 1 |

## Packages

The package page has the source; the licence files are inside the downloaded package.

| Package | Version | Licence | Licence text | Source |
|---|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | `LICENSE-0BSD`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/adler2/2.0.1 |
| aead | 0.5.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aead/0.5.2 |
| aead | 0.6.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aead/0.6.1 |
| aes | 0.8.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aes/0.8.4 |
| aes | 0.9.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aes/0.9.4 |
| aes-gcm | 0.10.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aes-gcm/0.10.3 |
| aes-gcm | 0.11.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aes-gcm/0.11.1 |
| aes-kw | 0.3.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/aes-kw/0.3.1 |
| anyhow | 1.0.105 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/anyhow/1.0.105 |
| argon2 | 0.5.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/argon2/0.5.3 |
| argon2 | 0.6.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/argon2/0.6.0 |
| arrayvec | 0.7.9 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/arrayvec/0.7.9 |
| asn1-rs | 0.7.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/asn1-rs/0.7.2 |
| async-dnssd | 0.5.1 | MIT | `LICENSE` | https://crates.io/crates/async-dnssd/0.5.1 |
| atomic-waker | 1.1.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-THIRD-PARTY` | https://crates.io/crates/atomic-waker/1.1.2 |
| aws-lc-rs | 1.20.0 | ISC AND (Apache-2.0 OR ISC) | `LICENSE` | https://crates.io/crates/aws-lc-rs/1.20.0 |
| aws-lc-sys | 0.48.0 | ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | `LICENSE` | https://crates.io/crates/aws-lc-sys/0.48.0 |
| base16ct | 1.0.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/base16ct/1.0.0 |
| base64 | 0.22.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/base64/0.22.1 |
| base64 | 0.23.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/base64/0.23.1 |
| base64ct | 1.8.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/base64ct/1.8.3 |
| bcrypt-pbkdf | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/bcrypt-pbkdf/0.11.0 |
| bit_field | 0.10.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/bit_field/0.10.4 |
| bitflags | 1.3.2 | MIT/Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/bitflags/1.3.2 |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/bitflags/2.13.2 |
| bitvec | 1.1.1 | MIT | `LICENSE.txt` | https://crates.io/crates/bitvec/1.1.1 |
| blake2 | 0.10.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/blake2/0.10.6 |
| blake2 | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/blake2/0.11.0 |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/block-buffer/0.10.4 |
| block-buffer | 0.12.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/block-buffer/0.12.3 |
| block-padding | 0.4.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/block-padding/0.4.2 |
| block2 | 0.6.2 | MIT | **no licence file in the package** | https://crates.io/crates/block2/0.6.2 |
| blowfish | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/blowfish/0.10.0 |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE-ZLIB` | https://crates.io/crates/bytemuck/1.25.2 |
| byteorder | 1.5.1 | Unlicense OR MIT | `COPYING`, `LICENSE-MIT`, `UNLICENSE` | https://crates.io/crates/byteorder/1.5.1 |
| bytes | 1.12.2 | MIT | `LICENSE` | https://crates.io/crates/bytes/1.12.2 |
| cbc | 0.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cbc/0.2.1 |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cfg-if/1.0.5 |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/chacha20/0.10.2 |
| cipher | 0.4.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cipher/0.4.4 |
| cipher | 0.5.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cipher/0.5.2 |
| cmov | 0.5.4 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cmov/0.5.4 |
| const-oid | 0.10.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/const-oid/0.10.3 |
| core-foundation | 0.10.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/core-foundation/0.10.1 |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/core-foundation-sys/0.8.7 |
| coreaudio-rs | 0.14.2 | MIT/Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/coreaudio-rs/0.14.2 |
| cpal | 0.17.3 | Apache-2.0 | `LICENSE` | https://crates.io/crates/cpal/0.17.3 |
| cpubits | 0.1.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cpubits/0.1.1 |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cpufeatures/0.2.17 |
| cpufeatures | 0.3.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/cpufeatures/0.3.2 |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crc32fast/1.5.6 |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crossbeam-utils/0.8.23 |
| crypto-bigint | 0.7.12 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crypto-bigint/0.7.12 |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crypto-common/0.1.7 |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crypto-common/0.2.2 |
| crypto-mac | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crypto-mac/0.11.0 |
| crypto-primes | 0.7.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/crypto-primes/0.7.2 |
| cryptoki | 0.12.1 | Apache-2.0 | `LICENSE` | https://crates.io/crates/cryptoki/0.12.1 |
| cryptoki-sys | 0.5.0 | Apache-2.0 | `LICENSE` | https://crates.io/crates/cryptoki-sys/0.5.0 |
| ctr | 0.10.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ctr/0.10.1 |
| ctr | 0.9.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ctr/0.9.2 |
| ctutils | 0.4.9 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ctutils/0.4.9 |
| curve25519-dalek | 5.1.0 | BSD-3-Clause | `LICENSE` | https://crates.io/crates/curve25519-dalek/5.1.0 |
| dasp_sample | 0.11.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/dasp_sample/0.11.0 |
| data-encoding | 2.11.1 | MIT | `LICENSE` | https://crates.io/crates/data-encoding/2.11.1 |
| der | 0.8.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/der/0.8.3 |
| der-parser | 10.0.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/der-parser/10.0.0 |
| deranged | 0.5.9 | MIT OR Apache-2.0 | `LICENSE-Apache`, `LICENSE-MIT` | https://crates.io/crates/deranged/0.5.9 |
| des | 0.8.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/des/0.8.1 |
| des | 0.9.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/des/0.9.0 |
| digest | 0.10.7 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/digest/0.10.7 |
| digest | 0.11.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/digest/0.11.3 |
| dispatch2 | 0.3.1 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/dispatch2/0.3.1 |
| ecdsa | 0.17.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ecdsa/0.17.1 |
| ed25519 | 3.0.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ed25519/3.0.0 |
| ed25519-dalek | 3.0.0 | BSD-3-Clause | `LICENSE` | https://crates.io/crates/ed25519-dalek/3.0.0 |
| either | 1.19.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/either/1.19.0 |
| elliptic-curve | 0.14.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/elliptic-curve/0.14.3 |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/equivalent/1.0.3 |
| ff | 0.14.0 | MIT/Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ff/0.14.0 |
| flagset | 0.4.7 | Apache-2.0 | `LICENSE` | https://crates.io/crates/flagset/0.4.7 |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/flate2/1.1.11 |
| fnv | 1.0.7 | Apache-2.0 / MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/fnv/1.0.7 |
| form_urlencoded | 1.2.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/form_urlencoded/1.2.3 |
| funty | 2.0.0 | MIT | `LICENSE.txt` | https://crates.io/crates/funty/2.0.0 |
| futures | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures/0.3.34 |
| futures-channel | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-channel/0.3.34 |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-core/0.3.34 |
| futures-executor | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-executor/0.3.34 |
| futures-io | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-io/0.3.34 |
| futures-sink | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-sink/0.3.34 |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-task/0.3.34 |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/futures-util/0.3.34 |
| generic-array | 0.14.7 | MIT | `LICENSE` | https://crates.io/crates/generic-array/0.14.7 |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/getrandom/0.2.17 |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/getrandom/0.3.4 |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/getrandom/0.4.3 |
| ghash | 0.5.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ghash/0.5.1 |
| ghash | 0.6.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ghash/0.6.0 |
| group | 0.14.0 | MIT/Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/group/0.14.0 |
| h2 | 0.4.21 | MIT | `LICENSE` | https://crates.io/crates/h2/0.4.21 |
| hash32 | 0.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hash32/0.2.1 |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hashbrown/0.17.2 |
| heapless | 0.7.17 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/heapless/0.7.17 |
| hex | 0.4.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hex/0.4.3 |
| hex-literal | 1.1.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hex-literal/1.1.0 |
| hkdf | 0.13.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hkdf/0.13.0 |
| hmac | 0.12.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hmac/0.12.1 |
| hmac | 0.13.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hmac/0.13.0 |
| http | 1.6.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/http/1.6.0 |
| http-body | 1.1.0 | MIT | `LICENSE` | https://crates.io/crates/http-body/1.1.0 |
| http-body-util | 0.1.5 | MIT | `LICENSE` | https://crates.io/crates/http-body-util/0.1.5 |
| httparse | 1.10.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/httparse/1.10.1 |
| hybrid-array | 0.4.16 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/hybrid-array/0.4.16 |
| hyper | 1.13.1 | MIT | `LICENSE` | https://crates.io/crates/hyper/1.13.1 |
| hyper-rustls | 0.27.11 | Apache-2.0 OR ISC OR MIT | `LICENSE-APACHE`, `LICENSE-ISC`, `LICENSE-MIT` | https://crates.io/crates/hyper-rustls/0.27.11 |
| hyper-util | 0.1.22 | MIT | `LICENSE` | https://crates.io/crates/hyper-util/0.1.22 |
| icu_collections | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_collections/2.4.0 |
| icu_locale_core | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_locale_core/2.4.0 |
| icu_normalizer | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_normalizer/2.4.0 |
| icu_normalizer_data | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_normalizer_data/2.4.0 |
| icu_properties | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_properties/2.4.0 |
| icu_properties_data | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_properties_data/2.4.0 |
| icu_provider | 2.4.0 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/icu_provider/2.4.0 |
| idna | 1.1.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/idna/1.1.0 |
| idna_adapter | 1.2.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/idna_adapter/1.2.2 |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/indexmap/2.14.2 |
| inout | 0.1.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/inout/0.1.4 |
| inout | 0.2.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/inout/0.2.6 |
| ipnet | 2.12.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ipnet/2.12.3 |
| ironrdp | 0.19.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp/0.19.0 |
| ironrdp-async | 0.14.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-async/0.14.0 |
| ironrdp-bulk | 0.2.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-bulk/0.2.0 |
| ironrdp-cfg | 0.5.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-cfg/0.5.0 |
| ironrdp-client | 0.3.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-client/0.3.0 |
| ironrdp-cliprdr | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-cliprdr/0.10.0 |
| ironrdp-cliprdr-native | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-cliprdr-native/0.10.0 |
| ironrdp-connector | 0.14.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-connector/0.14.0 |
| ironrdp-core | 0.3.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-core/0.3.1 |
| ironrdp-displaycontrol | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-displaycontrol/0.12.0 |
| ironrdp-dvc | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-dvc/0.11.0 |
| ironrdp-echo | 0.7.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-echo/0.7.0 |
| ironrdp-egfx | 0.6.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-egfx/0.6.0 |
| ironrdp-error | 0.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-error/0.2.1 |
| ironrdp-graphics | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-graphics/0.12.0 |
| ironrdp-input | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-input/0.10.0 |
| ironrdp-mstsgu | 0.1.2 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-mstsgu/0.1.2 |
| ironrdp-pdu | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-pdu/0.12.0 |
| ironrdp-propertyset | 0.1.1 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-propertyset/0.1.1 |
| ironrdp-rail | 0.4.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-rail/0.4.0 |
| ironrdp-rdcleanpath | 0.3.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-rdcleanpath/0.3.1 |
| ironrdp-rdpeai | 0.4.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-rdpeai/0.4.0 |
| ironrdp-rdpei | 0.4.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-rdpei/0.4.0 |
| ironrdp-rdpemsc | 0.2.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-rdpemsc/0.2.0 |
| ironrdp-rdpsec | 0.1.0 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-rdpsec/0.1.0 |
| ironrdp-rdpsnd | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-rdpsnd/0.12.0 |
| ironrdp-rdpsnd-native | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | `vendor/ironrdp-rdpsnd-native/` in this repository |
| ironrdp-session | 0.15.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-session/0.15.0 |
| ironrdp-str | 0.2.2 | MIT OR Apache-2.0 | **no licence file in the package** | https://crates.io/crates/ironrdp-str/0.2.2 |
| ironrdp-svc | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-svc/0.11.0 |
| ironrdp-tls | 0.3.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | `vendor/ironrdp-tls/` in this repository |
| ironrdp-tokio | 0.14.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ironrdp-tokio/0.14.0 |
| iso7816 | 0.1.4 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/iso7816/0.1.4 |
| iso7816-tlv | 0.4.4 | ISC | `LICENCE` | https://crates.io/crates/iso7816-tlv/0.4.4 |
| itoa | 1.0.19 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/itoa/1.0.19 |
| keccak | 0.2.4 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/keccak/0.2.4 |
| kem | 0.3.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/kem/0.3.0 |
| libc | 0.2.191 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/libc/0.2.191 |
| libloading | 0.8.9 | ISC | `LICENSE` | https://crates.io/crates/libloading/0.8.9 |
| libz-sys | 1.1.33 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/libz-sys/1.1.33 |
| litemap | 0.8.3 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/litemap/0.8.3 |
| log | 0.4.35 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/log/0.4.35 |
| mach2 | 0.5.0 | BSD-2-Clause OR MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-BSD`, `LICENSE-MIT` | https://crates.io/crates/mach2/0.5.0 |
| md-5 | 0.10.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/md-5/0.10.6 |
| md-5 | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/md-5/0.11.0 |
| md4 | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/md4/0.11.0 |
| md5 | 0.8.1 | Apache-2.0 OR MIT | `LICENSE.md` | https://crates.io/crates/md5/0.8.1 |
| memchr | 2.8.3 | Unlicense OR MIT | `COPYING`, `LICENSE-MIT`, `UNLICENSE` | https://crates.io/crates/memchr/2.8.3 |
| minimal-lexical | 0.2.1 | MIT/Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT`, `LICENSE.md` | https://crates.io/crates/minimal-lexical/0.2.1 |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | `LICENSE`, `LICENSE-APACHE.md`, `LICENSE-MIT.md`, `LICENSE-ZLIB.md` | https://crates.io/crates/miniz_oxide/0.9.1 |
| mio | 1.2.6 | MIT | `LICENSE` | https://crates.io/crates/mio/1.2.6 |
| ml-kem | 0.3.8 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ml-kem/0.3.8 |
| module-lattice | 0.2.7 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/module-lattice/0.2.7 |
| nix | 0.31.4 | MIT | `LICENSE` | https://crates.io/crates/nix/0.31.4 |
| nom | 7.1.3 | MIT | `LICENSE` | https://crates.io/crates/nom/7.1.3 |
| num-bigint | 0.4.8 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/num-bigint/0.4.8 |
| num-bigint | 0.5.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/num-bigint/0.5.1 |
| num-conv | 0.2.2 | MIT OR Apache-2.0 | `LICENSE-Apache`, `LICENSE-MIT` | https://crates.io/crates/num-conv/0.2.2 |
| num-integer | 0.1.47 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/num-integer/0.1.47 |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/num-traits/0.2.19 |
| objc2 | 0.6.5 | MIT | **no licence file in the package** | https://crates.io/crates/objc2/0.6.5 |
| objc2-audio-toolbox | 0.3.2 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/objc2-audio-toolbox/0.3.2 |
| objc2-avf-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/objc2-avf-audio/0.3.2 |
| objc2-core-audio | 0.3.2 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/objc2-core-audio/0.3.2 |
| objc2-core-audio-types | 0.3.2 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/objc2-core-audio-types/0.3.2 |
| objc2-core-foundation | 0.3.2 | Zlib OR Apache-2.0 OR MIT | **no licence file in the package** | https://crates.io/crates/objc2-core-foundation/0.3.2 |
| objc2-encode | 4.1.0 | MIT | **no licence file in the package** | https://crates.io/crates/objc2-encode/4.1.0 |
| objc2-foundation | 0.3.2 | MIT | **no licence file in the package** | https://crates.io/crates/objc2-foundation/0.3.2 |
| oid | 0.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/oid/0.2.1 |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/once_cell/1.21.4 |
| opaque-debug | 0.3.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/opaque-debug/0.3.1 |
| openssl-probe | 0.2.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/openssl-probe/0.2.2 |
| p256 | 0.14.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/p256/0.14.0 |
| p384 | 0.14.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/p384/0.14.0 |
| p521 | 0.14.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/p521/0.14.1 |
| password-hash | 0.5.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/password-hash/0.5.0 |
| pbkdf2 | 0.13.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pbkdf2/0.13.0 |
| pem-rfc7468 | 1.0.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pem-rfc7468/1.0.0 |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/percent-encoding/2.3.2 |
| picky | 7.0.0-rc.31 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/picky/7.0.0-rc.31 |
| picky-asn1 | 0.10.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/picky-asn1/0.10.3 |
| picky-asn1-der | 0.5.9 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/picky-asn1-der/0.5.9 |
| picky-asn1-x509 | 0.16.2 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/picky-asn1-x509/0.16.2 |
| picky-krb | 0.13.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/picky-krb/0.13.3 |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pin-project-lite/0.2.19 |
| pin-utils | 0.1.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pin-utils/0.1.1 |
| pkcs1 | 0.8.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pkcs1/0.8.0 |
| pkcs5 | 0.8.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pkcs5/0.8.1 |
| pkcs8 | 0.11.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/pkcs8/0.11.0 |
| poly1305 | 0.9.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/poly1305/0.9.1 |
| polyval | 0.6.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/polyval/0.6.2 |
| polyval | 0.7.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/polyval/0.7.3 |
| portpicker | 0.1.1 | Unlicense | `LICENSE` | https://crates.io/crates/portpicker/0.1.1 |
| potential_utf | 0.1.6 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/potential_utf/0.1.6 |
| powerfmt | 0.2.1 | MIT OR Apache-2.0 | `LICENSE-Apache`, `LICENSE-MIT` | https://crates.io/crates/powerfmt/0.2.1 |
| ppv-lite86 | 0.2.21 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ppv-lite86/0.2.21 |
| primefield | 0.14.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/primefield/0.14.0 |
| primeorder | 0.14.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/primeorder/0.14.0 |
| radium | 0.7.0 | MIT | `LICENSE.txt` | https://crates.io/crates/radium/0.7.0 |
| rand | 0.10.5 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand/0.10.5 |
| rand | 0.8.8 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand/0.8.8 |
| rand | 0.9.5 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand/0.9.5 |
| rand_chacha | 0.3.1 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand_chacha/0.3.1 |
| rand_chacha | 0.9.0 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand_chacha/0.9.0 |
| rand_core | 0.10.1 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand_core/0.10.1 |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand_core/0.6.4 |
| rand_core | 0.9.5 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rand_core/0.9.5 |
| rc2 | 0.9.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rc2/0.9.0 |
| rc4 | 0.2.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rc4/0.2.0 |
| reqwest | 0.13.5 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/reqwest/0.13.5 |
| rfc6979 | 0.6.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rfc6979/0.6.0 |
| ring | 0.17.14 | Apache-2.0 AND ISC | `LICENSE`, `LICENSE-BoringSSL`, `LICENSE-other-bits` | https://crates.io/crates/ring/0.17.14 |
| ringbuf | 0.5.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ringbuf/0.5.3 |
| rsa | 0.10.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rsa/0.10.0 |
| russh | 0.67.1 | Apache-2.0 | **no licence file in the package** | https://crates.io/crates/russh/0.67.1 |
| russh-cryptovec | 0.66.2 | Apache-2.0 | **no licence file in the package** | https://crates.io/crates/russh-cryptovec/0.66.2 |
| russh-util | 0.66.0 | Apache-2.0 | **no licence file in the package** | https://crates.io/crates/russh-util/0.66.0 |
| rusticata-macros | 4.1.0 | MIT/Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rusticata-macros/4.1.0 |
| rustls | 0.23.49 | Apache-2.0 OR ISC OR MIT | `LICENSE-APACHE`, `LICENSE-ISC`, `LICENSE-MIT` | https://crates.io/crates/rustls/0.23.49 |
| rustls-native-certs | 0.8.5 | Apache-2.0 OR ISC OR MIT | `LICENSE`, `LICENSE-APACHE`, `LICENSE-ISC`, `LICENSE-MIT` | https://crates.io/crates/rustls-native-certs/0.8.5 |
| rustls-pki-types | 1.16.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rustls-pki-types/1.16.0 |
| rustls-platform-verifier | 0.7.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/rustls-platform-verifier/0.7.1 |
| rustls-webpki | 0.103.17 | ISC | `LICENSE` | https://crates.io/crates/rustls-webpki/0.103.17 |
| safe_arch | 0.7.4 | Zlib OR Apache-2.0 OR MIT | `LICENSE-APACHE.md`, `LICENSE-MIT.md`, `LICENSE-ZLIB.md` | https://crates.io/crates/safe_arch/0.7.4 |
| salsa20 | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/salsa20/0.11.0 |
| scrypt | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/scrypt/0.12.0 |
| sec1 | 0.8.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sec1/0.8.1 |
| secrecy | 0.10.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/secrecy/0.10.3 |
| security-framework | 3.7.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/security-framework/3.7.0 |
| security-framework-sys | 2.17.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/security-framework-sys/2.17.0 |
| serde | 1.0.230 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/serde/1.0.230 |
| serde_bytes | 0.11.19 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/serde_bytes/0.11.19 |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/serde_core/1.0.230 |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/serde_json/1.0.157 |
| sha1 | 0.10.7 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sha1/0.10.7 |
| sha1 | 0.11.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sha1/0.11.0 |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sha2/0.10.9 |
| sha2 | 0.11.3 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sha2/0.11.3 |
| sha3 | 0.12.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sha3/0.12.0 |
| shake | 0.1.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/shake/0.1.0 |
| signature | 3.0.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/signature/3.0.0 |
| simd-adler32 | 0.3.10 | MIT | `LICENSE.md` | https://crates.io/crates/simd-adler32/0.3.10 |
| slab | 0.4.12 | MIT | `LICENSE` | https://crates.io/crates/slab/0.4.12 |
| smallvec | 1.16.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/smallvec/1.16.6 |
| socket2 | 0.5.10 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/socket2/0.5.10 |
| socket2 | 0.6.7 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/socket2/0.6.7 |
| spki | 0.8.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/spki/0.8.1 |
| sponge-cursor | 0.1.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sponge-cursor/0.1.0 |
| ssh-cipher | 0.4.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ssh-cipher/0.4.0 |
| ssh-encoding | 0.4.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ssh-encoding/0.4.3 |
| ssh-key | 0.7.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/ssh-key/0.7.1 |
| sspi | 0.24.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/sspi/0.24.0 |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/stable_deref_trait/1.2.1 |
| subtle | 2.6.1 | BSD-3-Clause | `LICENSE` | https://crates.io/crates/subtle/2.6.1 |
| sync_wrapper | 1.0.3 | Apache-2.0 | `LICENSE` | https://crates.io/crates/sync_wrapper/1.0.3 |
| tap | 1.0.1 | MIT | `LICENSE.txt` | https://crates.io/crates/tap/1.0.1 |
| thiserror | 1.0.69 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/thiserror/1.0.69 |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/thiserror/2.0.21 |
| time | 0.3.55 | MIT OR Apache-2.0 | `LICENSE-Apache`, `LICENSE-MIT` | https://crates.io/crates/time/0.3.55 |
| time-core | 0.1.9 | MIT OR Apache-2.0 | `LICENSE-Apache`, `LICENSE-MIT` | https://crates.io/crates/time-core/0.1.9 |
| tinystr | 0.8.5 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/tinystr/0.8.5 |
| tokio | 1.54.1 | MIT | `LICENSE` | https://crates.io/crates/tokio/1.54.1 |
| tokio-rustls | 0.26.6 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/tokio-rustls/0.26.6 |
| tokio-socks | 0.5.3 | MIT | `LICENSE` | https://crates.io/crates/tokio-socks/0.5.3 |
| tokio-tungstenite | 0.29.0 | MIT | `LICENSE` | https://crates.io/crates/tokio-tungstenite/0.29.0 |
| tokio-util | 0.7.20 | MIT | `LICENSE` | https://crates.io/crates/tokio-util/0.7.20 |
| tower | 0.5.3 | MIT | `LICENSE` | https://crates.io/crates/tower/0.5.3 |
| tower-http | 0.6.11 | MIT | `LICENSE` | https://crates.io/crates/tower-http/0.6.11 |
| tower-layer | 0.3.3 | MIT | `LICENSE` | https://crates.io/crates/tower-layer/0.3.3 |
| tower-service | 0.3.3 | MIT | `LICENSE` | https://crates.io/crates/tower-service/0.3.3 |
| tracing | 0.1.44 | MIT | `LICENSE` | https://crates.io/crates/tracing/0.1.44 |
| tracing-core | 0.1.36 | MIT | `LICENSE` | https://crates.io/crates/tracing-core/0.1.36 |
| try-lock | 0.2.5 | MIT | `LICENSE` | https://crates.io/crates/try-lock/0.2.5 |
| tungstenite | 0.29.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/tungstenite/0.29.0 |
| typenum | 1.20.1 | MIT OR Apache-2.0 | `LICENSE`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/typenum/1.20.1 |
| unicode-width | 0.2.3 | MIT OR Apache-2.0 | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/unicode-width/0.2.3 |
| universal-hash | 0.5.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/universal-hash/0.5.1 |
| universal-hash | 0.6.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/universal-hash/0.6.1 |
| untrusted | 0.9.0 | ISC | `LICENSE.txt` | https://crates.io/crates/untrusted/0.9.0 |
| url | 2.5.9 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/url/2.5.9 |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/utf8_iter/1.1.0 |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | `COPYRIGHT`, `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/utf_types/1.0.0 |
| uuid | 1.29.3 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/uuid/1.29.3 |
| vt100 | 0.18.1 | MIT | `LICENSE` | https://crates.io/crates/vt100/0.18.1 |
| vte | 0.15.0 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/vte/0.15.0 |
| want | 0.3.2 | MIT | `LICENSE` | https://crates.io/crates/want/0.3.2 |
| web-time | 1.1.0 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/web-time/1.1.0 |
| wide | 0.7.33 | Zlib OR Apache-2.0 OR MIT | `LICENSE-ZLIB.md` | https://crates.io/crates/wide/0.7.33 |
| widestring | 1.2.1 | MIT OR Apache-2.0 | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/widestring/1.2.1 |
| winscard | 0.5.0 | MIT/Apache-2.0 | **no licence file in the package** | https://crates.io/crates/winscard/0.5.0 |
| wnaf | 0.14.1 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/wnaf/0.14.1 |
| writeable | 0.6.4 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/writeable/0.6.4 |
| wyz | 0.5.1 | MIT | `LICENSE.txt` | https://crates.io/crates/wyz/0.5.1 |
| x25519-dalek | 3.0.0 | BSD-3-Clause | `LICENSE` | https://crates.io/crates/x25519-dalek/3.0.0 |
| x509-cert | 0.3.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/x509-cert/0.3.2 |
| yoke | 0.8.4 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/yoke/0.8.4 |
| yuv | 0.8.23 | BSD-3-Clause OR Apache-2.0 | `LICENSE-APACHE.md`, `LICENSE.md` | https://crates.io/crates/yuv/0.8.23 |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-BSD`, `LICENSE-MIT` | https://crates.io/crates/zerocopy/0.8.66 |
| zerofrom | 0.1.8 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/zerofrom/0.1.8 |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | `LICENSE-APACHE`, `LICENSE-MIT` | https://crates.io/crates/zeroize/1.9.2 |
| zerotrie | 0.2.5 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/zerotrie/0.2.5 |
| zerovec | 0.11.9 | Unicode-3.0 | `LICENSE` | https://crates.io/crates/zerovec/0.11.9 |
| zmij | 1.0.23 | MIT | `LICENSE-MIT` | https://crates.io/crates/zmij/1.0.23 |

## Packages in the Tailscale part

Go modules linked into `libtailnode.a` (`ios/Tailscale`). The app has their full texts, in
`ios/RustRemote/TailscaleLicences.txt`; `ios/Tailscale/build.sh licences` writes that file from the modules
themselves and stops if one has no licence.

| Package | Version | Licence | Licence text | Source |
|---|---|---|---|---|
| filippo.io/edwards25519 | v1.2.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/filippo.io/edwards25519@v1.2.0 |
| github.com/fxamacker/cbor/v2 | v2.9.3 | MIT | `LICENSE` | https://pkg.go.dev/github.com/fxamacker/cbor/v2@v2.9.3 |
| github.com/gaissmai/bart | v0.29.0 | MIT | `LICENSE` | https://pkg.go.dev/github.com/gaissmai/bart@v0.29.0 |
| github.com/go-json-experiment/json | v0.0.0-20260820222146-c27c302e5fc3 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/github.com/go-json-experiment/json@v0.0.0-20260820222146-c27c302e5fc3 |
| github.com/golang/groupcache | v0.0.0-20241129210726-2c02b8208cf8 | Apache-2.0 | `LICENSE` | https://pkg.go.dev/github.com/golang/groupcache@v0.0.0-20241129210726-2c02b8208cf8 |
| github.com/google/btree | v1.1.3 | Apache-2.0 | `LICENSE` | https://pkg.go.dev/github.com/google/btree@v1.1.3 |
| github.com/hdevalence/ed25519consensus | v0.2.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/github.com/hdevalence/ed25519consensus@v0.2.0 |
| github.com/huin/goupnp | v1.3.0 | BSD-2-Clause | `LICENSE` | https://pkg.go.dev/github.com/huin/goupnp@v1.3.0 |
| github.com/klauspost/compress | v1.20.2 | BSD-3-Clause AND Apache-2.0 AND MIT | `LICENSE` | https://pkg.go.dev/github.com/klauspost/compress@v1.20.2 |
| github.com/tailscale/libtailscale | 6e39932dde8b | BSD-3-Clause | `LICENSE` | https://github.com/tailscale/libtailscale |
| github.com/tailscale/peercred | v0.0.0-20250107143737-35a0c7bd7edc | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/github.com/tailscale/peercred@v0.0.0-20250107143737-35a0c7bd7edc |
| github.com/tailscale/wireguard-go | v0.0.0-20261121000637-a8c4fbf26d6c | MIT | `LICENSE` | https://pkg.go.dev/github.com/tailscale/wireguard-go@v0.0.0-20261121000637-a8c4fbf26d6c |
| github.com/x448/float16 | v0.8.4 | MIT | `LICENSE` | https://pkg.go.dev/github.com/x448/float16@v0.8.4 |
| go4.org/mem | v0.0.0-20240501181205-ae6ca9944745 | Apache-2.0 | `LICENSE` | https://pkg.go.dev/go4.org/mem@v0.0.0-20240501181205-ae6ca9944745 |
| go4.org/netipx | v0.0.0-20260823151212-3075585bcbeb | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/go4.org/netipx@v0.0.0-20260823151212-3075585bcbeb |
| golang.org/x/crypto | v0.59.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/crypto@v0.59.0 |
| golang.org/x/exp | v0.0.0-20260908205506-85c1c2202aba | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/exp@v0.0.0-20260908205506-85c1c2202aba |
| golang.org/x/net | v0.62.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/net@v0.62.0 |
| golang.org/x/sync | v0.25.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/sync@v0.25.0 |
| golang.org/x/sys | v0.50.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/sys@v0.50.0 |
| golang.org/x/term | v0.48.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/term@v0.48.0 |
| golang.org/x/text | v0.44.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/text@v0.44.0 |
| golang.org/x/time | v0.16.0 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/golang.org/x/time@v0.16.0 |
| gvisor.dev/gvisor | v0.0.0-20261117040555-0303b2605d5e | Apache-2.0 | `LICENSE` | https://pkg.go.dev/gvisor.dev/gvisor@v0.0.0-20261117040555-0303b2605d5e |
| tailscale.com | v1.106.3 | BSD-3-Clause | `LICENSE` | https://pkg.go.dev/tailscale.com@v1.106.3 |
| Go | go1.27.5 | BSD-3-Clause | `LICENSE` | https://go.dev |

## No licence file in the package

Take the standard text of the named licence, with the copyright line from the project's own repository.

- `block2` 0.6.2: MIT, https://github.com/madsmtm/objc2
- `dasp_sample` 0.11.0: MIT OR Apache-2.0, https://github.com/rustaudio/sample.git
- `dispatch2` 0.3.1: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `ironrdp-bulk` 0.2.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-cfg` 0.5.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-client` 0.3.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-echo` 0.7.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-mstsgu` 0.1.2: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-propertyset` 0.1.1: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-rail` 0.4.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-rdpeai` 0.4.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-rdpei` 0.4.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-rdpemsc` 0.2.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-rdpsec` 0.1.0: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `ironrdp-str` 0.2.2: MIT OR Apache-2.0, https://github.com/Devolutions/IronRDP
- `objc2` 0.6.5: MIT, https://github.com/madsmtm/objc2
- `objc2-audio-toolbox` 0.3.2: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `objc2-avf-audio` 0.3.2: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `objc2-core-audio` 0.3.2: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `objc2-core-audio-types` 0.3.2: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `objc2-core-foundation` 0.3.2: Zlib OR Apache-2.0 OR MIT, https://github.com/madsmtm/objc2
- `objc2-encode` 4.1.0: MIT, https://github.com/madsmtm/objc2
- `objc2-foundation` 0.3.2: MIT, https://github.com/madsmtm/objc2
- `russh` 0.67.1: Apache-2.0, https://github.com/warp-tech/russh
- `russh-cryptovec` 0.66.2: Apache-2.0, https://github.com/warp-tech/russh
- `russh-util` 0.66.0: Apache-2.0, https://github.com/warp-tech/russh
- `winscard` 0.5.0: MIT/Apache-2.0, https://github.com/devolutions/sspi-rs
