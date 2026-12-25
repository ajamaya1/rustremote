# Sessions and folders

A session is a saved computer: its address, login and options.

## Add one

Click **New session**, or press **Ctrl+N** (Mac: **Cmd+N**). Only **Host** is needed. You can paste a whole address there, such as `ssh://me@server:2222`.

## Connect without saving

Type an address in the search box and press **Enter**. `me@server` or `ssh server` opens a terminal, `vnc server` a Mac or Linux screen, anything else Remote Desktop. To keep it, right-click its tab → **Save as session…**.

## Connect and disconnect

| Do this | Result |
|---|---|
| Double-click a session, or press **Enter** | Connects |
| Double-click one that is open, but not on screen | Goes to it |
| Double-click the one on screen | Disconnects |
| Middle-click an open session | Disconnects |

- Disconnected by mistake? Click **Reconnect** at the bottom, within 15 seconds.
- A terminal asks first, as programs in it would stop. With a **tmux session** set, it doesn't.
- Don't want a double-click to disconnect? Turn off **Settings → Sessions → Double-click ends the session on screen**.
- **Enter** never disconnects.

The mark beside a session: a full dot is connected, a half dot is connecting, a red cross ended with an error, an empty ring is not connected.

## Change one

Click a session that isn't connected. For one that is, right-click → **Edit**, or press **Ctrl+E** (Mac: **Cmd+E**).

- Changes save by themselves when you pick something else or close the app.
- **Ctrl+S** (Mac: **Cmd+S**) or **Save** saves now. **Cancel** goes back to how it was.
- What can't work is shown in red below the field.
- For a connected session, click **Save and reconnect** to use the changes now.

## Rename, duplicate, delete

- **Rename:** press **F2**, or right-click → **Rename**. Type the name in the list. **Enter** keeps it, **Esc** doesn't.
- **Duplicate:** right-click → **Duplicate**. The copy has the same login and password.
- **Delete:** press **Del**, or right-click → **Delete**. It goes at once, with its password. **Undo** at the bottom brings both back, for 15 seconds. You're only asked first if it is connected.

## Folders

- **New:** right-click a folder or an empty place in the list → **New folder**, and type its name.
- **Move:** drag sessions to a folder, or right-click → **Move to folder**.
- **Fold:** click the folder. It stays that way.
- **Rename:** **F2**. Give it the name of another folder to put the two together.
- **Delete:** **Delete folder** keeps its sessions; they move to **No folder**.
- **One login for all:** see [Logins](Logins).

Right-click a folder for **Connect all** and **Disconnect all** too.

## Several at once

1. Hold **Ctrl** (Mac: **Cmd**) and click sessions, or **Shift** for all in between. **Ctrl+A** takes the whole list.
2. Connect, disconnect, move or delete them together, on the page or by right-click.

## Find one

Press **Ctrl+F** (Mac: **Cmd+F**) and type. **Enter** connects the first one found, the arrow keys pick another.

- **Favorites:** right-click → **Add to favorites**. They are at the top of the list.
- Click **Home** (twice, if a session's settings are open) to see what is open now, your favorites and the last ones used.

## Keys

| Key (on the Mac, Cmd in place of Ctrl) | Does |
|---|---|
| Up, Down | Next session |
| Left, Right | Fold or unfold a folder |
| Enter | Connect, or go to it |
| F2, Del | Rename, delete |
| Ctrl+E | Edit |
| Ctrl+N, Ctrl+Shift+N | New session, new login |
| Ctrl+F, Ctrl+K | Search, quick connect |
| Ctrl+Z | Undo |
| Ctrl+L | Lock the vault |
| Ctrl+, | Settings |

Inside a session your keys go to the other computer. **Ctrl+Alt+Home** (Mac: **Cmd+Shift+Esc**) brings you back to the list.

## When a computer's key changed

Every computer proves itself with a key, which the app remembers the first time. If it shows another one later, you see **this computer's key has changed**. That is normal after a reinstall. It can also mean that someone answers in its place.

1. Make sure you know why it changed.
2. Click **Reconnect**, then **Forget the old key and connect**.
3. Compare the new fingerprint if you can.

You can do it earlier too: right-click the session → **Forget this computer's key…**. Your password stays saved. This is for SSH and RDP. Not for RDP through FreeRDP, which keeps its own list.

## Tabs

- Click a tab to switch. Its cross, or a middle-click, ends it.
- Right-click a tab for the same menu as in the list, and **Show log**.
- **Full screen** shows only the session. **Exit full screen** brings it all back.
- **Windows:** **F11** does the same, in every kind of session. In full screen the bar hides; move the mouse to the top edge to see it. **Ctrl+Alt+Home** goes back to the list. The other computer doesn't get these keys.
- **Show or hide the session list** is at the top left.

## Closing the app

- Ending the app ends open sessions, also those in their own windows, so it asks first. It doesn't ask during an update you started, or when Windows shuts down or signs out.
- **Windows:** closing the main window ends the app. **Mac:** the app and its sessions keep running, see [Mac menus, closing and quitting](Mac-menus-and-quitting).
- The main window comes back where you left it. If that screen is gone, it opens on one you can see.
- **Windows:** **Settings** → **Hide from screenshots and screen sharing** keeps the app's windows out of pictures, recordings and shared screens, yours included. While the vault is locked, the small taskbar preview shows nothing of your sessions.

## If it doesn't work

See [Troubleshooting](Troubleshooting).
