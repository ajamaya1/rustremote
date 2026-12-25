# Architecture

One Rust package, `rustremote`: a library, two programs, and (on the `ipad` branch) a SwiftUI app that links the library. Paths below are on `next` unless a section says `ipad`.

| Part | Path | What it is |
|---|---|---|
| Library | `src/lib.rs` and the modules beside it | VNC, live video, and rules shared by platforms. No app window. |
| `rustremote` | `src/bin/rustremote/` | The desktop app (egui). |
| `rustvnc` | `src/bin/rustvnc.rs` | Command-line VNC viewer. |
| iPad app | `ios/` | SwiftUI screens over the library's C interface. |

The app's visible name comes from `rustremote::NAME`. Folders, keychain and credential names, the update address and file formats stay `RustRemote`.

## Library

| Module | What it does |
|---|---|
| `rfb` | VNC protocol: handshake, logins, messages to the server. |
| `net` | Reader and writer threads; keeps the framebuffer up to date. |
| `session` | Runs a VNC or live session and reconnects it. No UI. |
| `decode` | Raw, CopyRect, Hextile, ZRLE and cursor decoding, with size limits. |
| `pace` | When to ask for the next picture. |
| `tuning` | Quality profiles for slow links. |
| `login` | Time limit for a login, and stopping one. |
| `viewer` | The separate VNC window (`rustvnc`), and address and peer checks. |
| `hp` | Live video (below). |
| `keys` | Windows keys to VNC key codes. |
| `prompt` | Console questions for `rustvnc`. |
| `osc_cap` | Cuts off endless terminal window titles. |
| `nearby` | Bonjour search for computers on the local network. |
| `tailnet` | Which Tailscale computers are listed and how to connect. Also reads the list from Tailscale's web API with a key; no app uses that part now. |
| `via` | iPad only: connections through the Tailscale device inside the app (`ios/Tailscale`). The rest of the code gets an ordinary socket. |
| `sync` | Sync between the owner's devices: items and merging (`book`, `desk`), encrypted store (`shelf`), list of devices (`roster`), connection (`wire`), threads (`service`), Tailscale list for an iPad (`network`). No screen code. |
| `policy`, `policy_mac` | Rules an administrator enforces (registry, or Mac profile). |
| `mac_menu` | The Mac menu bar, Dock icon, closing and quitting. |
| `harden` | Process protections for both programs. |

## Desktop app (`src/bin/rustremote`)

