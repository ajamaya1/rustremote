<!-- pending: branch sync -->
# Your devices (sync)

Have the same sessions and logins on all your computers. They send changes straight to each other over [Tailscale](Tailscale), encrypted. No account is needed.

## Turn it on

1. Install Tailscale on each computer and sign in.
2. On the computer that has your sessions: **Settings → Your devices**. Check **Name of this device**, then click **Turn on**.
3. If Windows or your Mac asks whether the app may accept connections, allow it.
4. Click **Add a device**. A code appears.

## Add another computer

1. Open **Settings → Your devices → I have a code**.
2. Under **Computer**, choose the first one, or type its Tailscale address (such as `100.…`).
3. Type the **Code** and click **Join**.

Only type the code on your own device. Whoever has it gets all your sessions and passwords.

SSH key files, extra command options, screen sizes and app settings stay on each device.

## Manage

- **Sync now** sends changes right away. **Turn off** stops it; what you have stays.
- **Remove** a device you lost, then change the passwords it had.
- **Bring something back**: items deleted in the last 30 days, earlier versions, or everything as it was on a day.

A company rule against saving passwords or exporting also blocks this.

## If it doesn't work

| You see | Do this |
|---|---|
| **Can't reach that computer…** | Turn sync on there, and Tailscale on both |
| **That didn't work. Check the code and the computer…** | Check both. After three wrong tries, get a new code |
| **The vault on the other device is locked…** | Unlock it and try again |
| **Your other devices can't reach this computer now…** | Check Tailscale is on |
| Clock warning | Set both clocks to the right time |
