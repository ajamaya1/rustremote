# Credentials

There are two ways to give a session its login.

## A login for one session

In the edit screen, leave **Credential** set to **Enter below (this session only)**, and fill in **Username**, **Domain** (RDP only) and **Password**.

## A shared credential

Use this when many computers have the same login. Change it once and they all follow.

1. Click **🔑 New credential**.
2. Fill in **Name**, **Username**, **Domain** (if needed) and **Password**.
3. Click **💾 Save**.
4. In a session, choose it from the **Credential** list.

Your credentials are listed under **🔑 Credentials** on the left. Deleting one removes its password, and sessions that used it go back to their own login.

## Saved passwords

A saved password shows as **•••••••• (saved, type to replace)**. Click **Forget** to remove it. Passwords are stored only inside [the vault](The-vault).

## When you're asked to log in

If no password is saved, a **Log in to …** box appears when you connect.

1. Type the username and password.
2. Tick **Remember password (saved in the encrypted vault)** if you want to skip this next time. (Not offered for Quick connect, or if your company has turned password saving off.)
3. Click **Connect**.

Wrong password saved? Right-click the session → **🔑 Connect as…**, or right-click the tab → **Reconnect as…**.

**SSH with a key file:** you won't be asked for a password.
