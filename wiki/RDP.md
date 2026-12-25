# RDP (Windows PCs)

RDP is Microsoft's Remote Desktop. Nothing extra to install: Windows uses Microsoft's own Remote Desktop engine; the Mac version has its own built in.

The PC you connect to must have Remote Desktop turned on (Settings → System → Remote Desktop).

## Connect

1. **➕ New session** → **RDP (Windows PCs)**.
2. Enter the host, username and password. **Domain** is optional.
3. Click **▶ Connect**.

Login tips:

- Local account on that PC: `.\user` or `PCNAME\user`.
- Microsoft account: your full email address and its password (not your PIN).

## Options

- **Network**: **Auto**, **LAN (best quality)**, **Broadband / VPN**, **Cellular / high latency** or **Very slow (16-bit colour)**. The last two turn off wallpaper and animations.
- **Reconnect automatically if the connection drops**
- **Window size** (Mac: **Fixed size**). 0 × 0 means the default.
- **Resize remote desktop with the window**
- **Share clipboard**
- **Play remote sound here**
- **Admin / console session**
- **Only connect if the server's certificate is valid** (refuses self-signed PCs)
- **Ignore certificate errors (not recommended)**
- **RD Gateway** (for company gateways)
- **Mac only:** **Allow PCs without Network Level Authentication (not recommended)**. Without it, a PC that doesn't offer this check never gets your password.
- **Windows only:** **Full screen**, **Use all monitors**, **Extra FreeRDP args**, and H.264 graphics with FreeRDP.

## "Do you trust this PC?" (Mac)

The first time, the Mac version shows the PC's certificate fingerprint **before** your password is sent. Choose **Cancel**, **Connect once** or **Connect and remember**. If it later says the certificate has **CHANGED** and you don't know why, cancel and check.

On Windows, Windows shows its own certificate warnings.

## Keys

- The **Send keys** menu above the session has Ctrl+Alt+Del, the Windows key, Alt+Tab and more. On Windows, the remote screen is hidden while the menu is open.
- **On a Mac:** **Cmd** works as Ctrl (Cmd+C copies). **Option** works as Alt.

## Separate windows (Windows only)

**⚙ Settings → Where sessions open** lets you use separate windows instead of tabs, with Windows Remote Desktop (recommended) or FreeRDP 3 (install it yourself; it accepts a PC's first certificate without asking). Live video and Windows 365 always open in a tab. Then click **💾 Save settings**.
