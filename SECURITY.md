# LabCommander security

What the app does to protect your logins and sessions, how that lines up with NIST and CIS guidance, and what it doesn't cover.

The table describes the Windows version; [On a Mac](#on-a-mac) lists the differences.

This is a self-assessment. Nobody independent has audited or certified the app, and these frameworks mostly describe organisations and whole systems, so an app can only support them, not "comply" on its own.

## Recommended settings

1. Master password: four or more unrelated words (15+ characters), used nowhere else.
2. Add a passkey and turn on **Require the passkey**. Keep the recovery code on paper, away from the computer. Add a second passkey (such as a spare security key) if you can.
3. Leave the vault lock on and **Unlock with Windows** off. Otherwise, any program running as you can open the vault.
4. Keep auto-lock at 15 minutes or less, and **Lock the vault when Windows is locked** on.
5. RDP: if your servers have proper certificates, turn on **Only connect if the server's certificate is valid**.
6. VNC: only on your own network or through a VPN. For Macs, log in with the macOS account rather than a VNC password.
7. SSH: prefer key files to passwords. Read the host-key question the first time you connect.
8. Turn off **Share clipboard** for computers you don't fully trust.
9. Use an account with multi-factor sign-in on the servers themselves wherever you can.

## Control mapping

Status: **Yes** = built in and on by default. **Option** = there, but you choose. **Partly** = see the note.

| Topic | What LabCommander does | NIST SP 800-53 | CIS Controls v8 | Status |
|---|---|---|---|---|
| Encryption at rest | Everything in one AES-256-GCM file; key from Argon2id (64 MiB, 3 passes); weaker vaults are upgraded at unlock | SC-28, SC-12, SC-13 | 3.11 | Yes (not a FIPS-validated module) |
| File access | Vault, backup, Windows-unlock key and log readable only by your account and SYSTEM | AC-3, AC-6 | 3.3 | Yes |
| Password rules | New master passwords: 15+ characters, guessable ones refused, no composition rules, paste and "show" allowed (SP 800-63B) | IA-5(1), IA-6 | 5.2 | Yes |
| Two factors (optional) | With "Require the passkey", the vault's key is encrypted to a secret that only the passkey can compute, not just checked by the app. The way back is password plus a 125-bit recovery code | IA-2, IA-5(2) | 6 | Off until you turn it on |
| Export files | Same encryption as the vault, under their own password; needs the master password; can be turned off by policy | SC-28, AC-20 | 3.11 | Yes. The file isn't protected by the passkey, only by its password |
| Wrong passwords | After 3, each try waits longer, up to 60 s | AC-7 | 4.10 | Partly: restarting the app resets the wait. The slow key derivation is the real protection |
| Locking | After 15 idle minutes and when Windows locks; decrypted data and screens are dropped | AC-11 | 4.3 | Yes. Open sessions keep running, and VNC, SSH and Mac RDP tabs keep their own password in memory so they can reconnect |
| Password and passkey changes | The vault gets a new key and the backup file is replaced too, so an old password or a removed passkey opens nothing LabCommander keeps | IA-5 | 5.2 | Yes. Copies you made yourself still open with the old one |
| Secrets in memory | Passwords are wiped after use; crash reports leave out memory contents | SC-4, SI-11 | 3.11 | Partly: text boxes and Windows' own controls keep copies the app can't reach |
| Secrets on the move | Never on a command line, in an environment variable or in a file | IA-5(7) | 3.11 | Yes |
| RDP | Network Level Authentication offered first; unverified server = warning, or refusal; drives, printers, ports and smart cards not shared; if Windows doesn't take the certificate or login rule, nothing is connected | SC-8, SC-23, CM-7 | 3.10, 4.8, 12.6 | Yes; refusal is an option. The optional FreeRDP engine accepts the first certificate it sees without asking, and only refuses later changes |
| SSH | Unknown host keys always ask; SHA-1, DSA and 64-bit MACs off; agent not forwarded; saved password only typed at that host's own login prompt, within 2 minutes, and never through a jump host or proxy | SC-8, SC-23, IA-3 | 3.10, 12.6 | Yes |
| VNC | Public internet addresses refused unless you allow them; a Mac must prove that it knows your account before it gets the login (older Macs that can't are refused unless you allow it); weak key exchange refused | SC-8, AC-17 | 3.10, 12.6 | Partly: live video is encrypted (AES); the standard mode doesn't encrypt the screen |
| Password managers and Fill | A login is typed only when a person picks it, only into the session the box was opened for, and only if that connection and the window are still the same; never through the clipboard. Text with line breaks or control codes is refused. 1Password is asked through its own signed program, from its installers' places only, and approves with Touch ID or Windows Hello; KeePass files are only read, with size limits | IA-5(7), SC-4, SI-10 | 3.11 | Option. The typed text goes to whatever has the keyboard on the other computer: the app can't check that |
| Input from servers | Limits on screen, cursor, clipboard and unpacked size; random-data test; overflow checks in the release build | SI-10, SI-16, SC-5 | 16.10 | Yes |
| Input from settings | Host names and options that could inject commands or extra settings are refused; pasted control codes removed | SI-10 | 16.10 | Yes |
| Exploit protection | ASLR, DEP, Control Flow Guard, shadow stack; DLLs only from System32; no remote DLLs or legacy injection points | SI-16, CM-7 | 10.5 | Yes |
| Security log | Unlocks, failures, locks, setting changes and session starts/ends, in UTC, chained so edits show; no hosts, user names or passwords | AU-2, AU-3, AU-8, AU-9 | 8.2, 8.5 | Partly: the chain has no secret key, removed last lines or a removed file don't show, and the log isn't sent anywhere |
| Administrator policies | Group Policy / Intune, or a configuration profile on a Mac, can enforce locking, password saving, password manager, certificate, clipboard, VNC, SSH and update rules; users can't override them in the app | CM-6, CM-7 | 4.1 | Option |
| Updates | Installed only if the release's hash list is signed with the key built into the app and the download matches it; newer versions only; HTTPS from GitHub only | SI-7, CM-14 | 2.5 | Yes, can be turned off by policy. See [Releasing](docs/RELEASING.md) |
| Windows 365 | Microsoft's web client in Edge WebView2 (on a Mac: Apple's WebKit), https only, site name always shown, private by default; LabCommander never handles the password | IA-2, SC-8 | 6.3, 12.6 | Yes. A kept sign-in is stored by Edge (on a Mac: by macOS), outside the vault |
| Dependencies | Exact versions locked; `release.ps1` checks them against known vulnerabilities and writes a parts list and hashes; `cargo deny` checks licences and sources | CM-8, SI-2, SR-4 | 16.4, 16.5, 16.11 | Yes, whenever you run it |
| Testing | Automated tests for every item marked Yes that can be tested without a real server | SA-11 | 16.12 | Partly: no outside penetration test |

## On a Mac

- **Same**: the vault, password rules, locking, the log, VNC and SSH rules, input checks, locked dependency versions (`release-mac.sh` does the vulnerability check and parts list).
- **Closing the window** hides it; the app and its sessions keep running, and the vault still locks after the idle time.
- **Server input**: Remote Desktop pictures and live video are decoded by Apple's VideoToolbox.
- **File access**: the data folder and its files are readable only by your account (and administrators).
- **Locking**: follows the Mac's screen lock and switching users.
- **Unlock with this Mac** (off by default): the vault key is encrypted with a random key that sits in your login keychain. Neither the file nor the keychain entry opens the vault alone.
- **Passkey**: a key in the Secure Enclave, which never leaves it. macOS asks for Touch ID or the login password, so on a Mac without Touch ID the second factor is that Mac plus its login password.
- **RDP**: always TLS. Without Network Level Authentication nothing is sent, unless you allow it for that session. A certificate that can't be verified is shown with its fingerprint before any password is sent, remembered only if you say so, and a change is flagged. "Only connect if the certificate is valid" refuses outright. The list of trusted PCs (`rdp-known-pcs.txt`) holds hashed names. Drives, printers, smart cards and the microphone aren't shared.
- **Windows 365**: the same rules as on Windows, and the page also can't save or send files or use the microphone or camera. A kept sign-in is in your `Library/WebKit` folder: other programs running as you could read it. Deleting the session removes it.
- **Administrator policies** on a Mac: only values forced by a configuration profile count, never a user's own `defaults write`.
- **While an RDP session is open**, its password stays in memory, so the session can reconnect by itself. The RDP library keeps copies that the app can't wipe.
- **Exploit protection**: hardened runtime, address randomisation, no crash dumps, no debugger attachment.
- **Debug switches**: environment variables that weaken a library are removed when the app starts, also for the programs it starts: `SSLKEYLOGFILE` (writes connection keys to a file), `WEBVIEW2_*` (can open the Windows 365 page to other programs), the ones that redirect the Windows login (`SSPI_*`) or change the Remote Desktop code (`IRONRDP_*`), and on a Mac `SSL_CERT_FILE` and `SSL_CERT_DIR` (add trusted certificates). Proxy settings are followed.
- **Signing**: the app is only signed "ad hoc", so macOS can't show who made it.
- **RDP library**: IronRDP is young, and it is most of why the Mac build has about 410 packages where Windows has about 190. `heapless`, which it pulls in for smart cards (not used here), has advisories that no update can reach yet; they are listed, with the reason, in `deny.toml`.

## Sync between your devices

Off by default. Sessions, logins and passwords go directly between your own devices.

- **Network**: TCP port 27417, only on the computer's own Tailscale addresses, only while sync is on. A firewall may ask once; the app changes no rules. Limits on connections, sizes and time.
- **Who may connect**: only devices a person added. Adding uses an 8-digit code (3 tries, 5 minutes) with SPAKE2, then a Noise XXpsk0 handshake; after that both sides know each other's key and use Noise IK (X25519, ChaCha20-Poly1305, BLAKE2s). An unknown key gets no answer.
- **At rest**: every item is encrypted (AES-256-GCM) with a data key that is only inside the vaults, and signed (Ed25519) by the device that changed it. While the vault is locked a computer can store and pass on items, but not read or make any. Item sizes, times and device names are readable in the data folder, and someone with these files could check a guess at the name of a folder.
- **Removing a device** makes a new data key. The removed device keeps what it had. Nothing it says is believed any more, except that others are removed too: any device that ever belonged can lock out all others, but not read anything new or let anyone in. Each device has a limited share of the list of devices, so none can fill it.
- **SSH keys in the vault** are kept without their passphrase; the vault encrypts them. For a connection they are offered to the system's `ssh` by a small agent inside the app, which only signs logins with that one key and user name. It is never forwarded to another computer.
- **Not carried over**: passkeys, lock settings, trusted certificates and keys of computers, paths of key files, settings of password managers, the password of a KeePass file, and extra command options, which can start programs.
- **While a code is shown**, the computer's name and Tailscale address are announced on the local network through the system's Bonjour service.
- **For an iPad**, a computer also passes on the list of Tailscale computers it sees. It is kept in memory only and never decides which saved login is used.
- **Open**: `spake2` hasn't been independently audited. It runs on `curve25519-dalek` 5.1 here (`vendor/spake2`), without the fault of RUSTSEC-2026-0620.

## On an iPad

The iPad app is still on the `ipad` branch and in testing. It uses the same vault format and rules, opens it with Face ID or Touch ID through the Secure Enclave, locks when it leaves the screen and is covered in the app switcher. The iPad's passcode works in place of Face ID, and a face or finger added later works too, as on the Mac. The vault is left out of iCloud and computer backups unless the person turns that on. SSH is built in there (the `russh` library): a server's key is asked about once and a changed key ends the connection. For Tailscale it has a small device of its own in the user's network, made with Tailscale's library. It only connects out, sends no logs, and its key stays on the iPad; [what it opens and who can reach it](docs/BUILDING-TAILSCALE.md#safety). It has no in-app updater.

## Known gaps

- **The programs aren't code-signed**, so Windows can't show who published them (SI-7, CM-14). That needs a code-signing certificate.
- **Two-factor unlock is optional** (IA-2, CIS 6), and no policy can force it yet. Six-digit codes aren't offered: they can't help encrypt the file, so anyone with a copy of it could skip them.
- **Not FIPS 140 validated.** AES-256-GCM is an approved algorithm, but the library isn't a validated module, and Argon2id and BLAKE2 aren't on the approved list.
- **VNC's own login methods are old** (DES; MD5 with AES-ECB for the old macOS login, which is off unless you allow it). They're fixed by the protocol. Mac accounts log in with SRP instead, where the Mac must prove that it knows the account. Live video also encrypts everything, and never switches to the standard mode by itself. Its control messages use Apple's AES-CBC with SHA-1. Use a VPN or SSH tunnel.
- **A program running as you** while the vault is open can read the app's memory. No desktop password manager fully prevents this.
- **1Password on a Mac**: the signature of its program is checked right before each start, but another program running as you could swap the file in between if it is in Homebrew's folder. Windows keeps the file locked. Withdrawn certificates aren't looked up on either, as that needs internet and can hang.
- **No central log**: the security log stays on the PC.
- **Unmaintained packages** (no known vulnerability, but no more updates): `ttf-parser` (window toolkit; also checks the computer's own font before the app uses it), `paste` (Windows accessibility), `pin-utils` (Mac, under the RDP library) and `rustls-pemfile` (tests only).
- **A withdrawn package version**: `owned_ttf_parser`, under the window toolkit, is marked "yanked" by its author; an update is due.

## The log

`%APPDATA%\RustRemote\security.log` (Mac: `~/Library/Application Support/RustRemote/security.log`), one JSON entry per line, and one older file once it passes 1 MB. Settings → Storage → **Security log** shows it with session names filled in and warns if the chain is broken. For SSH it records when `ssh.exe` is running and ends, not whether the login succeeded; check the server's own log for that.
