<!-- pending: branch ipad -->
# iPad app

LabCommander on your iPad connects to your computers with VNC, RDP and SSH, and opens your [Windows 365](Windows-365) Cloud PC.

**It is in TestFlight testing**, so there is no public download yet. It needs iPadOS 17.5 or newer, and is for iPad only. It is always in landscape, and fills the screen.

## Start

1. Open the app and **create your vault** with a master password. Nobody can reset it.
2. If asked, you can unlock with Face ID or Touch ID. Your password keeps working too.
3. Add a computer with **New session** (**+**), or bring yours over.
4. To connect without saving, use **Quick connect** (the bolt) and type a name or address.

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
4. To leave, use the **…** menu → **Disconnect**. **Paste**, **Reconnect**, **Reconnect as…** and **Edit** are there too.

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

- **On this network** shows computers on your Wi-Fi by itself. Macs show with Screen Sharing or Remote Login on. Windows PCs don't announce themselves.
- A computer from there never gets a saved password by itself. **Save in my list** keeps it for next time.
- **Credentials** (gear): one name and password for several sessions.
- Hold a session: **Connect**, **Connect as…** (or **Connect with** another credential), **Edit**, **Rename**, **Duplicate**, **Move to folder**, **New session in this folder**, **Delete**.
- Hold a folder's name: **Connect all**, **Disconnect all**, **New session here**, **Rename**.

## A session's settings

A session made on a computer shows the same settings here, with the same names: **Domain**, the speed (**Connection** for VNC, **Network** for RDP), the RDP screen size, SSH **Port forwards**, **Jump host** and more, under **More**. Settings the iPad has no use for aren't shown, and stay as they were when you save.

## Mac commands

With a Mac on screen, the **⌘** button has the same commands as on a computer: apps and windows, system, screenshots, the Control key, **Custom shortcut** and **Type clipboard text**.

## Keyboard

With a keyboard attached, hold **Command** to see the shortcuts for the list: **⌘N** new session, **⌘K** quick connect, **⌘F** search, **⌘E** edit, **⌘D** duplicate, **⌘L** lock, **⌘,** settings. While a computer is on screen the keys go to it.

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

Separate windows, a vault without a lock, and syncing between devices.

Of a session's settings: **Use all monitors**, **Full screen** (the iPad always is), extra FreeRDP and ssh arguments, forwarding the ssh-agent, and a key file (paste the key instead). They stay saved for your computer.

## If it doesn't work

- **Nothing nearby:** tap **Allow Local Network in Settings to see computers nearby**.
- **Tailscale asks you to sign in again:** Tailscale does this now and then. Sign in once more.
- **Someone who manages your Tailscale network has to approve this iPad:** ask them, or approve it yourself on Tailscale's website under **Machines**.
- **Can't reach Tailscale:** check the internet connection. The list comes back by itself.
- **No live video: this iPad can't show it:** the normal mode is used.
- **That was wrong. Try again.:** check the name and password.
