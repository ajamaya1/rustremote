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
4. Type the file's password and tap **Open**. You see what will be added.
5. Tap **Import**.

The other way works too: gear → **Export**. See [Import and export](Import-and-export#on-an-ipad).

## Your vault

Password, Face ID, locking, recovery codes and backups are in [The vault](The-vault#on-an-ipad).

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

The list always has a **Tailscale** section. Signing in from the app is being added; until then the section can't show your computers.

Once it works: online and offline computers are listed, one tap connects, and pulling the list down looks again.

A computer you saved with its Tailscale address works today, with the Tailscale app on.

## SSH keys

Under **Key**, paste the private key, or choose **File**.

## Not on iPad

Windows 365, separate windows, a vault without a lock, and quick connect.

## If it doesn't work

- **Nothing nearby:** tap **Allow Local Network in Settings to see computers nearby**.
- **Tailscale is off on this iPad:** turn it on in the Tailscale app. **Hide** removes the line.
- **No live video: this iPad can't show it:** the normal mode is used.
- **That was wrong. Try again.:** check the name and password.
