# Live video from a Mac

See a Mac's screen smoothly, at up to 60 pictures a second, fully encrypted.

## What you need

- **The Mac you control:** Apple silicon, macOS 14 or newer, one screen.
- **Your device:** a Mac with Apple silicon, an iPad whose chip can decode this video, or a Windows PC with an NVIDIA graphics card (RTX 20 series or newer) or Microsoft's **HEVC Video Extensions** (Microsoft Store).
- A **Mac account** name and password.
- Network ports UDP 5900 and 5901 open between the two.

## Use it

1. Open the VNC session's settings.
2. Under **VNC options**, leave **Live video** on.
3. Add your Mac user name.
4. Click **Connect**. The tab says **Live video**.

There is no sound yet. Live video always opens in a tab, unless you move it out yourself.

## On an iPad

Live video also looks after the battery:

- It stops when you leave the session, lock the vault or go to another app, and starts again when you come back. After half a minute away the connection is closed too, so coming back takes a moment longer.
- In Low Power Mode, or when the iPad is hot, it shows 30 pictures a second at most, and 10 when it is very hot.
- When the network changes, for example from Wi-Fi to cellular, it checks at once whether the Mac still answers, and connects again if not. With [Tailscale](Tailscale) your Mac stays reachable on any network.
- The picture is made to fit the space you give it. The Mac keeps its own screen size.

## If it doesn't work

The tab says why. It does not switch to standard mode by itself: turn **Live video** off.

- **Needs your Mac user name:** add it to the session.
- **The Mac has two screens:** live video works with one.
- **Port 5901 is in use:** another live session uses it, or someone is viewing your own Mac right now.
- **Stutters on Windows:** without a suitable graphics card, the processor does the work.
