# Credentials

Keep one login and use it for many sessions. Change it once and they all follow.

## A shared login

1. Click the key at the top (**New credential**).
2. Fill in **Name**, **Username**, **Domain** (if needed) and **Password**.
3. Click **Save**.
4. In a session, pick it in **Credential**.

They are listed under **Credentials** on the left. Deleting one removes its password; sessions that used it go back to their own login.

To give one session its own login, leave **Credential** on **Enter below (this session only)**.

## Use 1Password or KeePass

A shared login can take its password from your password manager instead: see [Password managers](Password-managers).

## Saved passwords

A saved password shows **Saved, type to replace**. **Forget** removes it. Passwords are only stored in [the vault](The-vault).

## When you're asked to log in

1. A **Log in to …** box appears if no password is saved.
2. Type the username and password.
3. Tick **Remember password** to skip this next time. (Not for Quick connect, or if your company turned saving off, or if you typed another name than the shared login has.)
4. Click **Connect**.

SSH with a key file doesn't ask.

## If it doesn't work

Wrong password saved? Right-click the session → **Connect as…**, or the tab → **Reconnect as…**.
