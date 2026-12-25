# RDP (Windows PCs)

Use a Windows PC's screen with Microsoft's Remote Desktop.

Windows uses Microsoft's own Remote Desktop. The Mac version has its own built in. The PC needs Remote Desktop turned on (Settings → System → Remote Desktop).

## Connect

1. **New session** → **RDP**.
2. Type the host, user name and password. **Domain** is optional.
3. Click **Connect**.

- Local account on that PC: `.\user` or `PCNAME\user`.
- Microsoft account: your full email and its password (not your PIN).

## RDP options

- **Network**: **Auto**, **LAN (best quality)**, **Broadband / VPN**, **Cellular / high latency**, **Very slow (16-bit colour)**. The last two turn off wallpaper and animations.
- **Reconnect automatically**
- **Full screen**
- **Window size** (Mac: **Fixed size**). Empty means automatic.
- **Resize with the window**
- **Share clipboard**
- **Play remote sound here**
- **Admin session**
- **Only connect with a valid certificate**
- **Ignore certificate errors** (not recommended)
- **RD Gateway**
- **Mac only:** **Allow PCs without Network Level Authentication** (not recommended).
- **Windows only:** **Use all monitors**, and with FreeRDP also **H.264 graphics** and **Extra FreeRDP arguments** (shown once **RDP app for separate windows** is **FreeRDP 3**).

## "Do you trust this computer?" (Mac)

The first time, you see the PC's fingerprint **before** your password is sent. Choose **Cancel**, **Connect once** or **Connect and remember**. If you later see **This computer's key has changed** and don't know why, cancel and check.

On Windows, Windows shows its own warnings.

To be asked again, right-click the session → **Forget this computer's key…**.

## Keys

- The **Send keys** menu has Ctrl+Alt+Del, the Windows key, Alt+Tab and more. On Windows the picture hides while the menu is open.
- On a Mac, **Cmd** works as Ctrl and **Option** as Alt.

To use other windows instead of tabs, see [Windows for sessions](Own-windows).

## If it doesn't work

The tab says why. The usual reasons:

- **The PC can't be reached:** is it on, awake, with Remote Desktop turned on?
- **The name or password isn't accepted:** click **Reconnect** and type them again.
- **This account isn't allowed to use Remote Desktop:** someone who manages the PC can allow it.
- **Didn't offer Network Level Authentication (Mac):** turn it on in the PC's Remote Desktop settings.
- Right-click the tab → **Show log** for details.
