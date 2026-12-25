# Sessions in their own windows

Put a session in its own window, so you can see two computers side by side or use a second screen.

## Move it out

1. Right-click the session's tab.
2. Choose **Move to its own window**. It stays connected.
3. To put it back, choose **Back to a tab** in that window. Closing the window disconnects.

Windows come back at the same size and place until you quit. When the vault locks, they hide their picture.

| | VNC and SSH | RDP | Windows 365 |
|---|---|---|---|
| Windows | Yes | No | No |
| Mac | Yes | Yes | No |

## Windows only: always use separate windows

1. Open **Settings → Where sessions open**.
2. Turn **Tabs in this window** off.
3. Choose **RDP app for separate windows**: **Windows Remote Desktop** (recommended) or **FreeRDP 3**.

On a Mac the switch is always on: only Windows can open sessions in other programs.

Live video and Windows 365 always open in a tab. Sessions running this way are listed under **Separate windows**, with **Log**, **Disconnect**, **Reconnect** and **Remove**.

## If it doesn't work

- **No "Move to its own window":** that kind of session stays in a tab (see the table).
- **FreeRDP "Not found yet":** install FreeRDP 3, or give its path in **Path to wfreerdp.exe**. It accepts a PC's first certificate without asking.
