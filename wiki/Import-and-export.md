# Import and export

Back up your sessions, or move them to another computer. Find both under **Settings → Back up or move to another computer**.

## Export

1. Click **Export…**.
2. Tick **Include saved passwords** if you want them.
3. Enter your **master password** to confirm it's you (if you never chose one, this is your first recovery code).
4. Choose a password for the file (at least 15 characters). Nobody can recover it.
5. Click **Choose file and export…**. You get a `.rrexport` file.

Delete the file when you no longer need it.

## Import

1. On the other computer, install LabCommander and create a vault.
2. Go to **Settings** and click **Import…**.
3. Choose the file and type its password.
4. You see what's inside. If some items already exist, choose **Keep what's in this vault** or **Replace it with what's in the file**.
5. Click **Import**.

You can also import a copied `vault.rrv`. If it requires a passkey, you need both its master password and its recovery code.

**Only import files you trust.** LabCommander warns you if sessions contain extra command-line settings, which can run programs.

## What doesn't travel

Passkeys, "Unlock with Windows" or "Unlock with this Mac", and the list of trusted RDP certificates stay behind.

## If it doesn't work

- **Export… is greyed out:** your company turned it off.
- **Wrong password:** use the password of the file, or of the copied vault.

The [iPad app](iPad) can import these files too.
