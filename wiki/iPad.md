<!-- pending: branch ipad -->
# iPad app

LabCommander on your iPad connects to your computers with VNC, RDP and SSH, and opens your [Windows 365](Windows-365) Cloud PC.

**It is in TestFlight testing**, so there is no public download yet. It needs iPadOS 17.5 or newer, and is for iPad only.

## Start

1. Open the app and **Make your vault** with a master password. Nobody can reset it.
2. If asked, you can unlock with Face ID or Touch ID. Your password keeps working too.
3. Add a computer with **New session** (**+**), or bring yours over.

## Bring your sessions from your computer

1. On your computer, choose **Export…** (see [Import and export](Import-and-export)).
2. Get the file onto the iPad (iCloud Drive or AirDrop).
3. On the iPad: gear → **Import from your computer**.
4. Type the file's password, **Open**, then **Add**. Turn on **Replace what is here** to overwrite matches.

The iPad can't export.

## Connect

1. Tap a saved session, then **Connect**. A double-tap in the list connects too.
2. A computer found nearby or on Tailscale connects with one tap.
3. Answer the questions. For a new PC or server, compare the fingerprint if you can.
4. To leave, use the **…** menu → **Disconnect**. **Paste** is there too.

## Fingers

| Do this | Result |
|---|---|
| Tap | Click |
| Tap twice | Double-click |
| Hold, then lift, or tap with two fingers | Right-click |
| Hold, then move | Drag |
| Tap with three fingers | Middle-click |
| Slide two fingers | Scroll |
| Pinch | Zoom |

The bar at the bottom has extra keys and shortcuts. **Trackpad mode** makes your finger move the pointer like a trackpad.

## Lists

- **Nearby** shows computers on your Wi-Fi. Windows PCs don't announce themselves.
- **Shared logins** (gear): one name and password for several sessions.
- Hold a session to **Connect**, **Duplicate** or **Delete**.

## Tailscale

1. Choose **Link Tailscale…**.
2. **Open the page** and sign in.
3. Choose **Credential**, then **OAuth**. Under **Devices**, tick **Read** for **Core**, nothing else. Choose **Generate credential**.
4. Copy the client secret, come back and paste it.

The secret can only read your computer list. It stays in your vault. To connect, Tailscale must be on, on the iPad. **Unlink** is under Settings → **Tailscale**.

## SSH keys

Under **Key**, paste the private key, or choose **File**.

## Not on iPad

Export, separate windows, company rules, and quick connect.

## If it doesn't work

- **Nothing nearby:** tap **Allow Local Network in Settings to see computers nearby**.
- **Tailscale is off on this iPad:** turn it on in the Tailscale app.
- **This isn't a Tailscale client secret:** copy the one that starts with `tskey-client-`.
- **No live video: this iPad can't show it:** the normal mode is used.
- **That was wrong. Try again.:** check the name and password.
