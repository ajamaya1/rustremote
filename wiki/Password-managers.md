<!-- pending: branch passwords -->
# Password managers

Use a login you keep in 1Password or a KeePass file, without copying it.

**Not in the app yet.** The engine is being built and there are no screens or buttons for it.

## What is being built

1. Read logins from a **KeePass** file (`.kdbx`, versions 3.1 and 4). The app only reads it.
2. Ask **1Password** through its command line tool.
3. Type the login into the session as key presses. It never goes to the clipboard.

For 1Password you will need: the **1Password CLI**, and in 1Password's settings **Integrate with 1Password CLI** and Windows Hello (Mac: Touch ID) unlock.

## If it doesn't work

Nothing to fix yet: this is not released.
