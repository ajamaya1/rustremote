//! The Mac's side of the window: menu bar, Dock icon, closing and quitting.
//! Everything here runs on the main thread. The app hears about a menu click
//! through `take_commands` and `take_edits`, and says what it is doing with `update`.

use std::cell::{Cell, RefCell};

use crate::NAME;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionVersion, NSAlert, NSAlertFirstButtonReturn, NSApplication,
    NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSMenu, NSMenuItem, NSView, NSWindow,
    NSWindowDidExitFullScreenNotification, NSWindowStyleMask, NSWindowWillEnterFullScreenNotification,
};
use objc2_foundation::{NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSString, NSUserDefaults};

/// A menu item the app itself carries out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    About,
    CheckUpdates,
    Settings,
    Lock,
    NewSession,
    NewCredential,
    Import,
    Export,
    Find,
    FullScreen,
    SessionList,
    CloseWindow,
    ShowWindow,
    Help,
}

const COMMANDS: [Command; 14] = {
    use Command::*;
    [About, CheckUpdates, Settings, Lock, NewSession, NewCredential, Import, Export, Find, FullScreen, SessionList, CloseWindow, ShowWindow, Help]
};

/// The Edit menu, for whatever has the keyboard in the app's own window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// What the app is doing, as far as the menus care.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub unlocked: bool,
    /// A connected session is on screen: shortcuts belong to that computer.
    pub session_in_front: bool,
    /// It is in a window of its own.
    pub session_window: bool,
    /// A question is on screen that has to be answered first.
    pub busy: bool,
    pub can_export: bool,
    /// Is the session list showing?
    pub session_list: bool,
    pub full_screen: bool,
    /// Sessions that quitting would end.
    pub open_sessions: usize,
}

impl State {
    fn allows(&self, c: Command) -> bool {
        match c {
            Command::About | Command::FullScreen | Command::CloseWindow | Command::ShowWindow | Command::Help => true,
            Command::CheckUpdates | Command::Lock | Command::SessionList => self.unlocked,
            Command::Settings | Command::NewSession | Command::NewCredential | Command::Import | Command::Find => self.unlocked && !self.busy,
            Command::Export => self.unlocked && !self.busy && self.can_export,
        }
    }
}

/// An item whose shortcut is only there while no session has the keyboard.
struct Item {
    item: Retained<NSMenuItem>,
    command: Option<Command>,
    key: &'static str,
}

#[derive(Default)]
struct Ui {
    items: Vec<Item>,
    window: Option<Retained<NSWindow>>,
    /// Gets the clicks. AppKit doesn't keep it alive, so it stays here.
    _target: Option<Retained<Target>>,
    /// Asks the app to draw, so it notices the click.
    wake: Option<Box<dyn Fn()>>,
}

thread_local! {
    static UI: RefCell<Ui> = RefCell::default();
    static STATE: Cell<State> = const { Cell::new(State { unlocked: false, session_in_front: false, session_window: false, busy: false, can_export: false, session_list: false, full_screen: false, open_sessions: 0 }) };
    static COMMANDS_CLICKED: RefCell<Vec<Command>> = const { RefCell::new(Vec::new()) };
    static EDITS_CLICKED: RefCell<Vec<Edit>> = const { RefCell::new(Vec::new()) };
    /// Close the window once it is out of full screen.
    static HIDE_LATER: Cell<bool> = const { Cell::new(false) };
    /// The window's place before it went full screen.
    static NORMAL_FRAME: RefCell<Option<String>> = const { RefCell::new(None) };
    static ASKING: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RustRemoteMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(menuCommand:))]
        fn menu_command(&self, sender: &NSMenuItem) {
            if let Some(c) = usize::try_from(sender.tag()).ok().and_then(|i| COMMANDS.get(i)) {
                run(*c, self.mtm());
            }
        }

        /// Asked by AppKit whenever a menu opens or a shortcut is pressed.
        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item(&self, item: &NSMenuItem) -> bool {
            usize::try_from(item.tag()).ok().and_then(|i| COMMANDS.get(i)).is_some_and(|c| STATE.get().allows(*c))
        }

        #[unsafe(method(willEnterFullScreen:))]
        fn will_enter_full_screen(&self, _n: &NSNotification) {
            let now = window().map(|w| w.stringWithSavedFrame().to_string());
            NORMAL_FRAME.with(|f| *f.borrow_mut() = now);
        }

        #[unsafe(method(didExitFullScreen:))]
        fn did_exit_full_screen(&self, _n: &NSNotification) {
            if HIDE_LATER.take() {
                hide_window();
            }
        }
    }
);

