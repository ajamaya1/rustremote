# Password managers

Type a login into the computer you're connected to, without copying it and without installing anything there. The login can come from this app, from 1Password or from a KeePass file.

## Fill a login

1. In a connected session, click **Fill login**, or press **Ctrl+Shift+L** (Mac: **Cmd+Shift+L**).
2. Check the computer named at the top. Only that one gets the login.
3. Choose **Password**, **User name**, **Both** (with Tab between) or **One-time code**.
4. Search, pick a login and press **Enter**.

Click into the right box on the other computer first. Enter is only pressed there if you tick **Press Enter afterwards**.

Nothing goes to the clipboard. If you switch tabs or windows, or the connection drops, nothing is typed. If you approved it in another window, the app asks once more before it types.

For a session in its own window, the box opens in the main window.

| Session | Works | Good to know |
|---|---|---|
| VNC, live video | Yes | Only plain characters. A password with, for example, é is refused, because it could arrive wrong |
| RDP on a Mac | Yes | Any character |
| RDP on Windows | Yes | Use the button: the shortcut goes to the other PC. That PC must use the same keyboard layout as yours. Characters your keyboard doesn't have are refused, and Caps Lock must be off |
| SSH | Yes | User name and password one at a time |
| Windows 365 | No | It's a web page from Microsoft: type the login there by hand |
| Sessions in other programs' windows | No | Turn on **Tabs in this window** in Settings |

## Set up 1Password

1. Install the **1Password CLI** from 1Password's website. The app doesn't install it for you.
2. In 1Password's settings, turn on **Security → Unlock using Windows Hello** (Mac: **Touch ID**).
3. Turn on **Developer → Integrate with 1Password CLI**.
4. In this app: **Settings → Password managers → 1Password**.

1Password asks you to approve when a login is needed. This app never sees your 1Password password.

## Set up KeePass

1. Go to **Settings → Password managers**.
2. Next to **KeePass file**, click **Choose…** and pick your `.kdbx` file (version 3.1 or 4). Add the key file if you use one.
3. The app asks for the file's password when it's needed. It is only kept if you tick **Keep it in the encrypted vault**.

The file is only read, never changed.

## Link a shared login

1. Open a login under **Credentials**.
2. Click **Use a login from my password manager…** and pick one.
3. Click **Save**.

The password is then fetched each time you connect and never saved here. A dropped connection that comes back by itself doesn't ask again.

## On an iPad

The iPad app has no **Fill login** and can't open 1Password or KeePass. A linked login asks for the password there.

## Bitwarden

Not supported. Its program only works if other programs on your computer can see your master password or a key to your whole vault.

## If it doesn't work

- **1Password isn't found:** check the four steps above. The program must be in the place its installer uses.
- **"didn't answer in time":** open and unlock 1Password first, then try again.
- **Nothing was typed:** the box says why. Try again.
- **No Fill login button:** the session isn't connected, or your company turned this off.
