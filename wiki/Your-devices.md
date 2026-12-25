# Your devices (sync)

Have the same sessions and logins on all your computers. They send changes straight to each other over [Tailscale](Tailscale), encrypted. No account is needed.

## Turn it on

1. Install Tailscale on each computer and sign in.
2. On the computer that has your sessions: **Settings → Your devices**. Check **Name of this computer**, then click **Turn on**.
3. If Windows or your Mac asks whether the app may accept connections, allow it.
4. Click **Add a device**. A code appears.

## Add another computer

1. Open **Settings → Your devices → I have a code**.
2. Under **Computer**, choose the first one, or type its Tailscale address (such as `100.…`).
3. Type the **Code** and click **Join**.

Only type the code on your own device. Whoever has it gets all your sessions and passwords.

## What goes along

| Goes to all your devices | Stays on each one |
|---|---|
| Sessions, favorites, notes | The master password, passkeys and lock settings |
| Folders and their logins | Which folders are folded up, and the last used sessions |
| Logins, saved passwords, [SSH keys in the vault](SSH) | SSH key files, and extra command options |
| Links to 1Password or KeePass | The settings of these programs, and the password of a KeePass file |
| | Remembered keys and certificates of computers, window sizes and other settings |

## Good to know

- The app must be open. A computer that is always on (such as a Mac mini) passes changes on to the others, also while its vault is locked. They appear there once you unlock it.
- If the same session was changed on two computers, the later change counts. The other one is under **Bring something back**.
- Every computer has a full copy. If you lose all of them at once, everything is gone: keep an [export](Import-and-export) somewhere safe.
- While a code is shown, the computer tells your local network its name and Tailscale address, so that a new device can find it. The code itself is never sent.

## Manage

- **Sync now** sends changes right away. **Turn off** stops it; what you have stays.
- **Remove** a device you lost. It gets nothing new, but keeps what it had: change those passwords.
- Any of your devices can remove all the others, also one that you removed before. It can't read anything new by that. If it happens, choose **Start over** on each device and add them again: your sessions stay.
- **Bring something back**: items deleted in the last 30 days, earlier versions, or everything as it was on a day.

A company rule against saving passwords or exporting also blocks this.

## If it doesn't work

| You see | Do this |
|---|---|
| **Can't reach that computer…** | Turn on **Your devices** there, and Tailscale on both |
| **That didn't work. Check the code and the computer…** | Check both. After three wrong tries, get a new code |
| **The vault there is locked…** | Unlock it and try again |
| **Your other devices can't reach this computer now…** | Check Tailscale is on |
| Clock warning | Set both clocks to the right time |