fn window() -> Option<Retained<NSWindow>> {
    UI.with(|u| u.borrow().window.clone())
}

fn wake() {
    UI.with(|u| {
        if let Some(w) = &u.borrow().wake {
            w();
        }
    });
}

fn run(c: Command, mtm: MainThreadMarker) {
    match c {
        Command::About => return about(mtm),
        Command::CloseWindow => {
            if let Some(w) = NSApplication::sharedApplication(mtm).keyWindow() {
                w.performClose(None); // also the About window
            }
            return;
        }
        Command::ShowWindow => return show_window(),
        Command::Help => {}
        // Of the session's own window, not the main one.
        Command::FullScreen if STATE.get().session_window => {}
        _ => show_window(),
    }
    COMMANDS_CLICKED.with(|q| q.borrow_mut().push(c));
    wake();
}

fn about(mtm: MainThreadMarker) {
    let version = NSString::from_str(env!("CARGO_PKG_VERSION"));
    let none = NSString::from_str("");
    // SAFETY: both options take a string.
    unsafe {
        let options = NSDictionary::<NSString, AnyObject>::from_slices(&[NSAboutPanelOptionApplicationVersion, NSAboutPanelOptionVersion], &[version.as_ref(), none.as_ref()]);
        NSApplication::sharedApplication(mtm).orderFrontStandardAboutPanelWithOptions(&options);
    }
}

