# Logins

Keep one login and use it for many sessions. Change it once and they all follow.

## A saved login

1. Click the key at the top (**New login**).
2. Fill in **Name**, **User name**, **Domain** (if needed) and **Password**.
3. Click **Save**.
4. In a session, pick it in **Login**.

They are listed under **Logins** on the left. Deleting one removes its password; sessions that used it go back to their own login.

To give one session its own login, leave **Login** on **Enter below (this session only)**.

## One login for a whole folder

1. Right-click the folder → **Login for this folder** → pick one.
2. Sessions there that have no login of their own use it, and so do new ones.
3. To use it for all of them, choose **Use it for all sessions here** in the same menu.

In a session this shows as **Same as the folder (name)**. Move the session to another folder and it uses that folder's login, or none. The app tells you when that happens.

## Another login, just once

Right-click a session → **Connect with** → a saved login, or **Another login…**. The session itself doesn't change. (With no saved logins yet, this is called **Connect as…**.)

## Use 1Password or KeePass

A saved login can take its password from your password manager instead: see [Password managers](Password-managers).

## Saved passwords

You never have to save one: leave **Password** empty and you're asked when you connect.

A saved password shows **Saved, type to replace**. **Forget** removes it. Passwords are only stored in [the vault](The-vault).

## When you're asked to log in

1. A **Log in to …** box appears if no password is saved.
2. Type the user name and password.
3. Tick **Remember password** to skip this next time. (Not for an address you didn't save as a session, if your company turned saving off, or if you typed another user name than the saved login has.)
4. Click **Connect**.

If you connect several sessions with the same login, you type it once. **Skip this one** goes on with the next, **Cancel** stops them all.

SSH with a key file doesn't ask.

## If it doesn't work

**The last user name or password was not accepted:** click **Reconnect**. The app asks for the login again, and what you type replaces the wrong password if you let it remember.
