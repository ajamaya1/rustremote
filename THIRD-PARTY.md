# Third-party credits

LabCommander (RustRemote in the code) is built from the packages below.

## OrchardScreen

The live video mode (`src/hp`) follows the protocol knowledge and the design of OrchardScreen, https://github.com/shenxianovo/OrchardScreen, used under this licence:

```text
MIT License

Copyright (c) 2026 shenxianovo

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

```

## Changed copies in `vendor/`

| Package | Licence | Change |
|---|---|---|
| `ironrdp-rdpsnd-native` 0.10 (Devolutions, IronRDP) | MIT or Apache-2.0 | Opus is off by default. Licence files are in the folder. |
| `keepass` 0.18.9 | MIT | Limits on unpacked size and nesting; command-line tools, merging and YubiKey support removed. The licence file is in the folder. |
| `spake2` 0.4.0 (RustCrypto) | MIT or Apache-2.0 | Uses `curve25519-dalek` 5.1 (RUSTSEC-2026-0620). Licence files are in the folder. |

The `ipad` branch also has a changed `ironrdp-tls` 0.3.2 (MIT or Apache-2.0), so that iOS checks certificates.

## Packages used directly

Versions are in `Cargo.lock`.

| Packages | Used for | Licence |
|---|---|---|
| `eframe` (egui) | Desktop windows and drawing | MIT or Apache-2.0 |
| `minifb`, `arboard`, `rpassword` | VNC viewer window, clipboard, console password | MIT or Apache-2.0 (`rpassword`: Apache-2.0) |
| `raw-window-handle`, `ttf-parser` | Window handles, font check | MIT or Apache-2.0 (also Zlib) |
| `aes`, `aes-gcm`, `argon2`, `blake2`, `des`, `hmac`, `md-5`, `sha1`, `sha2`, `num-bigint`, `rand`, `zeroize` | Encryption and logins | MIT or Apache-2.0 |
| `ed25519-dalek`, `x25519-dalek` | Release signature, vault passkeys | BSD-3-Clause |
| `anyhow`, `serde`, `serde_json`, `flate2`, `socket2`, `libc` | General | MIT or Apache-2.0 |
| `vt100` | SSH terminal | MIT |
| `keepass` | Reading KeePass files | MIT |
| `keyring`, `rfd` | Credential store, file dialogs | MIT or Apache-2.0; `rfd`: MIT |
| `windows`, `windows-core`, `windows-sys`, `webview2-com` | Windows interfaces, Windows 365 | MIT or Apache-2.0; `webview2-com`: MIT |
| `ironrdp`, `ironrdp-tls`, `ironrdp-egfx`, `ironrdp-cliprdr-native`, `tokio` | Remote Desktop outside Windows | MIT or Apache-2.0; `tokio`: MIT |
| `block2`, `objc2`, `objc2-app-kit`, `objc2-foundation`, `objc2-web-kit` | Mac menu and web view | MIT, some also Zlib or Apache-2.0 |
| `winresource` (build), `proptest`, `winit`, `ironrdp-server`, `async-trait` (tests) | Not shipped as features | MIT, Apache-2.0 |

The `ipad` branch adds `russh` (SSH built in).

## Everything else

Including indirect packages, Windows ships about 190 and Mac about 410. Their licences are all ones allowed in `deny.toml` (MIT, Apache-2.0, BSD, ISC, Zlib, BSL-1.0, Unlicense, Unicode-3.0, and others listed there). egui's built-in fonts are under OFL-1.1 and the Ubuntu Font Licence. The full list for each build is in the `sbom` files next to each [release](https://github.com/ajamaya1/rustremote/releases/latest), and `cargo deny list` prints it.
