# Building the iPad app's Tailscale part

An iPad app can't ask the Tailscale app for its list of computers. So LabCommander has a small Tailscale device of its own inside. People sign in to it once. It is made with [Tailscale's own library](https://github.com/tailscale/libtailscale) (BSD-3-Clause), which is written in Go.

Only the iPad app has it. Windows and Mac ask the Tailscale program on the computer.

## What you need

| What | Which |
|---|---|
| A clone of `https://github.com/tailscale/libtailscale` | It must have commit `6e39932dde8ba75d13a79281cb0792d78e74e79f`. Changed files in the clone don't matter. |
| Go for Mac, from `https://go.dev/dl/` | 1.27.5. Check its SHA-256 against that page. |

Say where they are, in the environment or, for Xcode's own window, in `ios/Local.xcconfig` (not in git):

```sh
export LIBTAILSCALE_DIR=<folder of the clone>
export GO_DIR=<folder of Go, with bin/go in it>
```

```
LIBTAILSCALE_DIR = <folder of the clone>
GO_DIR = <folder of Go>
```

Without them the build stops and says what to set. `GOPATH`, `GOMODCACHE` and `GOCACHE` are used if you set them.

Then build the app as in [BUILDING.md](BUILDING.md). Xcode runs `ios/build-core.sh`, and that runs `ios/Tailscale/build.sh`. It takes the library's source from the commit itself, adds our files, and makes `libtailnode.a` in Xcode's build folder. The first time, Go downloads the other modules; the commit's `go.sum` names the exact contents of each. The result is never committed.

## The files

| Where | What |
|---|---|
| `ios/Tailscale/node.go` | The device: sign in, list, connect |
| `ios/Tailscale/export.go`, `ios/Core/tailnode.h` | Its C interface |
| `ios/Tailscale/build.sh` | The build, with the commit, the Go version, and the list of Tailscale's features left out |
| `ios/RustRemote/TailscaleDevice.swift` | When it runs, its folder, the sign-in sheet |
| `src/via.rs` | Connections through it, for VNC, SSH, RDP and live video |
| `ios/Tailscale/standin/` | A made-up Tailscale for tests |

## Tests

None of them reach the real Tailscale.

```sh
ios/Tailscale/build.sh test            # the device alone, on the Mac
cargo test --lib via                   # the Rust side, with a made-up device
```

In the simulator, with a made-up Tailscale and a made-up Mac, both on this Mac:

```sh
cargo test --lib ffi::tests::stand_in -- --ignored --nocapture     # says its address
ios/Tailscale/build.sh stand-in 127.0.0.1:8765 <address of the made-up Mac>
TAILSCALE_STAND_IN=http://127.0.0.1:8765 \
    ios/Walkthrough/run.sh <simulator id> <path to RustRemote.app> ios/Walkthrough/pad-tailscale.txt <folder for pictures>
```

The walkthrough replaces the sign-in sheet, which belongs to iPadOS. The sheet and the real sign-in need a person, see below.

### By hand, on a real iPad

1. Turn the Tailscale app off, or delete it. Open LabCommander and tap **Sign in to Tailscale**.
2. iPadOS asks if the app may use `tailscale.com` to sign in. Continue, and sign in as usual. Your password manager or passkey should be offered.
3. The sheet should close by itself, and your computers appear.
4. Connect to a Mac, a PC and a Linux computer.
5. Close the app fully and open it again. The computers should come back without signing in.
6. Leave the app for ten minutes, or change from Wi-Fi to mobile data. The list should be right again within seconds.
7. In Tailscale's web page, under **Machines**, `labcommander-ipad` should be there.
8. Settings > **Tailscale** > **Sign out of Tailscale**. It should be gone from **Machines**, or show as expired.

## A newer version of the library

1. Put the new commit, and the Go version its `go.mod` asks for, in `ios/Tailscale/build.sh`.
2. Compare Tailscale's `feature/buildfeatures` with the list in `build.sh`. Leave out what is new, unless the app needs it.
3. Run the tests, then `ios/Tailscale/build.sh licences`, and update the table in `ios/THIRD-PARTY-IOS.md`.
4. Do the steps by hand.

## Safety

| Question | Answer |
|---|---|
| What does it listen on? | One UDP port, on every network the iPad is on: Tailscale's own encrypted traffic (WireGuard), as in any Tailscale app. Packets that aren't from the user's network are dropped. It has no other port, and its control interface is not on a port at all. |
| Can others in the Tailscale network connect to the iPad? | No. "Shields up" is on, and nothing in it accepts connections. A test tries. |
| Can other apps on the iPad use it? | No. Connections are handed over inside the app. For that a port on the iPad itself opens for a moment, and only takes the app's own connection. A Remote Desktop session keeps one open, and drops anyone but the app itself. Tests try. |
| Could a connection miss the network and go out in the open? | No. Only computers in the user's list are dialled, and the result is checked to be inside the network. |
| Where is the device's key? | In the app's own folder, encrypted by iPadOS, readable by the app only, and left out of backups. Signing out deletes it, also without internet. |
| Can the app see the Tailscale password? | No. The page opens in iPadOS's own sign-in sheet, and only if it is on `tailscale.com`. |
| Does it send logs to Tailscale? | No. That part isn't compiled in. A network that insists on such logs refuses the app, and the app says so. |
| What does Tailscale's server learn? | What it learns of any device: its name, system, addresses and when it is online. |
| What could Tailscale's server do? | Name computers and hand out their keys, as for any device; "tailnet lock" guards against that and works here. It can also tell a device's program to quit, which here ends the app. The computers' own logins and SSH keys are checked as always. |
