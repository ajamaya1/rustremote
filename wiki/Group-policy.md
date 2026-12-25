# Group policy (for IT admins)

**Windows only.** The Mac version doesn't read these rules.

## Set up

- **Group Policy:** copy `deploy/RustRemote.admx` to `C:\Windows\PolicyDefinitions` (or the central store), and `deploy/en-US/RustRemote.adml` into its `en-US` folder.
- **Intune:** import both files.

Rules can be set for the computer or the user; the computer's rule wins. Users can't change them in the app. They take effect the next time RustRemote starts.

## Rules

| Policy name | Registry value | What it does |
|---|---|---|
| Longest time before the vault locks | `MaxAutoLockMinutes` | Caps auto-lock (1 to 1440 minutes) |
| Turn off "Unlock with Windows" | `DisableWindowsUnlock` | The vault can't be opened that way; a saved key is deleted. Passkeys such as Windows Hello still work |
| Lock the vault when Windows is locked | `RequireLockWithWindows` | Users can't turn this off |
| Do not save passwords | `DisablePasswordSaving` | No new saved passwords, and ones saved earlier are no longer used; Windows 365 asks to sign in every time |
| Require a valid certificate for RDP | `RequireValidRdpCertificate` | Self-signed PCs and extra FreeRDP arguments are refused |
| Turn off clipboard sharing | `DisableClipboard` | For RDP and VNC (SSH copy still works) |
| Block VNC to public internet addresses | `BlockPublicVnc` | Always refused |
| Block exporting sessions and passwords | `DisableExport` | No export (the encrypted vault file can still be copied) |
| Turn off update checks | `DisableUpdateCheck` | No **Check for updates** button; nothing is downloaded or installed. Send out new versions yourself. Version 0.6.9 and earlier ignore this |
| Block old SSH algorithms | `BlockLegacySsh` | No SHA-1; extra ssh arguments and jump hosts refused |

Registry key: `Software\Policies\RustRemote` (under HKLM or HKCU). Values are numbers (DWORD); 1 turns a rule on.

The "No lock" option isn't available when the auto-lock cap, the lock-with-Windows rule or the "Unlock with Windows" rule is set.

## Silent install and removal

```powershell
msiexec /i RustRemote-<version>-x64.msi /qn /norestart
msiexec /x RustRemote-<version>-x64.msi /qn /norestart
```
