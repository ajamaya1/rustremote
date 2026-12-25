# Connecting to a Mac

RustRemote uses the Mac's built-in **Screen Sharing** (VNC). This works from Windows and from another Mac.

## Set up the Mac you want to control

1. Open **System Settings → General → Sharing**.
2. Turn on **Screen Sharing**, then click the **(i)** next to it.
3. Allow your user. You can then log in with your Mac username and password.
4. Optional: turn on "VNC viewers may control screen with password" to use a simple VNC password (8 characters at most). Then leave the username in RustRemote blank.

## Set up the session

1. **New session** → **VNC**.
2. Enter the Mac's name or IP address.
3. Username: your **Mac account name** (or blank for a VNC password).

## Two ways of showing the screen

**Standard VNC (classic).** Works with any Mac. Choose **Connection**: **Auto** (best for most people), **LAN (best quality)**, **Broadband / VPN**, **Cellular / high latency (16-bit colour)** or **Very slow (256 colours)**.

**Live video (high performance).** Smooth, encrypted 60 pictures a second. It is on by default (**VNC options → Live video**) and needs **all** of this:

- you connect from a **Mac** with Apple silicon, an **iPad** whose chip can decode this video, or from a **Windows** PC with an NVIDIA graphics card (RTX 20 series or newer) or Microsoft's **HEVC Video Extensions** (many PCs have them; otherwise get them from the Microsoft Store). Without a graphics card that can decode this video, the processor does it, which can stutter when the whole screen moves,
- the Mac you connect to has Apple silicon, macOS 14 or newer and one screen,
- you log in with a Mac account,
- UDP ports 5900 and 5901 are open between the two, and not used by another live session on your computer. If you connect from a Mac, nobody can be viewing that Mac's own screen live over the same network at that moment. Having Screen Sharing turned on is fine.

If it can't start, the tab tells you why. It does **not** switch to standard mode by itself: turn off **Live video** in the session. There's no sound yet.

**On an iPad**, live video also looks after the battery:

- It stops when you leave the session, lock the vault or go to another app, and starts again when you come back. After half a minute away the connection is closed too, so coming back takes a moment longer.
- In Low Power Mode, or when the iPad is hot, it shows 30 pictures a second at most, and 10 when it is very hot.
- When the network changes, for example from Wi-Fi to cellular, it checks at once whether the Mac still answers, and connects again if not. With [Tailscale](Tailscale) your Mac stays reachable on any network.
- The picture is made to fit the space you give it. The Mac keeps its own screen size.

## Other options

- **View only (don't send keyboard/mouse)**
- **Share clipboard (both ways)**. Only plain Western (Latin-1) text.
- **Use Ctrl as Command (Windows key becomes Control)** (Windows). Alt acts as Option.
- **Allow unencrypted VNC over the internet (not recommended)**. Leave it off.
- **Allow the old Mac login (can't check that it's really your Mac)**. Leave it off, unless an older Mac is refused without it.

> Standard VNC doesn't encrypt the screen or what you type. Away from home, use a VPN such as [Tailscale](Tailscale), or an [SSH](SSH) port forward.

## "This computer can't prove it is your Mac"

RustRemote only gives your Mac login to a Mac that proves it already knows your account. If you see this message, check the address first. If it really is an older Mac on your own network, turn off **Live video** and turn on **Allow the old Mac login**.

## "Tailscale is off"

The session uses a Tailscale address, but Tailscale isn't running on this computer. Turn it on and try again.

## Buttons above the screen

- **⌘ Tab**, **🔍 Spotlight**, **▦ Mission Control**, **⌥⌘⎋ Force Quit**
- **⌘ Mac commands ▾**: apps and windows, system actions, screenshots, Control-key shortcuts and a **Custom shortcut**
- **⌨ Type clipboard text**: types your clipboard as keystrokes, handy where paste doesn't work (login screens)
- **Fit** or **Actual size**

If the connection drops, RustRemote keeps the tab open and tries to reconnect for up to 10 minutes.
