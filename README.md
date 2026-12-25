# LabCommander

A remote-connection manager for Windows and macOS, written in Rust, with an iPad app on the same code. It is built to hold up on slow and high-latency links. The code, folders and packages use its first name, **RustRemote**, and so do the desktop builds until the rename is finished.

| | Windows | Mac | iPad (branch `ipad`, being tested) |
|---|---|---|---|
| RDP | Microsoft's Remote Desktop control | IronRDP | IronRDP |
| VNC, mainly for Mac Screen Sharing | Yes | Yes | Yes |
| Live video from Macs with Apple silicon | NVIDIA card or Windows' HEVC decoder | Apple silicon | Yes |
| SSH terminal | The system's `ssh.exe` | The system's `ssh` | Built in |
| Windows 365 | Edge (WebView2) | Apple's WebKit | Apple's WebKit |
| Encrypted vault | Password, Windows Hello, security key | Password, Touch ID | Password, Face ID or Touch ID |
| Tailscale computers in the list | Yes | Yes | Yes, with a read-only credential |
| Updates from inside the app | Yes | Yes | No |

The iPad app is not in the App Store, and there is no iPhone app.

## Install

Download from [Releases](https://github.com/ajamaya1/rustremote/releases/latest):

- **Windows** (64-bit, 10 or later): the `-x64.msi` file.
- **Mac** (Apple silicon, macOS 12 or later): the `-mac-arm64.zip` file. Intel Macs have to [build it](docs/BUILDING.md).

Neither is signed with a paid certificate, so Windows and macOS warn on first start.

## Use

The user guide is in [`wiki/`](wiki/Home.md). Start with [Installing](wiki/Installing.md) and [Getting started](wiki/Getting-started.md).

For many PCs: the MSI installs silently (`msiexec /i <file>.msi /qn /norestart`), and `deploy/` holds Group Policy and Intune templates and a sample Mac configuration profile. See [Group policy](wiki/Group-policy.md).

## Build

```sh
cargo build --release
```

Tools, versions and the Mac and iPad steps: [docs/BUILDING.md](docs/BUILDING.md). Everything is built and tested on the owner's own computers. There is no CI, on purpose.

## For developers

- [Architecture](docs/ARCHITECTURE.md): where everything is
- [Building](docs/BUILDING.md) and [releasing](docs/RELEASING.md)
- [Change control](docs/CHANGE-CONTROL.md) and the [change records](docs/change-records.md)
- [Changelog](CHANGELOG.md)
- [Security](SECURITY.md)

## Licence

No licence has been chosen for LabCommander's own code yet, so there is no permission to reuse it beyond what GitHub's terms give. What it is built from, with licences, is in [THIRD-PARTY.md](THIRD-PARTY.md). Live video builds on [OrchardScreen](https://github.com/shenxianovo/OrchardScreen) (MIT).