/// Menu clicks since the last call.
pub fn take_commands() -> Vec<Command> {
    COMMANDS_CLICKED.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// Was anything in the Edit menu clicked?
pub fn edits_waiting() -> bool {
    EDITS_CLICKED.with(|q| !q.borrow().is_empty())
}

/// Edit menu clicks since the last call.
pub fn take_edits() -> Vec<Edit> {
    EDITS_CLICKED.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

const CMD: NSEventModifierFlags = NSEventModifierFlags::Command;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;

/// AppKit adds items of its own to an Edit menu (dictation, emoji), with
/// shortcuts that would no longer reach a connected computer. It decides that
/// while the app starts, so this must be called before that.
pub fn before_start() {
    let yes = NSNumber::new_bool(true);
    let off = ["NSDisabledDictationMenuItem", "NSDisabledCharacterPaletteMenuItem"].map(NSString::from_str);
    // SAFETY: plain settings with a yes/no value, for this run only.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&NSDictionary::from_slices(&[&*off[0], &*off[1]], &[yes.as_ref(), yes.as_ref()])) };
}

/// Puts the menu bar in place. `wake` must make the app draw a frame.
pub fn install(mtm: MainThreadMarker, view: &NSView, wake: impl Fn() + 'static) {
    let app = NSApplication::sharedApplication(mtm);
    // No "Show Tab Bar" and the like: this app has its own tabs.
    NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);

    let target: Retained<Target> = {
        let t = Target::alloc(mtm).set_ivars(());
        // SAFETY: the plain NSObject initialiser.
        unsafe { msg_send![super(t), init] }
    };
    let mut b = Builder { mtm, target: &target, items: Vec::new() };
    let bar = NSMenu::new(mtm);

    let m = b.menu(&bar, NAME);
    b.command(&m, &format!("About {NAME}"), Command::About, "", CMD);
    b.command(&m, "Check for Updates…", Command::CheckUpdates, "", CMD);
    b.line(&m);
    b.command(&m, "Settings…", Command::Settings, ",", CMD);
    b.command(&m, "Lock Vault", Command::Lock, "l", CMD);
    b.line(&m);
    let services = NSMenu::new(mtm);
    b.fixed(&m, "Services", None, "", CMD).setSubmenu(Some(&services));
    b.line(&m);
    // These three stay with the Mac, also in a session, as in every Mac app.
    b.fixed(&m, &format!("Hide {NAME}"), Some(sel!(hide:)), "h", CMD);
    b.fixed(&m, "Hide Others", Some(sel!(hideOtherApplications:)), "h", CMD | NSEventModifierFlags::Option);
    b.fixed(&m, "Show All", Some(sel!(unhideAllApplications:)), "", CMD);
    b.line(&m);
    b.fixed(&m, &format!("Quit {NAME}"), Some(sel!(terminate:)), "q", CMD);

    let m = b.menu(&bar, "File");
    b.command(&m, "New Session", Command::NewSession, "n", CMD);
    b.command(&m, "New Credential", Command::NewCredential, "n", CMD | SHIFT);
    b.line(&m);
    b.command(&m, "Import…", Command::Import, "", CMD);
    b.command(&m, "Export…", Command::Export, "", CMD);
    b.line(&m);
    // Not AppKit's own action: that gets a "Close All" beside it, whose
    // shortcut would be taken from a connected computer.
    b.command(&m, "Close Window", Command::CloseWindow, "w", CMD);

    let m = b.menu(&bar, "Edit");
    b.system(&m, "Undo", sel!(undo:), "z", CMD);
    b.system(&m, "Redo", sel!(redo:), "z", CMD | SHIFT);
    b.line(&m);
    b.system(&m, "Cut", sel!(cut:), "x", CMD);
    b.system(&m, "Copy", sel!(copy:), "c", CMD);
    b.system(&m, "Paste", sel!(paste:), "v", CMD);
    b.system(&m, "Select All", sel!(selectAll:), "a", CMD);
    b.line(&m);
    b.command(&m, "Find Session", Command::Find, "f", CMD);

    let m = b.menu(&bar, "View");
    b.command(&m, "Session List", Command::SessionList, "", CMD);
    b.command(&m, "Enter Full Screen", Command::FullScreen, "f", CMD | NSEventModifierFlags::Control);

    // Not given to `setWindowsMenu`: AppKit would add its own window-moving
    // shortcuts, which a connected computer would then no longer get.
    let m = b.menu(&bar, "Window");
    b.system(&m, "Minimize", sel!(performMiniaturize:), "m", CMD);
    b.system(&m, "Zoom", sel!(performZoom:), "", CMD);
    b.line(&m);
    b.command(&m, NAME, Command::ShowWindow, "", CMD);

    let m = b.menu(&bar, "Help");
    b.command(&m, &format!("{NAME} Help"), Command::Help, "?", CMD);

    let items = b.items;
    app.setServicesMenu(Some(&services));
    // AppKit takes any menu called Help for the one to search in, with a
    // shortcut of its own. Naming another one stops that.
    app.setHelpMenu(Some(&NSMenu::new(mtm)));
    app.setMainMenu(Some(&bar));

    let window = view.window();
    let center = NSNotificationCenter::defaultCenter();
    if let Some(w) = &window {
        // SAFETY: both methods exist on `target` and take the notification.
        unsafe {
            center.addObserver_selector_name_object(&target, sel!(willEnterFullScreen:), Some(NSWindowWillEnterFullScreenNotification), Some(w));
            center.addObserver_selector_name_object(&target, sel!(didExitFullScreen:), Some(NSWindowDidExitFullScreenNotification), Some(w));
        }
    }
    add_edit_methods(view);
    add_app_methods(&app);
    UI.with(|u| *u.borrow_mut() = Ui { items, window, _target: Some(target), wake: Some(Box::new(wake)) });
    show_state(STATE.get());
}

struct Builder<'a> {
    mtm: MainThreadMarker,
    target: &'a Target,
    items: Vec<Item>,
}

