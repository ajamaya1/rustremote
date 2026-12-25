# The vault

One encrypted file holds everything, so your passwords stay safe. Its settings are under **Settings → Vault**.

## Ways to unlock

- **Windows Hello** (Mac: **Touch ID**, or your Mac's login password)
- **Master password**, or your recovery code
- **Unlock with Windows** (Mac: **Unlock with this Mac**): no prompt at all while you're signed in. Off by default, because any program running as you could then open the vault. To turn it on, use **Unlock with Windows on this computer** (Mac: **Unlock with this Mac**) and enter your master password. On a Mac, macOS may ask once after an update whether the new version may use the keychain.
- **No lock**

To change it, go to **Settings → Vault → How it unlocks on this computer** and pick another one. It works in every direction:

| To | What happens |
|---|---|
| **Windows Hello** or **Touch ID** | Confirm with your password, then follow the system's dialog |
| **A master password** | Choose the new password, then confirm with Windows Hello or Touch ID one last time. Your old password or recovery code stops working, and so do this computer's passkeys |
| **No lock** | Confirm that it's you |

Leaving **No lock** asks nothing extra.

After 3 wrong passwords, each new try has to wait a bit longer (up to a minute).

## Locking

- **Auto-lock after** sets the idle time. It starts at 15 minutes and can be **Never**.
- **Lock the vault when Windows is locked** (Mac: **when the screen is locked**) is on by default.
- The lock at the top, **Ctrl+L** (Mac: **Cmd+L**) or **Lock now** locks right away.

Sessions that are already open **keep running** while the vault is locked. An edit you haven't saved, also on the Settings page, is saved first.

## No lock

Pick **No lock** under **How it unlocks on this computer**, then confirm it's you. The file is still encrypted, but opens by itself.

> **The risk:** anyone using this computer while you're signed in, and any program running as you, can use your saved passwords.

It isn't available if a passkey is required, or your organization's policy doesn't allow it.

On a Mac it needs your login keychain. If macOS can't use that, for example because the app was started over SSH, the app says so and the lock stays on.

## Passkeys

A passkey is another way to open the vault. Under **Windows Hello and passkeys** (Mac: **Touch ID and passkeys**):

- **Windows:** click **Add…** next to **Windows Hello on this computer** (face, fingerprint or PIN) or **iPhone, Android or security key**. For a phone, Windows shows a QR code to scan with its camera. Bluetooth must be on for both. Needs a recent Windows 11.
- **Mac:** click **Add…** next to **This Mac** (Touch ID or your login password). Phones and security keys aren't supported on the Mac yet.

### Require the passkey (two-step protection)

Turn on **Require the passkey** so the master password alone no longer opens the vault. You get a **second recovery code**. Write it down.

If all your passkeys are lost, you need **both**: your master password (or the first recovery code, if you never chose a password) **and** this second code. Without them, nobody can open the vault.

Your passkey is tried before this turns on, so you can't lock yourself out with one that doesn't work. Removing the last passkey for a computer asks for your master password and turns this off.

A passkey only works on the computer (or phone or key) it was made with. To move to another computer, use [Export](Import-and-export).

## Recovery codes

- Shown once. Write them down and keep them away from the computer.
- Capitals, spaces and dashes don't matter when you type them.
- If you set up with Windows Hello, Touch ID or No lock, the first code is also your master password.
- **Lost it?** If your passkey still works, click **Make one…** next to **New recovery code** under the passkey settings. The new code replaces your old master password or first code.
- If the passkey is required, click **Use the recovery code instead** on the locked screen.

## Changing your password

1. Go to **Settings**, and click **Change…** next to **Master password**.
2. Enter your current password (or recovery code), then the new one twice.
3. Click **Change password**.

Copies of the vault you made yourself earlier still open with the old password.

## On an iPad

It is the same vault with the same encryption. Tap the gear, then look under **Vault**.

- **Unlock with Face ID** (or **Touch ID**): enter your master password to turn it on or off. If your face or finger isn't recognised, the iPad's passcode works too. The key never leaves this iPad.
- **A new face or finger** added to the iPad also opens the vault, as on a PC or Mac. Adding one needs the iPad's passcode, so keep that to yourself.
- **Lock when not used** sets the idle time. The vault **always** locks when you leave the app, and the app switcher shows only a cover.
- **Lock now** locks right away.
- **Change master password:** the same rules as on a computer.
- **Recovery code:** make a new one, or turn on **Always ask for Face ID** (the same as [Require the passkey](#require-the-passkey-two-step-protection)).
- **Security log:** what happened to the vault, newest first.
- **No password at all?** When you make the vault, choose **Use Face ID and no password**. You get a recovery code. Write it down.

There is no **No lock** on an iPad.

### Backups of the iPad

**Keep the vault in this iPad's backups** is off. If you lose the iPad, the vault is gone, unless you have an [export](Import-and-export#on-an-ipad).

Turn it on, and iCloud or computer backups hold a copy. It stays encrypted. On a new iPad, Face ID doesn't open it: you need your master password. If you turned on **Always ask for Face ID**, you need the second recovery code too.

## If it doesn't work

- **Too many wrong passwords:** wait the time shown, then try again.
- **"This vault was made by a newer version":** [update the app](Updates). The vault is left as it is.
- **Hello or Touch ID fails:** use your master password or recovery code.
- **After a Mac update macOS asks to use the keychain:** allow it, or use your password.
