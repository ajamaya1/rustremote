# RustRemote

A remote-connection manager for Windows and macOS, written in Rust, built to hold up on slow and high-latency links.

- **Tabs**: every session opens as a tab inside RustRemote, like mRemoteNG or Royal TS
- **RDP**: built in, nothing to install. Windows uses Microsoft's Remote Desktop control; the Mac version uses IronRDP, written in Rust
- **VNC**: built-in viewer, made for macOS Screen Sharing (Mac account login or VNC password), with live video from Macs with Apple silicon
- **SSH**: built-in terminal (PuTTY-style copy/paste) running the system's OpenSSH
- **Encrypted vault**: sessions, credentials and passwords live in one file, encrypted with your master password (Argon2id + AES-256-GCM), with optional "unlock with Windows" or "unlock with this Mac"
- **Saved sessions** in folders, with search, duplicate and notes
- **Shared credentials**: one saved login reused by many sessions

Two programs are built:

| Program | What it is |
|---|---|
| `rustremote.exe` | The GUI connection manager |
| `rustvnc.exe` | The command-line VNC viewer (prompts in the console) |

On a Mac, the program is `RustRemote.app` (macOS 12 or newer). See [On a Mac](#on-a-mac) for what differs.

## Getting started

To install on Windows, open `RustRemote-<version>-x64.msi` and approve the admin prompt. It installs for everyone on the PC, adds RustRemote to the Start menu and to Settings → Apps → Installed apps, and replaces an older version. Uninstalling keeps your vault. `rustremote.exe` also runs from any folder without installing. For many PCs, see [Deploying to many PCs](#deploying-to-many-pcs).

1. Run `rustremote.exe`. The first time, choose how to unlock your vault: **Windows Hello** (face, fingerprint or PIN, with a recovery code to write down) a **master password**, or **no lock** (also with a recovery code). If you used an earlier version, your sessions and saved passwords are imported, and removed from Windows Credential Manager. **A forgotten master password can't be recovered.**
2. Click **New session**. Pick RDP, VNC or SSH, then enter the host and login.
3. Type a password and click **Save** to store it in the vault. If you leave it blank, you'll be asked at connect time, with a "Remember password" option.
4. Double-click the session, or right-click it and choose Connect.

Quick connect (the lightning bolt at the top) connects to a host without saving a session.

### The session list

- A dot shows each session's state: green connected, yellow connecting, orange reconnecting, red ended with an error. An empty ring means not connected.
- **Double-click** connects; double-click a connected session to disconnect it. Middle-click disconnects too.
- Click a connected session to bring its tab to the front. Connecting a session that is already open does the same, instead of opening it twice.
- Right-click for Connect, Connect as… (type the login again), Disconnect, Reconnect, Edit, Duplicate and Delete.
- Type in the search box and press **Enter** to connect the first match.
- Right-click a folder to connect or disconnect everything in it, add a session to it, or rename it. **Move to folder** in a session's menu moves it, also into a new folder.
- Shortcuts on the Home screen: **Ctrl+N** new session, **Ctrl+F** search.

### Editing a session

Changes are saved by themselves when you pick something else or close RustRemote; **Ctrl+S** saves at once. "Not saved yet" shows while there are changes, and **Undo changes** goes back to the saved version. A new session you don't want: **Cancel**. Editing a connected session shows its state, with **Save and reconnect** to apply the changes now. Right-click a tab → **Edit session** opens its settings.

### Tabs

- Click a tab to switch to it. **Home** goes back to the session manager.
- Middle-click a tab, or click its cross, to close it.
- Right-click a tab to reconnect it or see its log.
- **Full screen** hides everything except the active session. The button at the top left hides the session list.
- Settings → **Where sessions open** switches back to separate windows (mstsc/FreeRDP, the VNC viewer window, and an SSH console).

### Vault

Settings lets you:
- **turn off the vault lock**: nothing asks you to unlock it on this computer, and it never locks by itself. The file stays encrypted, with a key only your Windows account (or the Mac's keychain) can open,
- turn **Unlock with Windows** on or off for this PC,
- set the auto-lock time (default 15 minutes),
- choose whether the vault locks together with Windows (on by default),
- change the master password (at least 15 characters; an older, shorter one keeps working),
- add passkeys, and require one,
- export everything to an encrypted file, or import one,
- lock now,
- read the security log.

Locking doesn't end sessions that are already open. With Windows Hello added, it comes up by itself when RustRemote starts and when you come back after a lock. A vault made with Windows Hello opens with the recovery code where a password is asked; dashes and capitals don't matter.

The vault is `%APPDATA%\RustRemote\vault.rrv`, with a `.bak` copy of the previous save.

#### Passkeys (two-factor protection)

Add one in Settings:

- On Windows: **Windows Hello** (face, fingerprint or PIN), or an **iPhone, Android phone or FIDO2 security key**. For a phone, Windows shows a QR code to scan with its camera; Bluetooth must be on, on both, and both need internet. It needs a recent Windows 11, and the passkey must be able to make encryption keys ("PRF" or "hmac-secret"). RustRemote tries it before accepting it.
- On a Mac: a key in the Secure Enclave, used with Touch ID or your Mac's login password. Security keys aren't supported on the Mac yet.

At first the passkey is a second way in, next to the master password. Turn on **Require the passkey** to make it real two-factor protection: a stolen vault file and your master password are then not enough to open it. You get a **recovery code** once, when you turn this on. Write it down. With every passkey lost, only the master password and that code together open the vault; without the code, nobody can.

Lost your master password or first recovery code, but the passkey still works? **New recovery code...** gives you a new one after you confirm with the passkey. The old one then stops working.

The vault opens only where one of its passkeys works, so a Windows vault copied to a Mac needs the recovery code. To move your sessions, use Export instead.

#### Backup and moving to another computer

**Export...** writes your sessions and saved logins to one `.rrexport` file, encrypted with a password you choose for it. **Import...** on the other computer (Windows or Mac) shows what is in the file and what is already there before it changes anything. A copied `vault.rrv` can be imported too; one that requires a passkey asks for both its master password and its recovery code. Passkeys, "Unlock with Windows" and the trusted RDP certificates don't travel with the file.

## High latency and dropped connections (cellular, hotspot, travel Wi-Fi)

### VNC

Leave **Connection** on **Auto** (the default). The frame rate adapts all the time, with every profile. The colours are picked from the round-trip time measured at each connect and reconnect, because VNC can't safely change them in the middle of a session. Sessions saved as Broadband before 0.4.2 now use Auto: Broadband was the default by mistake.

| Profile | When Auto picks it | Colours | Highest frame rate |
|---|---|---|---|
| LAN | round trip under 15 ms | 24-bit | 60 fps |
| Broadband / VPN | under 70 ms | 24-bit | 60 fps |
| Cellular / high latency | 70 ms or more | 16-bit (half the data) | 30 fps |
| Very slow | manual only | 256 colours | 10 fps |

What makes it work on bad links:

- **Your own cursor:** the Mac sends its cursor shape once, and the viewer draws it at your real mouse position, so the pointer feels instant at any latency.
- **A steady clock:** RustRemote asks for pictures at a steady pace instead of waiting for each one to arrive, so the frame rate doesn't drop with distance. When pictures take longer to arrive than that pace allows, it asks less often, so they don't queue up and lag. It stops asking when nothing changes, and a tab in the background asks once a second.
- **Whole pictures:** changes appear together once a picture is complete. Pictures that take longer than 150 ms appear in parts.
- **Live figures:** the bar above the screen shows pictures per second and the round-trip time.
- **Input never waits on the network:** keyboard and mouse messages go out on a separate thread, so a stalled link can't freeze the window. Clicks and keys go out immediately, batched into one packet per frame.
- **Dead links noticed fast:** TCP keepalives every 2 seconds after 10 seconds idle, and a 20-second retransmission limit. Windows' default can take minutes.
- **Seamless reconnect:** when the link drops, the picture dims and the window stays open. RustRemote reconnects with the same login (retrying for up to 10 minutes) and the screen comes back. A rejected password stops it right away.
- **Only changed areas are redrawn**, which keeps CPU low while you type.

### RDP

RDP tabs use the same Microsoft Remote Desktop engine as `mstsc.exe`. That gives you RDP's UDP transport and automatic network detection when the server allows them, which makes it the strongest choice on high latency.

Set a session's **Network** to:

- **Auto** (default): Windows measures the link and adapts.
- **Cellular** or **Very slow**: turns off wallpaper, themes, font smoothing and animations. Very slow also drops to 16-bit colour.

Auto-reconnect is on by default.

If a login is rejected:
- Right-click the tab and choose **Reconnect as…** to type the login again.
- For a local account on that PC, use `.\user` or `PCNAME\user`.
- For a Microsoft account, use the full email address and its password, not the PIN.
- The tab's log shows exactly what was sent (user and domain, never the password) and the Windows error code.

The first time you connect, Windows may warn that the connection file's publisher is unknown. Tick "Don't ask me again for connections to this computer".

### SSH

Every SSH session has keepalives (every 15 seconds), a 30-second connect timeout, and auto-reconnect (up to 30 attempts).

For a shell that survives drops, enter a **tmux session** name (e.g. `main`). Each reconnect reattaches it, so running programs and scrollback are still there; this behaves much like mosh. tmux has to be installed on the server.

Turn on **Compress traffic** on slow links.

Tip: on cellular, connect over Tailscale or another VPN instead of exposing ports.

## Windows 365 Cloud PCs

Create a session and pick **Windows 365**. The tab shows Microsoft's own Windows 365 web client, and you sign in there with your work account, including MFA. Microsoft supports only Windows App and this web client for Cloud PCs, so the RDP engines below don't apply.

By default you sign in each time and nothing is kept. **Stay signed in on this PC** (or **Mac**, from macOS 14) keeps Microsoft's sign-in for that session; **Forget the sign-in** removes it. The bar above the page always shows which site you're on.

On Windows the page runs in Microsoft Edge (WebView2), on a Mac in Apple's WebKit, the engine of Safari. Microsoft's page may warn there that the browser isn't officially supported, because RustRemote doesn't pretend to be Safari. On a Mac, passkeys, security keys, the microphone, the camera and file transfer don't work in the tab; use Microsoft's Windows App for those.

RustRemote before 0.4.1 can't open a vault that contains a Windows 365 session. Update your other computers first.

## RDP engines

| Engine | Notes |
|---|---|
| **Windows Remote Desktop** (default) | Always available. The password goes into the Windows credential store as `TERMSRV/<host>` for the session only. It's removed when the connection ends, unless you already had your own saved entry for that host. An entry for a different user is left alone, and you're told. |
| **FreeRDP 3** | Optional; install it yourself. RustRemote looks in Settings, `PATH`, and `C:\Program Files\FreeRDP\`. Options are passed through stdin, so the password stays off the command line; with that turned off, FreeRDP asks for the password itself. FreeRDP also offers H.264 graphics, which needs a build with H.264 support. |

## SSH sessions

These use Windows' built-in `ssh.exe` inside RustRemote's own terminal. If `ssh.exe` is missing, turn on Settings → System → Optional features → OpenSSH Client.

Terminal basics:
- Select text with the mouse to copy it.
- Right-click to paste. Ctrl+Shift+C and Ctrl+Shift+V also work.
- Use the mouse wheel to scroll back.

Options:

- key file
- jump host
- port forwards (`L 8080:localhost:80`, `R …`, `D 1080`, one per line)
- tmux session
- remote command
- agent forwarding
- compression
- extra ssh arguments

Logging in:

- **Password:** RustRemote types a saved password into ssh's password prompt once per connection attempt, and only at that host's own prompt (through a jump host or proxy, you type every password yourself). It's never on a command line, in an environment variable or in a file. If the server rejects it, RustRemote stops retrying automatically.
- **Old devices:** SHA-1 based algorithms are off. If an old router or switch reports "no matching key exchange method" or similar, turn on **Allow old, weak algorithms** for that session.
- **New host key:** when connecting to a host for the first time, answer ssh's "yes/no" question in the terminal.
- **Key file or ssh-agent:** if a session uses a key file, you won't be asked for a password. Leave the password blank to type it in the terminal instead.

## VNC: live video

RustRemote can use the same video mode as Screen Sharing between two Macs. The Mac sends its screen as an encrypted 60 fps video, and the graphics chip decodes it. It needs all of this:

- the Mac you connect to has Apple silicon and macOS 14 or newer, one screen, and you log in with a Mac account,
- this computer is a Mac with Apple silicon, or a Windows PC with an NVIDIA graphics card (RTX 20 series or newer) or Microsoft's "HEVC Video Extensions" (many PCs have them; otherwise from the Microsoft Store). With the extensions, Intel graphics from 10th-generation Core and Arc decode the video if their driver offers it; on other PCs, such as those with AMD graphics, the processor does, which can stutter when the whole screen moves,
- UDP ports 5900 and 5901 aren't blocked between the two, or used by another live session on this computer. If this is a Mac, someone who is viewing its screen live over the same network also uses them. Just having Screen Sharing turned on is fine.

If it can't start, the tab says why and keeps trying; it never switches to the standard mode by itself. Without a Mac user name in the session, RustRemote asks for one. The tab shows **Live video** next to the frame rate. Sound isn't played yet. To use the standard mode instead, turn off **Live video** in the session's options.

## VNC: set up the Mac

System Settings → General → Sharing → turn on **Screen Sharing**, then click (i):

- Allow access for your user. You can then log in with your **macOS username and password**.
- Optional: turn on **"VNC viewers may control screen with password"** to use a classic VNC password (8 characters max). Leave the username blank to use it.

Keyboard in the VNC viewer (can be turned off per session):

| Windows | Mac |
|---|---|
| Ctrl | Command |
| Windows key | Control |
| Alt | Option |

### Mac commands (VNC tab toolbar)

The toolbar has buttons for ⌘ Tab, Spotlight, Mission Control and Force Quit. The **⌘ Mac commands** menu has the rest:

- **Apps & windows:** quit, close, hide, minimize, full screen
- **System:** desktops (Spaces), show desktop, emoji, lock screen, log out
- **Screenshots:** whole screen, selected area, toolbar
- **Control key:** ⌃C, ⌃D, ⌃Z and similar (the Mac Control key, for Terminal)
- **Custom shortcut:** tick ⌃ ⌥ ⇧ ⌘ and type a key name (`a`, `tab`, `f5`, `up`…)
- **Type clipboard text:** types your PC's clipboard as keystrokes, for places where paste doesn't work (the Mac login window, password prompts)

The clipboard syncs both ways (turn off **Share clipboard** in the session to stop that). Mac → PC copies happen right away. PC → Mac copies are sent when you click into the viewer window. Only Latin-1 text is supported.

## On a Mac

Open `RustRemote.app`. It isn't signed with an Apple developer certificate, so if macOS refuses to open a copy you downloaded or received, allow it in System Settings → Privacy & Security. The first connection to a computer on your own network makes macOS ask whether RustRemote may find devices on your local network: allow it.

- **RDP keys**: Cmd works as Ctrl (Cmd+C copies in Windows), Option works as Alt. **Send keys** has Ctrl+Alt+Del, the Windows key and others. Every keyboard layout types what it says.
- **RDP certificates**: the first time, RustRemote shows the PC's certificate fingerprint and asks whether you trust it, before your password is sent. It warns if a trusted PC's certificate changes.
- **SSH keys**: Cmd+C and Cmd+V copy and paste. Ctrl+C interrupts the running program.
- **Unlock with this Mac** keeps a key in your login keychain. After an update of the app, macOS may ask once whether the new version may use it.
- Sessions always open in tabs. RDP over UDP and using several monitors are only in the Windows version, so on a very slow link RDP from Windows does better.

## On an iPad

An app for iPad, called **LabCommander**, is being tested. It isn't in the App Store yet, and there is no iPhone app. It needs iPadOS 17.5 or newer.

- **VNC**, **RDP**, **SSH** and **Windows 365** work. Windows 365 has the same limits as on a Mac.
- It has its own vault, which Face ID or Touch ID can open. To bring your sessions over, choose Export on your computer, then **Settings → Import from your computer** on the iPad.
- It works by touch, and with a keyboard, mouse or trackpad.

The code is in `ios/`; it uses the same Rust library as the desktop programs.

## Where things are stored

(On a Mac, the folder is `~/Library/Application Support/RustRemote`.)

- Everything (sessions, credentials, passwords, settings): the encrypted vault `%APPDATA%\RustRemote\vault.rrv`
- "Unlock with Windows" key, if turned on: `vault.rrv.dpapi`, which only your Windows account can decrypt

Deleting a session or credential also deletes its saved password.

## Build and test

```powershell
cargo build --release
```

```powershell
cargo test --release
```

`tests/smooth.rs` measures frames per second, the longest freeze and the age of the picture on simulated links, including one that gets worse during the session. The tests also include a fake VNC server behind a proxy that adds 300 ms of round-trip latency and drops the connection mid-session. They check that Auto adapts, that the session reconnects, and that the screen keeps updating. Another test runs the SSH password helper exactly the way `ssh.exe` does.

If the project folder's path is very long (over about 150 characters), Windows' 260-character path limit can break linking. In that case, build into a short folder:

```powershell
$env:CARGO_TARGET_DIR = "C:\build\rustremote"; cargo build --release
```

To make a release (tests, known-vulnerability check, parts list, hashes), in PowerShell 7:

```powershell
.\release.ps1
```

On a Mac (needs Rust and Xcode's command line tools; the app ends up in `dist/`):

```sh
./release-mac.sh
```

The Mac tests log in to a real RDP server and a real SSH server that run only during the test, with throwaway keys and passwords.

## Deploying to many PCs

The MSI works with Intune, Configuration Manager and Group Policy software installation. Silent install, and silent removal:

```powershell
msiexec /i RustRemote-0.5.3-x64.msi /qn /norestart
```

```powershell
msiexec /x RustRemote-0.5.3-x64.msi /qn /norestart
```

`deploy/RustRemote.admx` and `deploy/en-US/RustRemote.adml` add RustRemote's policies to Group Policy (copy them to `C:\Windows\PolicyDefinitions` or the central store) or Intune (import both files). They can cap the auto-lock time, turn off "Unlock with Windows", exporting and password saving, require valid RDP certificates, and block clipboard sharing, VNC to the internet, old SSH algorithms and update checks. On a Mac the same rules come from a configuration profile: `deploy/RustRemote.mobileconfig` is a sample with every rule off.

To sign the programs and the installer with your own code signing certificate: `.\release.ps1 -SignThumbprint <thumbprint>`.

## Security notes

See [SECURITY.md](SECURITY.md) for recommended settings, the NIST/CIS mapping and known gaps.

- VNC to a public internet address is refused unless the session has **Allow unencrypted VNC over the internet** turned on. Private networks, Tailscale and other private VPN addresses work as before.
- Live video encrypts the login, screen, keystrokes and clipboard, in the ways Apple designed for it. Classic VNC encrypts only the login, not the screen or keystrokes. Use it on a trusted LAN or VPN (e.g. Tailscale), or tunnel it over SSH: add a forward like `L 5901:localhost:5900` to an SSH session, then point VNC at `localhost:1`.
- RDP and SSH traffic is encrypted.

## Tailscale

If Tailscale is installed and signed in, the side panel lists the computers on
your Tailscale network. Double-click one to connect: screen sharing for Macs,
Remote Desktop for Windows, SSH for Linux. If you already have a saved session
for one of your own computers under its Tailscale name or address, its login is
used. "Turn on" starts Tailscale when it is off. RustRemote only asks the
Tailscale program on this computer and stores nothing from it.

## On this network

"Look for computers" in the side panel finds computers on your local network
that announce themselves: Macs with Screen Sharing or Remote Login turned on,
and some Linux computers. Windows PCs don't announce Remote Desktop, so add
those yourself. It searches only when you click, for three seconds. Saved
logins are never used for what it finds, because any device can use any name.
A Mac asks once whether RustRemote may use the local network.

## Credits

The live video mode builds on [OrchardScreen](https://github.com/shenxianovo/OrchardScreen) (MIT licence). See [THIRD-PARTY.md](THIRD-PARTY.md).
