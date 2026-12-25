# Changelog

What changed for people who use LabCommander (called RustRemote up to 0.6.9). The record of every merge, with its commit, how it was tested and how to undo it, is [docs/change-records.md](docs/change-records.md).

**Fragments:** a branch adds 2-6 plain lines in `changes/<branch>.md`. When it is combined, or at the latest at release time, move those lines into "Unreleased" under the right platform, and delete the file.

## Unreleased

## 0.7.0

### Windows and Mac

- **RustRemote is now called LabCommander.** Same app: your sessions, passwords and settings stay as they are.
- Click **Check for updates** in RustRemote to get it. Every download is also posted under the old name, because older versions look for that.
- RustRemote 0.6.8 on Windows finds the update but can't install it ("unexpected characters in a file path"). Download the LabCommander `.msi` and open it, once.
- The data folder, keychain and Credential Manager entries, policies and `rustremote.exe` keep the old name on purpose, so nothing gets lost.
- Double-click a session to connect, go to it, or end the one on screen. Disconnected or deleted by mistake? One click brings it back.
- Rename in the list with F2, drag sessions to folders, choose several at once, and use the whole list by keyboard. Favorites and the last ones used are on Home.
- Give a folder a login, and its sessions use it. "Connect with" uses another login just once. A wrong password is asked for again right away.
- Type an address in the search box and press Enter to connect without saving.
- One place to choose how the vault unlocks (Windows Hello or Touch ID, master password, no lock), and a lock button.
- "Forget this computer's key" when a server was reinstalled, and plainer words everywhere: "login" instead of "credential".
- Your devices: set up sessions and logins once and have them on every computer (Settings > Your devices). They pass changes directly to each other over Tailscale, encrypted. No account, and off until you turn it on.
- A new device is added with an 8-digit code. A lost one can be removed; change the passwords it had.
- A computer that is always on passes changes along while the app is open there, also with a locked vault.
- Bring back what was deleted in the last 30 days, an earlier version of a session or login, or everything as it was on an earlier day.
- Folders, their logins, favorites and links to 1Password or KeePass go along. SSH key files, extra command options, window sizes, passkeys, lock settings and remembered keys of computers stay on each device.
- SSH keys can be kept in the vault, for a session or a login: add a key file, or make a new key. They go along too, so an SSH session works on every computer without a key file.
- Any of your devices can remove the others.
- A company rule against saving passwords or against exports also blocks this.
- Fixed: an older version no longer deletes settings that a newer version added when it saves the vault, and passes them on untouched when syncing.
- **Fill login**: while connected, click **Fill login** or press Ctrl+Shift+L (Mac: Cmd+Shift+L), pick a login, and it is typed into that computer. Nothing goes to the clipboard and nothing needs to be installed there. Works for VNC, live video, RDP and SSH, not for Windows 365.
- Use the logins saved in the app, in **1Password** (through its own command-line program and Touch ID or Windows Hello), or in a **KeePass** file, which is only read.
- A shared login can be **linked** to 1Password or KeePass: the password is fetched each time you connect and never saved in the app.
- Companies can turn all of this off with the new rule `DisablePasswordManagers` (Windows and Mac).
- For developers: building the iPad app now needs Tailscale's library and Go, see `docs/BUILDING-TAILSCALE.md`.
- Tailscale computers with the same name no longer change places when the list refreshes.
- A computer whose name is made of invisible characters now shows another name instead of looking blank.
- A short Cyrillic or Greek word repeated is now refused as a master password, like an English one.
- A vault made by a newer version now says to update the app, instead of saying the vault is damaged.
- One computer with odd details no longer empties the whole Tailscale list.
- When a computer hangs up, the message says so in plain words.
- What you type in a "Log in" box can no longer reach a session that is open behind it.
- A server can't get around the limit on terminal window titles.
- Settings from outside the app that could weaken its connections or its web pages (environment variables) are ignored.
- A calmer look on every screen, light and dark.
- A VNC or SSH session can move into its own window and back to a tab without disconnecting (on a Mac, RDP too).
- Live video works on more computers: Apple silicon Macs, and Windows PCs without an NVIDIA card.
- Standard VNC draws pictures faster, and the app redraws only when something changed.
- A new company rule can turn off update checks.
- A Tailscale program that hangs no longer stops the list.
- A VNC login has a time limit, and a jump host must meet the session's safety settings.
- A server can no longer fill memory with an endless terminal window title.
- Settings and edits not yet saved survive the vault locking.
- You are told when a saved password or sign-in couldn't be removed.
- Live video: a decoder that hangs is reported as such.
- Safety: a debugging switch (`SSLKEYLOGFILE`) that could write connection keys to a file is ignored.

### Windows

- The Start menu and Installed apps say LabCommander. A pin on the taskbar keeps working, but may show the old name until you pin it again.
- **Windows, full screen:** F11 fills the screen with any session, also Remote Desktop and Windows 365. The bar hides, and comes back when the mouse touches the top edge. Ctrl+Alt+Home goes back to the list.
- New switch in Settings: Hide from screenshots and screen sharing.
- The taskbar preview shows nothing of your sessions while the vault is locked.
- **Windows 365 on Windows:** links to other programs, your location and notifications are blocked. Sign-in windows can't save or send files. Calls and files in the Cloud PC work as before.
- Windows 365: extra sign-in windows only open safe web addresses, and are hidden with their tab and when the vault locks.
- Remote Desktop tabs: a **Send keys** menu, correct scaling from the start, keyboard and resize fixes, plainer error messages.
- A busy or minimised session window no longer freezes the others.

