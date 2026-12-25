# Connecting to a Mac

Control a Mac's screen using its built-in **Screen Sharing** (VNC), from Windows or from another Mac.

## Set up the Mac you want to control

1. Open **System Settings → General → Sharing**.
2. Turn on **Screen Sharing**, then click the **(i)** next to it.
3. Allow your user.
4. Optional: turn on "VNC viewers may control screen with password" for a simple password (8 characters at most).

## Set up the session

1. **New session** → **VNC**.
2. Type the Mac's name or IP address.
3. **Username**: your Mac account name. Leave it empty for a VNC password.
4. Click **Connect**.

## Two ways of showing the screen

- **Standard VNC.** Works with any Mac. Under **VNC options**, **Connection** can be **Auto (measure latency and adapt)**, **LAN (best quality)**, **Broadband / VPN**, **Cellular / high latency (16-bit colour)** or **Very slow (256 colours)**.
- **[Live video](Live-video).** Smoother and encrypted, for newer Macs. It is on by default.

Standard VNC doesn't encrypt the screen or what you type. That is fine on your own network. Away from home use [Tailscale](Tailscale), a VPN or an [SSH](SSH) port forward.

## Other options

- **View only**
- **Share clipboard** (plain Western text only)
- **Use Ctrl as Command** (Windows)
- **Allow unencrypted VNC over the internet**: leave it off.
- **Allow the old Mac login**: leave it off, unless an older Mac is refused without it.

## Buttons above the screen

- **Fit** or **Actual size**
- **Switch app**, **Spotlight**, **Mission Control**, **Force Quit**
- **Mac commands**: more shortcuts, a **Custom shortcut**, and **Type clipboard text** for login screens where paste doesn't work

## If it doesn't work

- **"this computer can't prove it is your Mac":** check the address first. If it really is an older Mac on your own network, turn off **Live video** and turn on **Allow the old Mac login**.
- **"Tailscale is off":** turn Tailscale on and try again.
- **The connection drops:** the tab stays open and keeps trying to reconnect.
- **No picture with Live video:** see [Live video](Live-video#if-it-doesnt-work).