| Module | What it does |
|---|---|
| `main` | Start-up; also the `--vnc-viewer` and SSH password-helper modes; one copy per data folder. |
| `app` | The window: session list, editor, tabs, connecting. |
| `app/own_windows` | A session moved into a window of its own. |
| `tabs` | The `TabSession` interface every tab implements, and redraw scheduling. |
| `vnc_tab` | VNC and live video in a tab. |
| `rdp_embed` | Windows RDP tab (Microsoft's ActiveX control). |
| `rdp_iron`, `rdp_engine`, `rdp_h264` | Mac RDP tab, its connection thread, and H.264 through VideoToolbox. |
| `term_tab`, `conpty`, `pty_unix` | SSH terminal tab over a pseudo console (Windows) or terminal (Mac). |
| `cloudpc`, `cloudpc_mac`, `cloud_rules` | Windows 365 web client and the rules both share. |
| `launch` | Checks settings; starts separate-window sessions (viewer, mstsc, FreeRDP, SSH window). |
| `winrdp` | Hands a login to `mstsc`. |
| `store` | Saved sessions, shared logins, settings; the data folder. |
| `vault`, `vault_ui` | The encrypted file, and its screens and auto-lock. |
| `secrets` | Where each password is kept. |
| `ssh_key` (library), `ssh_agent`, `ssh_key_ui` | SSH keys in the vault: reading, making and signing; the small agent that offers one key to `ssh`; the screen for it. |
| `pw_ui`, `app/logins` | Password managers on screen; "Fill login" and connecting with linked logins. |
| `fill_keys` | Which keys make a text, for the Windows RDP control. |
| `passkey`, `enclave.swift` | Windows Hello and security keys; Mac Secure Enclave. |
| `transfer` | Export and import. |
| `audit` | The security log. |
| `update` | Check for updates. |
| `tailscale`, `nearby` | The two lists in the side panel. |
| `sync_vault`, `sync_ui`, `announce` | Sync: the link to the vault, Settings > Your devices, and the Bonjour announcement while a code is shown. |
| `theme`, `fonts` | Every colour and size; the system font. |
| `mac_app`, `macwindow` | The Mac menu and window behaviour. |
| `wintitle`, `wincursor`, `winsec` | Tabs in the Windows title bar; the remote pointer as a real cursor; permissions and system paths. |

`vendor/ironrdp-rdpsnd-native` is the published crate with Opus off by default. `vendor/keepass` is the published crate with limits against hostile files. `vendor/spake2` is the published crate on a newer `curve25519-dalek`; its own tests passed (known answers included).

## From click to picture

All protocols start the same way (`app.rs`): `connect` brings an open tab to the front, or `connect_with` finds the saved login (vault) or asks. `launch` applies administrator rules (`launch::enforce`), validates the settings, writes `session.opened` to the log, and `open_tab` builds a `TabSession`. With "open in tabs" off, `launch::launch_vnc`, `launch_rdp` or `launch_ssh` starts a separate process instead. Live video, and every session on a Mac, always use tabs.

**VNC.** `VncTab::start` spawns a thread: `session::connector_with` connects, checks that the address is private (unless allowed) and runs `rfb::handshake_within`. `session::start` runs a supervisor; `net::spawn_reader` reads messages, `decode` fills the shared framebuffer, and `pace` decides when to ask again. The tab is woken, copies changed areas into an egui texture and draws it. Input becomes RFB bytes and goes out on the writer thread. A dropped link reconnects for up to 10 minutes.

**Live video (`src/hp`).** Same start, but the connector calls `hp::connect_within`: `auth` logs in with a Mac account (SRP), `record` encrypts the TCP control channel, `link` handles layout, input, clipboard and pointer, and `media` asks for video. The video arrives over UDP: `srtp` decrypts, `order` turns packets of horizontal strips into pictures, `play` decodes through `video` (`nvdec` or `winvideo` on Windows, `videotoolbox` on Apple) into the same framebuffer, and `feedback` reports back. A failure never falls back to plain VNC.

**RDP on Windows.** `rdp_embed::RdpTab` hosts the `MsTscAx` control in a child window of the app window. The password is given to the control in memory. Windows draws the picture itself. If the control doesn't accept the certificate or login rule, nothing connects.

**RDP on Mac.** `rdp_iron::RdpTab` starts `rdp_engine::run_session` on its own thread. IronRDP connects (TLS, Network Level Authentication, the certificate question), keeps a copy of the screen, and calls `wake`; the tab draws it and sends keys and mouse back.

**SSH.** `SshTab::start` runs the system's `ssh` in `conpty` or `pty_unix`, feeds the output to a `vt100` terminal and draws it. A saved password is typed only at the session's own host's prompt. In a separate Windows console window, `ssh` instead asks this program (as `SSH_ASKPASS`).

**Windows 365.** `cloudpc::CloudTab` shows Microsoft's web client in WebView2 (Windows) or a `WKWebView` (Mac) laid over the tab. The app never sees the password.

## Vault and secrets

- The data folder is `%APPDATA%\RustRemote` or `~/Library/Application Support/RustRemote` (`store::data_dir`).
- `vault.rrv` holds sessions, shared logins, settings and saved passwords: AES-256-GCM, key from Argon2id. Version `RRV2` wraps a random key once per way in (passkeys, password, password with recovery code). `vault.rrv.bak` is the previous save.
- "Unlock with Windows" keeps the key in `vault.rrv.dpapi` (DPAPI). "Unlock with this Mac" uses a key in the login keychain.
- `secrets`: `session:` and `credential:` passwords are in the vault. `temp:` entries, for the SSH password helper, go in Windows Credential Manager and are removed afterwards.
- Also in the data folder: `security.log`, `rdp-known-pcs.txt` (Mac RDP certificates).

## C interface and iPad app (branch `ipad`)

On `ipad`, `store`, `vault`, `secrets`, `passkey`, `audit` and `winsec` have moved from the desktop app into the library, `viewer`'s connection checks into `connect`, and the windowing packages are left out of iOS builds. New there:

| Path | What it does |
|---|---|
| `src/ffi_sync.rs` | The C calls for "Your devices" (`rr_sync_...`): the iPad joins and calls, it never listens. |
| `src/ffi.rs`, `ios/Core/rustremote.h` | The C interface (`rr_...`): vault, sessions, import, Tailscale, nearby computers, and a connected screen. |
| `src/unlock.rs` | Recovery codes as typed, and waits after wrong passwords. |
| `src/remote/` | One `Remote` interface the app sees for RDP and SSH (VNC is in `ffi.rs`). |
| `src/rdp_core/` | Remote Desktop without screen code, on IronRDP. |
| `src/ssh_core/` | SSH built in (`russh`), since an iPad can't run `ssh`. |
| `vendor/ironrdp-tls` | Changed so iOS checks certificates. |

Rules of the C interface: input is only read during the call; returned buffers are freed with `rr_bytes_free`, which wipes them; connections are numbers, not pointers; a panic never crosses; saved passwords go in and never come out.

The layers, top to bottom:

1. `ios/RustRemote/`: SwiftUI screens (lock, list, editor, settings, connection, Tailscale). `TailscaleDevice.swift` runs the small Tailscale device in `ios/Tailscale` (Go, see [BUILDING-TAILSCALE.md](BUILDING-TAILSCALE.md)).
2. `ios/SessionView/`: a Swift package with the remote picture, terminal, key bar and all touch, Pencil, mouse and keyboard handling. It knows no protocol (see its README).
3. `ios/RustRemote/Core.swift`: the only place that calls C.
4. `librustremote.a`, built by `ios/build-core.sh`.

`design/` is not in the repository; comments that mention `design/mac.html` refer to a local mock-up.

## Tests

| Kind | Where | Notes |
|---|---|---|
| Unit | `#[cfg(test)]` in the modules, plus `hp/tests.rs`, `hp/fuzz.rs`, `*_tests.rs` | Includes a stand-in Mac for live video and, on Mac, a real RDP server inside the test. |
| Integration | `tests/` | Fake VNC server (`protocol`), slow and dropping links (`high_latency`, `smooth`), hostile data (`fuzz_*`), the SSH password helper (`askpass`), the Mac menu (`mac_menu`). |
| Real windows | `app/own_windows_tests.rs`, `cloudpc_mac_tests.rs`, `rdp_embed.rs` | Some are `#[ignore]` (open windows, need internet or show dialogs). |
| Pictures | `shots.rs` | Every screen, light and dark, drawn without a window. |
| Measurements | `speed_tests.rs`, `tests/speed.rs`, other `#[ignore]` tests | Not pass or fail. |
| iPad (`ipad`) | `tests/rdp_core.rs`, `tests/ssh.rs`, `ios/SessionView/Tests`, `ios/RustRemoteUITests` | |
| iPad walkthroughs (`ipad`) | `ios/Walkthrough/` | Scripted touches in the simulator, with screenshots. |

### Test-only environment variables

| Variable | Effect |
|---|---|
| `RUSTREMOTE_DATA_DIR` | Another data folder (also works for portable use). Tests must use a throwaway one. |
| `SKIP_HARDWARE_TESTS` | Tests needing a graphics card or the Remote Desktop control skip themselves. |
| `RR_SHOTS`, `RR_ONLY` | Save screen pictures to a folder; only names containing this. |
| `RR_WINDOWS` | Run the real-window picture run, saving here. |
| `RR_SCENE`, `RR_STATE` | Scene and window state for `whole_app` measurements. |
| `RR_DEMO_DIR` | `make_demo_vault` fills this folder for trying the app by hand. |
| `RR_STRIPS`, `RR_SCREEN`, `RR_DECODER` | Video file, screen size and decoder for live video tests. |
| `RR_MEASURE_ONLY` | `smooth` reports numbers without judging them. |
| `RR_LIVE`, `RR_TYPE`, `RR_MOUSE`, `RR_SAME`, `RR_CURSOR`, `RR_DRAWN`, `RR_NOSYNC` | Switches for the VNC tab measurement. |
| `WIDTH`, `PICTURES` | RDP graphics measurement. |

`RUSTREMOTE_APP_TEST`, `RUSTREMOTE_WINDOWS_TEST`, `RUSTREMOTE_SHOTS_CHILD` and `RUSTREMOTE_TEST_365` are set by tests for their own child processes; don't set them.
