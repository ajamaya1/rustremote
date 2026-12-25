//! The Mac's menu bar against the real AppKit. Not the usual test harness:
//! AppKit only works on a program's main thread.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main()
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType, NSEvent, NSEventModifierFlags as Mods, NSEventType, NSMenu,
        NSView, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSDate, NSPoint, NSRect, NSRunLoop, NSSize, NSString};
    use rustremote::mac_menu::{self as menu, Command, Edit, State};

    define_class!(
        // SAFETY: NSObject has no rules for its subclasses.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "TestDelegate"]
        struct Delegate;
        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl NSApplicationDelegate for Delegate {}
    );
    define_class!(
        // SAFETY: a plain view that takes the keyboard.
        #[unsafe(super(NSView))]
        #[thread_kind = MainThreadOnly]
        #[name = "TestView"]
        struct View;
        impl View {
            #[unsafe(method(acceptsFirstResponder))]
            fn accepts(&self) -> bool {
                true
            }
        }
    );

    /// Every shortcut in the menus, as (modifiers, key, title).
    fn shortcuts(m: &NSMenu, out: &mut Vec<(usize, String, String)>) {
        for i in m.itemArray() {
            let key = i.keyEquivalent().to_string();
            if !key.is_empty() {
                out.push((i.keyEquivalentModifierMask().0, key, i.title().to_string()));
            }
            if let Some(s) = i.submenu() {
                shortcuts(&s, out);
            }
        }
    }

    fn press(bar: &NSMenu, key: &str, mods: Mods) -> bool {
        let k = NSString::from_str(key);
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown, NSPoint::new(0.0, 0.0), mods, 0.0, 0, None, &k, &k, false, 0,
        );
        bar.performKeyEquivalent(&e.expect("a key event"))
    }

    pub fn main() {
        let mtm = MainThreadMarker::new().expect("main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        // SAFETY: plain initialisers of the classes above.
        let delegate: Retained<Delegate> = unsafe { msg_send![super(Delegate::alloc(mtm).set_ivars(())), init] };
        app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let rect = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(400.0, 300.0));
        // SAFETY: as above; the window is never closed, so it isn't released twice.
        let (window, view): (Retained<NSWindow>, Retained<View>) = unsafe {
            let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
            (
                NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false),
                msg_send![super(View::alloc(mtm).set_ivars(())), initWithFrame: rect],
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setContentView(Some(&view));

        // In the order of the app: the toolkit has started when it is our turn.
        menu::before_start();
        app.finishLaunching();
        menu::install(mtm, &view, || {});
        window.makeFirstResponder(Some(&view));
        window.orderFront(None);
        // AppKit adds items of its own a little later.
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(1.0));
        let bar = app.mainMenu().expect("a menu bar");
        let titles: Vec<String> = bar.itemArray().iter().map(|i| i.title().to_string()).collect();
        assert_eq!(titles, [rustremote::NAME, "File", "Edit", "View", "Window", "Help"]);

        // ---- which keys the menu takes ----
        let home = State { unlocked: true, can_export: true, ..State::default() };
        menu::update(home);
        let mut keys = Vec::new();
        shortcuts(&bar, &mut keys);
        println!("on Home: {keys:?}");
        for k in [",", "c", "v", "x", "a", "w", "m", "q", "h", "n"] {
            assert!(keys.iter().any(|(m, key, _)| key == k && *m == Mods::Command.0), "Cmd+{k} is missing");
        }

        menu::update(State { session_in_front: true, open_sessions: 1, ..home });
        let mut keys = Vec::new();
        shortcuts(&bar, &mut keys);
        println!("in a session: {keys:?}");
        let mut left: Vec<&str> = keys.iter().map(|(_, _, t)| t.as_str()).collect();
        left.sort();
        let mut kept = ["Hide Others".to_string(), format!("Hide {}", rustremote::NAME), format!("Quit {}", rustremote::NAME)];
        kept.sort();
        assert_eq!(left, kept, "only what the Mac kept before there was a menu");

        // And by really pressing them. (Not Cmd+Q and Cmd+H: they would work.)
        let typed = "abcdefgijklmnoprstuvwxyz0123456789,./;'[]\\-=`?+ \r\t\u{8}\u{1b}\u{7f}\u{f700}\u{f701}\u{f702}\u{f703}\u{f704}\u{f70e}\u{f729}\u{f72b}\u{f72c}\u{f72d}";
        let all = [Mods::Command, Mods::Control, Mods::Option, Mods::Shift, Mods::Function];
        for c in typed.chars() {
            for bits in 0..1 << all.len() {
                let mods = all.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).fold(Mods::empty(), |m, (_, f)| m | *f);
                assert!(!press(&bar, &c.to_string(), mods), "the menu took {c:?} with {mods:?} from the session");
            }
        }
        assert!(menu::take_commands().is_empty() && menu::take_edits().is_empty());

        // Back on Home they work, and only where they make sense.
        menu::update(home);
        assert!(press(&bar, ",", Mods::Command));
        assert_eq!(menu::take_commands(), [Command::Settings]);
        menu::update(State::default());
        press(&bar, ",", Mods::Command);
        assert!(menu::take_commands().is_empty(), "nothing opens while the vault is locked");
        menu::update(home);

        // ---- Edit menu ----
        for (s, e) in [(sel!(copy:), Edit::Copy), (sel!(paste:), Edit::Paste), (sel!(selectAll:), Edit::SelectAll)] {
            // SAFETY: an action with no sender, sent the way AppKit does.
            let ok: bool = unsafe { msg_send![&*view, tryToPerform: s, with: None::<&AnyObject>] };
            assert!(ok);
            assert_eq!(menu::take_edits(), [e]);
        }

        // ---- closing, the Dock icon, quitting ----
        assert!(window.isVisible());
        let place = menu::window_place().expect("a place");
        assert!(menu::hide_window());
        assert!(!window.isVisible());
        // SAFETY: the two methods the menu code adds to the delegate.
        unsafe {
            let _: bool = msg_send![&*delegate, applicationShouldHandleReopen: &*app, hasVisibleWindows: false];
            assert!(window.isVisible(), "a click on the Dock icon brings the window back");
            let quit: usize = msg_send![&*delegate, applicationShouldTerminate: &*app];
            assert_eq!(quit, 1, "nothing open: no question");
        }

        // ---- where the window was ----
        let old = window.frame();
        window.setFrame_display(NSRect::new(NSPoint::new(300.0, 200.0), NSSize::new(500.0, 350.0)), false);
        menu::set_window_place(&place);
        assert_eq!(window.frame(), old);
        // A display that is gone.
        menu::set_window_place("90000 90000 400 300 90000 90000 1920 1080 ");
        assert!(app.windows().iter().any(|w| *w == *window));
        println!("after a missing display: {:?}, on a screen: {}", window.frame(), window.screen().is_some());
        println!("mac_menu: ok");
    }
}
