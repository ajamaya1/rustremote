# Group policy (for IT admins)

Let a company set safety rules. The same rules work on Windows, Macs and [iPads](#ipad).

## Set up on Windows

- **Group Policy:** copy `deploy/RustRemote.admx` to `C:\Windows\PolicyDefinitions` (or the central store), and `deploy/en-US/RustRemote.adml` into its `en-US` folder.
- **Intune:** import both files.

Rules can be set for the computer or the user; the computer's rule wins.

## Set up on Macs

1. Take the sample `deploy/RustRemote.mobileconfig`. Every rule in it is off.
2. Change `<false/>` to `<true/>` for the rules you want, and set the number of minutes.
3. Send it to your Macs with your device management (Intune, Jamf and others) as a custom configuration profile.

Only rules from a profile count. What a user sets with `defaults write` is ignored. The preference domain is `local.rustremote.app`.

On both, users can't change the rules in the app. They take effect the next time the app starts.

## Rules

| Policy name | Name in the registry or profile | What it does |
|---|---|---|
| Longest time before the vault locks | `MaxAutoLockMinutes` | Caps auto-lock (1 to 1440 minutes) |
| Turn off "Unlock with Windows" | `DisableWindowsUnlock` | The vault can't be opened that way; a saved key is deleted. On a Mac: "Unlock with this Mac". Passkeys such as Windows Hello or Touch ID still work |
| Lock the vault when Windows is locked | `RequireLockWithWindows` | Users can't turn this off. On a Mac: when the screen is locked |
| Do not save passwords | `DisablePasswordSaving` | No new saved passwords, and ones saved earlier are no longer used; Windows 365 asks to sign in every time. Also turns off **Your devices** |
| Turn off password managers and Fill login | `DisablePasswordManagers` | No 1Password or KeePass, and no saved login can be typed into a session. Linked logins ask for the password each time |
| Require a valid certificate for RDP | `RequireValidRdpCertificate` | Self-signed PCs and extra FreeRDP arguments are refused |
| Turn off clipboard sharing | `DisableClipboard` | For RDP and VNC (SSH copy still works) |
| Block VNC to public internet addresses | `BlockPublicVnc` | Always refused |
| Block exporting sessions and passwords | `DisableExport` | No export (the encrypted vault file can still be copied). Also turns off **Your devices** |
| Turn off update checks | `DisableUpdateCheck` | No **Check for updates** button; nothing is downloaded or installed. Send out new versions yourself. Version 0.6.9 and earlier ignore this |
| Block old SSH algorithms | `BlockLegacySsh` | No SHA-1; extra ssh arguments and jump hosts refused |

Registry key: `Software\Policies\RustRemote` (under HKLM or HKCU). Values are numbers (DWORD); 1 turns a rule on. In a Mac profile, use `<true/>` or the number 1.

The "No lock" option isn't available when the auto-lock cap, the lock-with-Windows rule or the "Unlock with Windows" rule is set.

## Silent install and removal (Windows)

```powershell
msiexec /i LabCommander-<version>-x64.msi /qn /norestart
msiexec /x LabCommander-<version>-x64.msi /qn /norestart
```

## iPad

Send the rules with your device management (Intune, Jamf and others) as **managed app configuration** for the app `com.ajamaya.rustremote`. The names are the ones above. A configuration profile for Macs does nothing on an iPad.

The app reads the rules when it starts, when they change and when you come back to it. If they change while connections are open, those are closed.

| Name | Type | On iPad |
|---|---|---|
| `MaxAutoLockMinutes` | Integer (0 = not set) | Caps auto-lock |
| `RequireValidRdpCertificate` | Boolean | Self-signed PCs are refused |
| `DisableClipboard` | Boolean | No clipboard sharing with Macs and PCs; **Paste** is off for them. Pasting into an SSH terminal and copying from it still work |
| `BlockPublicVnc` | Boolean | Mac (VNC) connections to public addresses are refused |
| `BlockLegacySsh` | Boolean | No SHA-1, no jump hosts |
| `DisablePasswordSaving` | Boolean | No passwords or SSH keys are saved, and saved ones aren't used; importing leaves passwords out. Signing in to Tailscale still works: your tailnet's own rules decide about that. Windows 365 (when the app has it) asks to sign in every time |
| `RequireLockWithWindows` | Boolean | Nothing to do: the iPad app always locks when you leave it |
| `DisableExport` | Boolean | **Export** is off |
| `DisableWindowsUnlock`, `DisableUpdateCheck` | Boolean | No effect: the iPad app has no unlock without a prompt and no update check. Face ID and Touch ID still work |

A value of the wrong type counts as restricting: a Boolean rule is then on (the text `"false"` too), and `MaxAutoLockMinutes` is then 1 minute. Integers work for Boolean rules (0 is off). Names are case-sensitive; unknown names are ignored.

**Settings** in the app shows **Managed by your organization** with the rules in force.

Example (the property list most systems accept):

```xml
<dict>
    <key>MaxAutoLockMinutes</key>
    <integer>10</integer>
    <key>DisableClipboard</key>
    <true/>
    <key>DisablePasswordSaving</key>
    <true/>
    <key>BlockPublicVnc</key>
    <true/>
</dict>
```

## If it doesn't work

Restart the app: rules take effect at the next start. On a Mac, only rules from a profile count.
