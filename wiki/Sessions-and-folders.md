# Sessions and folders

A **session** is a saved computer: its address, login and options.

## Add one

Click **New session**, or press **Ctrl+N** (Mac: **Cmd+N**) on the Home screen.

## The edit screen

Click a session that isn't connected to edit it. You'll find its **Name**, **Folder**, **Protocol**, **Host**, **Port**, **Login**, options and **Notes**.

- Changes are saved by themselves when you pick something else or close RustRemote.
- **Ctrl+S** (Mac: **Cmd+S**) saves right away.
- **● Not saved yet** shows while there are changes. **↶ Undo changes** goes back.
- A new session you don't want: click **Cancel**.
- Editing a connected session? Click **Save and reconnect** to use the changes now.

## Folders

1. Type a name in the **Folder** box (for example `Home` or `Office`), or choose one with the arrow beside it.
2. Or right-click a session → **📁 Move to folder** → a folder, or **New folder…**.

Right-click a folder for **Connect all**, **Disconnect all**, **New session here** and **Rename folder…**. Sessions without a folder appear under **No folder**.

## Finding a session

Press **Ctrl+F** (Mac: **Cmd+F**) on the Home screen and start typing. It searches names, addresses and folders. Press **Enter** to connect to the first match.

## Connecting and disconnecting

| Do this | Result |
|---|---|
| Double-click a session | Connect. Double-click again to disconnect. |
| Middle-click a connected session | Disconnect |
| Click a connected session | Show its tab |
| Right-click a session | **Connect**, **Connect as…** (type a different login), **Show**, **Disconnect**, **Reconnect**, **Edit** and more |

The dot shows the state: green = connected, yellow = connecting, orange = reconnecting, red = ended with an error, empty ring = not connected.

**Mac:** no middle button on your trackpad or mouse? Double-click, or right-click → **Disconnect**.

## A session in its own window

Right-click a VNC or SSH tab (Mac: also RDP) → **Move to its own window**. It stays connected. **Back to a tab** in that window puts it back; closing the window disconnects. Windows come back at the same size and place until you quit RustRemote. When the vault locks, these windows hide their picture too.

Windows 365 sessions stay in tabs. On Windows, RDP sessions do too: see [Separate windows](RDP#separate-windows-windows-only).

## Duplicate and delete

- **Duplicate:** right-click → **⧉ Duplicate**. You get a copy with "(copy)" in its name. Its saved password isn't copied.
- **Delete:** right-click → **Delete…**, then click **Click again to delete** on the screen that opens. (From the edit screen: **Delete**, then **Click again to delete**.) The saved password is deleted too.

## Tabs

- Click a tab to switch. Its cross or a middle-click closes it.
- Right-click a tab for **Reconnect**, **Reconnect as…**, **Show log**, **Edit session** and **Close**.
- **Full screen** shows only the session. **Exit full screen** brings everything back.
- The button at the top left hides or shows the session list.

While you're inside a session, your keys go to the other computer, so Home screen shortcuts don't apply.

## Closing the app

- Ending the app ends open sessions, also those in their own windows, so it asks first: "2 sessions are open. Quitting ends them." It doesn't ask during an update you started, or when Windows shuts down or signs out.
- **Windows:** closing the main window ends the app. **Mac:** closing the window doesn't end anything: RustRemote and its open sessions keep running. Click its Dock icon to get the window back. **Quit** ends the app.
- The main window comes back where you left it. If that screen is gone, it opens on one you can see.

## On a Mac: the menus

- The menu bar has New Session, Import, Export, Settings, Lock Vault, full screen and more. The menus also work inside a session; their shortcuts don't, because those keys go to the other computer. Only **Cmd+Q**, **Cmd+H**, **Option+Cmd+Q** and **Option+Cmd+H** always stay with your Mac.
- **Edit** → **Copy** and **Paste** inside a session do what Cmd+C and Cmd+V do there.