### Mac

- The app shows as LabCommander. After an update its folder on disk stays `RustRemote.app`, so a Dock pin keeps working.
- A menu bar; closing and quitting work as in other Mac apps; company rules from configuration profiles.
- Remote Desktop: a sharper picture (H.264), a full screen option and resizing.
- Windows 365 opens in a tab.

### iPad

- **LabCommander for iPad** (being tested, not in the App Store yet): connect to Macs (VNC), Windows PCs (RDP) and servers (SSH) from an iPad with iPadOS 17.5 or newer. It has its own encrypted vault, which Face ID or Touch ID can open.
- Computers on your Wi-Fi that announce themselves show by themselves under **On this network**. One tap connects; a saved password is never used for them.
- A **Tailscale** section is always in the list, with who is online.
- A new PC's certificate and a new server's key are shown before your password is sent. A changed server key stops the connection until you say otherwise.
- Bring your sessions over with Export on your computer and **Settings > Import from your computer**.
- Settings > **Licences** lists the software of others in the app.
- Always in landscape, over the whole screen.
- Command+W on a real keyboard no longer closes the app with all its sessions.
- **Sign in to Tailscale** once, on Tailscale's own page, and your computers appear. No key to make, and the Tailscale app isn't needed.
- One tap connects through Tailscale, for VNC, Remote Desktop, SSH and live video. If the Tailscale app is on, that is used instead.
- LabCommander shows as a device in your Tailscale account. It only connects out, and sends no activity logs. **Sign out of Tailscale** in Settings removes it.
- Live video from a Mac is drawn straight from the iPad's video decoder, without copying the picture first. It is smoother and needs less power.
- Live video stops while you don't look at it, lock the vault or use another app, and comes back by itself.
- Fewer pictures a second in Low Power Mode and when the iPad is hot.
- A change of network (Wi-Fi to cellular) is noticed at once, and the session connects again if needed.
- If live video can't run, the app says why and no longer switches to the standard mode, which isn't encrypted. Same as on Windows and Mac: turn off Live video in the session for that.
- Live video asks for your Mac user name if the session has none.
- Windows 365 sessions work. Microsoft's page opens in the app, with the site you're on always in view.
- Each Windows 365 session keeps its own sign-in, or none ("sign in each time", the default). "Forget the sign-in" and deleting the session remove it.
- The same limits as on a Mac: no passkeys, microphone, camera or file transfer in a Windows 365 session.
- Typing on a real keyboard now counts as using the app, so the vault no longer locks while you type.
- A session now shows all its settings (domain, speed, screen size, port forwards and more), in the same words as on a computer. Nothing is lost when you save.
- Quick connect, Connect all, Disconnect all, Move to folder, Rename, Connect as… / Connect with another credential, and Reconnect.
- Duplicate now copies every setting and the saved password.
- The Mac commands menu has all the computer's commands, custom shortcuts and Type clipboard text.
- Keyboard shortcuts for the list; hold Command to see them.
- Change your master password, make new recovery codes, and always ask for Face ID or Touch ID, as on a computer.
- Export to the same encrypted file as on Windows and Mac. Importing first shows what will be added, what differs and what stays.
- SSH keys saved on an iPad travel along in an export.
- See the security log in Settings.
- The vault is left out of the iPad's backups unless you turn that on in Settings.
- Typing and mouse use now also count as using the app, so it no longer locks while you type.
- Company rules now work. Your organisation sets them with device management (managed app configuration), with the same names as on a Mac.
- What a rule turns off is greyed out with "Your organization's policy doesn't allow this.", and Settings lists the rules in force.
- With password saving turned off, passwords and SSH keys saved earlier are no longer used.
- Settings now lists honestly what is not on iPad yet.
- A password typed for another user name is no longer saved under a shared login.
- If an organization turned clipboard sharing off, Paste no longer types the text instead.

## 0.6.9 (built, not posted yet)

- Mac account logins for VNC now make the Mac prove that it knows your account before it gets your login. Older Macs that can't are refused unless you allow it.
- Live video never falls back to the unencrypted window.
- SSH: "Connected" shows only after the login, proxies never get the saved password, and a setting covers old, weak algorithms.
- Passkeys: no way to lock yourself out by removing them; a lost recovery code can be replaced.
- Safer updates, RDP, Windows 365, Tailscale and vault files, and protection against hostile servers.
- A user guide.
- Releases are built and tested on the owner's computers, no longer on GitHub.

## 0.6.8

- Mac: restarting after an update waits for the old copy to quit. (The release has the Windows download only.)

## 0.6.7

- Edits to sessions are no longer lost; reconnecting uses the current settings.
- Fixes for keyboard focus, tab status and vault lock-outs; only one copy per data folder.
- Protection against hostile servers: limits on screen size, memory and video.
- Releases are signed; a Windows release no longer waits for the Mac build.

## 0.6.6

- **Check for updates** in the app, with signed downloads. (No tag in the repository.)

## 0.6.5

- First version in this repository: tabs for RDP, VNC, SSH and Windows 365, an encrypted vault, Windows and Mac (Windows 365 on Windows only).
