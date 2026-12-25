# Getting started

## 1. Create your vault

The first time RustRemote opens, you see **Create your vault**. Choose how to unlock it:

| Choice | What it means |
|---|---|
| **Windows Hello** (Mac: **Touch ID**) | Use your face, fingerprint or PIN (Mac: Touch ID or your Mac's login password). Nothing to type. |
| **A master password** | At least 15 characters. Four or more unrelated words work well. |
| **No lock** | It's always open for you on this computer. See [the risk](The-vault). |

Then:

1. **Windows Hello, Touch ID or No lock:** a **recovery code** is shown. Write it down and keep it away from the computer. It is shown only now. Tick **I have saved the recovery code**, then click **Create vault**.
2. **Master password:** type it twice, then click **Create vault**.

> **Important:** a forgotten master password can't be recovered. Nobody can get it back for you.

If you used an older version of RustRemote, you'll see **Create vault and import** and your old sessions come with you.

## 2. Add your first computer

1. Click **New session**.
2. Give it a **Name**.
3. Choose the **Protocol**: RDP for Windows PCs, VNC for Macs, SSH for a terminal.
4. Type the **Host** (the computer's name or IP address).
5. Under **Login**, type the username and password. Leave the password blank if you'd rather be asked each time.
6. Click **Save**.

## 3. Connect

Click **Connect**, or double-click the session in the list on the left. It opens in a tab.

To go back to your list, click **🏠 Home**.

## Quick connect

Just want to get into a computer once? Click the lightning bolt at the top (**Quick connect**, or **Ctrl+K**; Mac: **Cmd+K**), pick RDP, VNC or SSH, type the host (or `host:port`), and click **Connect**. Nothing is saved.

Next: [Sessions and folders](Sessions-and-folders)
