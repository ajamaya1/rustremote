# SessionView

What you see and touch while connected: the remote picture, the terminal, the key bar,
and everything fingers, Pencil, mouse and keyboard do. It knows nothing about VNC, RDP or
SSH, and uses no outside packages.

```swift
final class MyConnection: SessionLink {              // input comes out here
    let controller = SessionController()             // keep one per session
    let picture = SessionPicture()                   // pictures go in here, from any thread
    init() { controller.link = self }                // held weakly
    func pointer(_ event: PointerEvent) { … }
    func key(_ event: KeyEvent) { … }
    func text(_ text: String) { … }
}

PictureSession(controller: c.controller, picture: c.picture, bar: .mac([…]))
TerminalSession(controller: c.controller, terminal: screen, bar: .terminal([…]))
```

- **Pictures:** `resize`, then `update` with changed BGRA rectangles, or `show` a
  `CVPixelBuffer`. Use one writer thread.
- **Terminal:** the emulator changes a `TerminalScreen`. Lines that scroll off go to
  `addHistory`. For Control and Alt, use a `KeyEvent`'s `baseCharacters` and `modifiers`.
- **Locking:** call `controller.suspend()` when the vault locks and `resume()` after. Leaving
  the app and losing the keyboard let go of held keys by themselves.
- **Capturing a mouse:** set `wantsPointerCapture`. The window's root must be a
  `SessionHostingController`; a SwiftUI `WindowGroup` doesn't pass the request on.
- **Info.plist:** `UIApplicationSupportsIndirectInputEvents` must be `YES`, or a mouse looks
  like a finger.

## Checking

- `swift test` runs the unit tests on a Mac, including real Metal drawing.
- `Demo/SessionDemo.xcodeproj` shows both views without a connection. Started with
  `-selftest`, it drives them with made-up touches and keys and prints the result.
- `Demo/UITests` sends real touches and keys. It needs Xcode's simulator support.