impl Builder<'_> {
    fn menu(&self, bar: &NSMenu, title: &str) -> Retained<NSMenu> {
        let m = NSMenu::initWithTitle(self.mtm.alloc(), &NSString::from_str(title));
        let holder = NSMenuItem::new(self.mtm);
        holder.setTitle(&NSString::from_str(title));
        holder.setSubmenu(Some(&m));
        bar.addItem(&holder);
        m
    }

    fn line(&self, m: &NSMenu) {
        m.addItem(&NSMenuItem::separatorItem(self.mtm));
    }

    /// An item whose shortcut never changes.
    fn fixed(&self, m: &NSMenu, title: &str, action: Option<Sel>, key: &str, mods: NSEventModifierFlags) -> Retained<NSMenuItem> {
        // SAFETY: every action used here takes the sender, as menu actions do.
        let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(self.mtm.alloc(), &NSString::from_str(title), action, &NSString::from_str(key)) };
        i.setKeyEquivalentModifierMask(mods);
        m.addItem(&i);
        i
    }

    /// Goes to whatever has the keyboard, so it also works in file dialogs.
    fn system(&mut self, m: &NSMenu, title: &str, action: Sel, key: &'static str, mods: NSEventModifierFlags) {
        let item = self.fixed(m, title, Some(action), key, mods);
        self.items.push(Item { item, command: None, key });
    }

    fn command(&mut self, m: &NSMenu, title: &str, c: Command, key: &'static str, mods: NSEventModifierFlags) {
        let item = self.fixed(m, title, Some(sel!(menuCommand:)), key, mods);
        item.setTag(COMMANDS.iter().position(|x| *x == c).map_or(-1, |i| i as isize));
        // SAFETY: `target` has this method and is kept for as long as the menu.
        unsafe { item.setTarget(Some(self.target)) };
        self.items.push(Item { item, command: Some(c), key });
    }
}

/// Tells the menus what the app is doing now. Cheap when nothing changed.
pub fn update(new: State) {
    if STATE.replace(new) != new {
        show_state(new);
    }
}

fn show_state(s: State) {
    UI.with(|u| {
        for i in &u.borrow().items {
            i.item.setKeyEquivalent(&NSString::from_str(if s.session_in_front { "" } else { i.key }));
            match i.command {
                Some(Command::FullScreen) => i.item.setTitle(&NSString::from_str(if s.full_screen { "Exit Full Screen" } else { "Enter Full Screen" })),
                Some(Command::SessionList) => i.item.setState(if s.session_list { NSControlStateValueOn } else { NSControlStateValueOff }),
                _ => {}
            }
        }
    });
}

// ---------- methods added to the toolkit's own classes ----------

fn add_method(class: &AnyClass, name: Sel, f: Imp, types: &std::ffi::CStr) {
    // SAFETY: the callers pass a function that matches `types`. A method the
    // class already has is left alone.
    unsafe { objc2::ffi::class_addMethod((class as *const AnyClass).cast_mut(), name, f, types.as_ptr()) };
}

/// Lets the window's content answer the Edit menu, like a text field does.
fn add_edit_methods(view: &NSView) {
    unsafe extern "C-unwind" fn edit(_: *mut AnyObject, cmd: Sel, _: *mut AnyObject) {
        let e = [
            (sel!(undo:), Edit::Undo),
            (sel!(redo:), Edit::Redo),
            (sel!(cut:), Edit::Cut),
            (sel!(copy:), Edit::Copy),
            (sel!(paste:), Edit::Paste),
            (sel!(selectAll:), Edit::SelectAll),
        ];
        if let Some((_, e)) = e.into_iter().find(|(s, _)| *s == cmd) {
            EDITS_CLICKED.with(|q| q.borrow_mut().push(e));
            wake();
        }
    }
    // SAFETY: `Imp` is any method; `types` below says how this one is called.
    let f = unsafe { std::mem::transmute::<unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject), Imp>(edit) };
    for s in [sel!(undo:), sel!(redo:), sel!(cut:), sel!(copy:), sel!(paste:), sel!(selectAll:)] {
        add_method(view.class(), s, f, c"v@:@");
    }
}

