//! Typing a login into a remote session: what may be typed, and how each kind
//! of session wants it. Nothing here knows about screens or password managers.
//!
//! The text goes out as key presses to one session. It never touches the
//! clipboard, is never written down, and is wiped when it is dropped.

use zeroize::Zeroizing;

/// Longer than any password a site or computer takes. Also keeps one login
/// within what a session can queue at once.
pub const MAX: usize = 200;

/// How a session takes text. What can't arrive right is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Way {
    /// VNC sends the name of a key and the other computer finds it on its own
    /// keyboard. Plain English characters are on nearly every keyboard; others
    /// are silently left out by a Mac's password boxes.
    KeyNames,
    /// RDP sends the character itself. Keyboard layout and Caps Lock don't matter.
    Characters,
    /// Microsoft's Remote Desktop control only takes keys, by position. Which
    /// characters those make is checked where the keys are looked up.
    Keys,
    /// A terminal gets the text as it is.
    Terminal,
}

/// Where a login would go. `link` changes with every (re)connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Target {
    pub link: u64,
    pub way: Way,
    /// False if a password would probably be shown: a terminal that doesn't
    /// seem to ask for one.
    pub asks: bool,
}

/// One press while typing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Char(char),
    Tab,
    Enter,
}

/// What to type. Has no `Debug`, so it can't end up in a log.
pub struct Fill {
    first: Zeroizing<String>,
    /// Typed after a Tab.
    second: Option<Zeroizing<String>>,
    enter: bool,
}

impl Fill {
    pub fn one(text: Zeroizing<String>, enter: bool) -> Self {
        Self { first: text, second: None, enter }
    }

    /// User name, Tab, password.
    pub fn both(user: Zeroizing<String>, password: Zeroizing<String>, enter: bool) -> Self {
        Self { first: user, second: Some(password), enter }
    }

    /// Whether all of it can be typed this way. The error is for the user.
    pub fn check(&self, way: Way) -> Result<(), String> {
        if way == Way::Terminal && self.second.is_some() {
            return Err("A terminal asks for the user name and the password one at a time.".into());
        }
        for text in std::iter::once(&self.first).chain(&self.second) {
            if text.is_empty() {
                return Err("This login has nothing to type there: it is empty.".into());
            }
            if text.chars().count() > MAX {
                return Err("This is too long to be a user name or password, so nothing was typed.".into());
            }
            // A line break would press Enter; other codes would act as shortcuts.
            if text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
                return Err("This has a line break or a hidden control character in it, so nothing was typed.".into());
            }
            if way == Way::KeyNames && !text.is_ascii() {
                return Err("This has a character that isn't on every keyboard (like é). Over VNC it could arrive wrong, so nothing was typed. Type it by hand.".into());
            }
        }
        Ok(())
    }

    pub fn presses(&self) -> impl Iterator<Item = Press> + '_ {
        let second = self.second.iter().flat_map(|s| std::iter::once(Press::Tab).chain(s.chars().map(Press::Char)));
        self.first.chars().map(Press::Char).chain(second).chain(self.enter.then_some(Press::Enter))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(t: &str) -> Fill {
        Fill::one(t.to_string().into(), false)
    }
    const ALL: [Way; 4] = [Way::KeyNames, Way::Characters, Way::Keys, Way::Terminal];

    #[test]
    fn what_is_refused() {
        for way in ALL {
            assert!(one("p@ss W0rd!~").check(way).is_ok());
            for bad in ["", "a\nb", "a\r", "a\tb", "\u{1b}[A", "a\u{0}", "a\u{7f}", "a\u{85}", "a\u{2028}b", &"x".repeat(MAX + 1)] {
                assert!(one(bad).check(way).is_err(), "{bad:?} {way:?}");
            }
            assert!(one(&"é".repeat(MAX)).check(way).is_ok() == (way != Way::KeyNames));
        }
        let both = |u: &str, p: &str| Fill::both(u.to_string().into(), p.to_string().into(), true);
        assert!(both("me", "secret").check(Way::Characters).is_ok());
        assert!(both("me", "sec\nret").check(Way::Characters).is_err());
        assert!(both("", "secret").check(Way::Characters).is_err());
        assert!(both("me", "").check(Way::Characters).is_err());
        assert!(both("me", "secret").check(Way::Terminal).is_err(), "Tab completes words in a shell");
    }

    #[test]
    fn messages_never_repeat_the_secret() {
        for bad in ["hunter2\n", "hunter2é", &"hunter2".repeat(99)] {
            for way in ALL {
                assert!(!one(bad).check(way).err().unwrap_or_default().contains("hunter2"));
            }
        }
    }

    #[test]
    fn order_of_presses() {
        let text = |f: &Fill| {
            f.presses()
                .map(|p| match p {
                    Press::Char(c) => c,
                    Press::Tab => '>',
                    Press::Enter => '!',
                })
                .collect::<String>()
        };
        assert_eq!(text(&one("ab")), "ab");
        assert_eq!(text(&Fill::one("ab".to_string().into(), true)), "ab!");
        assert_eq!(text(&Fill::both("me".to_string().into(), "pw".to_string().into(), true)), "me>pw!");
    }
}
