<!-- pending: branch ipad -->
# iPad app

LabCommander on your iPad connects to your computers with VNC, RDP and SSH.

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

- **Nearby** shows computers on your Wi-Fi by itself. Macs show with Screen Sharing or Remote Login on. Windows PCs don't announce themselves.
- A computer from Nearby never gets a saved password by itself. **Save in my list** keeps it for next time.
- **Shared logins** (gear): one name and password for several sessions.
- Hold a session to **Connect**, **Duplicate** or **Delete**.

## Tailscale

1. Tap **Sign in to Tailscale** in the list.
2. Sign in on Tailscale's page, as you always do.

Your computers appear, and one tap connects. You do this once. You don't need the Tailscale app on the iPad.

- LabCommander shows as a device in your Tailscale account, as **labcommander-ipad**. It only connects out: nothing can connect to it.
- To stop, use gear → **Tailscale** → **Sign out of Tailscale**.
- If the Tailscale app is on, connections go through that instead.

## SSH keys

Under **Key**, paste the private key, or choose **File**.

## Not on iPad

Windows 365, export, separate windows, company rules, and quick connect.

## If it doesn't work

- **Nothing nearby:** tap **Allow Local Network in Settings to see computers nearby**.
- **Tailscale asks you to sign in again:** Tailscale does this now and then. Sign in once more.
- **Someone who manages your Tailscale network has to approve this iPad:** ask them, or approve it yourself on Tailscale's website under **Machines**.
- **Can't reach Tailscale:** check the internet connection. The list comes back by itself.
- **No live video: this iPad can't show it:** the normal mode is used.
- **That was wrong. Try again.:** check the name and password.