/// Dock clicks and quitting arrive at the app's delegate, which is winit's.
fn add_app_methods(app: &NSApplication) {
    unsafe extern "C-unwind" fn reopen(_: *mut AnyObject, _: Sel, _: *mut AnyObject, _visible: Bool) -> Bool {
        show_window();
        Bool::YES
    }
    unsafe extern "C-unwind" fn should_quit(_: *mut AnyObject, _: Sel, _: *mut AnyObject) -> usize {
        match MainThreadMarker::new() {
            Some(mtm) => usize::from(ask_to_quit(mtm)), // 0 = cancel, 1 = quit now
            None => 1,
        }
    }
    let Some(d) = app.delegate() else { return };
    let object: &AnyObject = d.as_ref();
    // SAFETY: `Imp` is any method; `types` says how these are called.
    unsafe {
        let r = std::mem::transmute::<unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject, Bool) -> Bool, Imp>(reopen);
        let q = std::mem::transmute::<unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize, Imp>(should_quit);
        add_method(object.class(), sel!(applicationShouldHandleReopen:hasVisibleWindows:), r, if cfg!(target_arch = "aarch64") { c"B@:@B" } else { c"c@:@c" });
        add_method(object.class(), sel!(applicationShouldTerminate:), q, c"Q@:@");
    }
    // AppKit looks once at which methods a delegate has: make it look again.
    app.setDelegate(None);
    app.setDelegate(Some(&d));
}

/// The question before open sessions are cut off. None: just quit.
fn quit_question(open: usize) -> Option<String> {
    match open {
        0 => None,
        1 => Some("1 session is open. Quitting ends it.".into()),
        n => Some(format!("{n} sessions are open. Quitting ends them.")),
    }
}

fn ask_to_quit(mtm: MainThreadMarker) -> bool {
    let Some(text) = quit_question(STATE.get().open_sessions) else { return true };
    if ASKING.replace(true) {
        return false; // the question is already on screen
    }
    let a = NSAlert::new(mtm);
    a.setMessageText(&NSString::from_str(&format!("Quit {NAME}?")));
    a.setInformativeText(&NSString::from_str(&text));
    a.addButtonWithTitle(&NSString::from_str("Quit"));
    a.addButtonWithTitle(&NSString::from_str("Cancel"));
    let quit = a.runModal() == NSAlertFirstButtonReturn;
    ASKING.set(false);
    quit
}

// ---------- the window ----------

/// Brings the window back after it was closed or minimised.
pub fn show_window() {
    HIDE_LATER.set(false);
    if let Some(w) = window() {
        if w.isMiniaturized() {
            w.deminiaturize(None);
        }
        w.makeKeyAndOrderFront(None);
        wake();
    }
}

/// Closing the window leaves the app and its sessions running. Returns false
/// if the window must leave full screen first (the caller asks for that); it
/// then disappears by itself.
pub fn hide_window() -> bool {
    let Some(w) = window() else { return true };
    // A hidden full-screen window would leave an empty black screen behind.
    if w.styleMask().contains(NSWindowStyleMask::FullScreen) {
        HIDE_LATER.set(true);
        return false;
    }
    w.orderOut(None);
    true
}

/// Where the window is, as text for `set_window_place`.
pub fn window_place() -> Option<String> {
    let w = window()?;
    if w.styleMask().contains(NSWindowStyleMask::FullScreen) {
        return NORMAL_FRAME.with(|f| f.borrow().clone());
    }
    Some(w.stringWithSavedFrame().to_string())
}

/// Puts the window where it was. AppKit moves it if the display is gone.
pub fn set_window_place(place: &str) {
    if let Some(w) = window() {
        w.setFrameFromString(&NSString::from_str(place));
        if w.screen().is_none() {
            w.center();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_clicked() {
        let locked = State::default();
        let home = State { unlocked: true, can_export: true, ..locked };
        for c in COMMANDS {
            let always = matches!(c, Command::About | Command::FullScreen | Command::CloseWindow | Command::ShowWindow | Command::Help);
            assert_eq!(locked.allows(c), always, "{c:?} while locked");
            assert!(home.allows(c), "{c:?} on Home");
        }
        assert!(!State { can_export: false, ..home }.allows(Command::Export), "the company turned it off");
        assert!(!State { busy: true, ..home }.allows(Command::NewSession));
    }

    #[test]
    fn quitting_asks_only_with_open_sessions() {
        assert_eq!(quit_question(0), None);
        assert!(quit_question(1).unwrap().starts_with("1 session is"));
        assert!(quit_question(3).unwrap().starts_with("3 sessions are"));
    }
}
