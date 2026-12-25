# Windows 365

Use your work Cloud PC: Microsoft's Windows 365 page opens in a tab.

## Set it up

1. **New session** → **Windows 365**.
2. To stay signed in, turn on **Stay signed in on this computer** (a Mac needs macOS 14 or newer). Otherwise you sign in each time and nothing is kept.
3. On Windows you can also turn on **Use my Windows account**.
4. Click **Connect** and sign in.

A kept sign-in is stored by Microsoft Edge (Mac: by macOS), **outside** the vault. **Forget the sign-in** removes it (close the tab first). Deleting the session does too.

## In the tab

**Back**, **Load the page again** and **My Cloud PCs**. The site you're on is always shown. If signing in opens an extra window, it is hidden when you switch tabs or the vault locks.

On Windows, calls and files work as in Microsoft Edge: the page asks before it uses your microphone or camera. Your location, notifications and links to other programs are blocked.

## Not on a Mac

The Mac page uses Apple's WebKit, the engine of Safari.

- **Passkeys and security keys** don't work. Use your password and the Authenticator app.
- **Microphone, camera, and sending or saving files** don't work.
- Microsoft may say your browser isn't supported. Close that message.

If you need these, use Microsoft's Windows App, or open https://windows.cloud.microsoft in a browser.

## On an iPad

Set it up in the same way: **New session** → **Type** → **Windows 365**. A session you made on your computer and imported works unchanged. **Stay signed in on this iPad** is off at first; **Forget the sign-in** is in the same place.

Microsoft's page runs in Apple's WebKit, as a full desktop page. The top of the screen always shows which website you're on. **My Cloud PCs** and **Disconnect** are in the **…** menu.

> Microsoft supports this page on computers, not on tablets. If your Cloud PC doesn't open or doesn't work well, use Microsoft's Windows App for iPad.

**Signing in**

- **Password and Microsoft Authenticator** work. The page shows a number. Open Authenticator (on your phone, or on this iPad), type the number, and come back. If you used this iPad, unlock LabCommander again: the page is still there.
- **Passkeys and security keys don't work.** Apple only lets web browsers use them on other companies' sites. If Microsoft asks for one, choose **Other ways to sign in**.
- If your company only lets in managed devices, the sign-in may be refused. On an iPad your company manages, your administrator can turn on Microsoft's single sign-on for LabCommander (app ID `com.ajamaya.rustremote`).

**What doesn't work:** microphone, camera, location, printing, and sending or saving files.

**Keyboard, mouse and touch**

- Typing on a real keyboard goes to the Cloud PC. Microsoft's page uses these for keys that iPadOS or the page needs itself: **Option+F3** opens the Start menu, **Fn+Option+Up** switches windows, and **Fn+Control+Option+Backspace** is Ctrl+Alt+Del.
- iPadOS keeps some keys: **Command+Tab**, **Command+Space**, **Command+Shift+3** and **4**, and everything with the **Globe** key. **Command+N** makes a new session in LabCommander.
- Without a real keyboard, use the touch keyboard of Windows itself: long-press the taskbar in the Cloud PC, then turn it on under **Taskbar settings**. The iPad's own keyboard appears in ordinary text fields, such as Microsoft's sign-in, and the page moves up to make room.
- A mouse or trackpad works, also for right-clicking.

**When you leave the app**, iPadOS pauses it after a moment and the Cloud PC's picture stops. Your programs keep running in the cloud. When you come back, the page connects again or asks you to.

## If it doesn't work

- **Windows, the page won't start:** install Microsoft's "WebView2 Runtime" (built into Windows 11).
- **Your company only allows managed computers:** the sign-in may be refused. Use Microsoft's Windows App.
