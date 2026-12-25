//! What is carried over: sessions, logins, the folder of each session, and the
//! folders themselves, cut out of the vault's contents, and put back without
//! touching what belongs to one device only.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use zeroize::Zeroizing;

use super::{hash, Id, In, Out};

/// Fields of a session that stay on the device where they were set: they
/// depend on its screen, files or sign-in, or could start programs on it.
pub const STAYS: &[&[&str]] = &[
    &["group"], // these two travel as an item of their own
    &["folder_login"],
    &["closed"], // a folder that is folded up
    &["cloud"],
    &["rdp", "fullscreen"],
    &["rdp", "width"],
    &["rdp", "height"],
    &["rdp", "multimon"],
    &["rdp", "extra_args"],
    &["ssh", "identity_file"],
    &["ssh", "extra_args"],
];
/// The same for fields that newer versions add: named like this, they stay,
/// also where an older version doesn't know them.
const LOCAL: &str = "local_";

const MAX_TEXT: usize = 200 << 10;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Session,
    Login,
    /// The folder a session is in, and whether it uses the folder's login.
    /// Together, so that no session ends up with the login of a folder it was
    /// moved to at the same moment.
    Folder,
    /// A folder: its login, and that it is there, also when it is empty.
    Group,
}

pub type Secrets = BTreeMap<String, Zeroizing<String>>;

/// One item, readable.
#[derive(Clone, PartialEq, Debug)]
pub struct Card {
    pub kind: Kind,
    pub id: String,
    pub body: Value,
    /// Password (""), private key ("key"), as named behind the item's id.
    pub secrets: Secrets,
}

/// Same data, same bytes, whatever the order of the fields.
fn plain(v: &Value, o: &mut Out) {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, &Value> = m.iter().collect();
            o.u8(b'{').list(sorted.into_iter(), |o, (k, v)| {
                o.bytes(k.as_bytes());
                plain(v, o);
            });
        }
        Value::Array(a) => {
            o.u8(b'[').list(a.iter(), |o, v| plain(v, o));
        }
        _ => {
            o.bytes(v.to_string().as_bytes());
        }
    }
}

impl Card {
    pub fn item(&self, group: &Id) -> Id {
        item(group, self.kind, &self.id)
    }

    /// Only the default: nobody chose this.
    pub(crate) fn says_nothing(&self) -> bool {
        match self.kind {
            Kind::Folder => self.body["group"] == "" && self.body["folder_login"] != true,
            Kind::Group => self.body.as_object().is_none_or(|m| m.iter().all(|(k, v)| k == "name" || v.is_null())),
            _ => false,
        }
    }

    pub fn name(&self) -> &str {
        self.body["name"].as_str().unwrap_or("")
    }

    /// Tells two contents apart. Kept inside the vault only.
    pub fn print(&self) -> Id {
        let mut o = Out(Vec::with_capacity(4096));
        plain(&self.body, &mut o);
        o.list(self.secrets.iter(), |o, (k, v)| {
            o.bytes(k.as_bytes()).bytes(v.as_bytes());
        });
        let o = Zeroizing::new(o.0);
        hash("card", &[&o])
    }

    /// Sized first, so that no copy of a password is left in freed memory.
    pub(crate) fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let body = self.body.to_string();
        let size = 64 + self.id.len() + body.len() + self.secrets.iter().map(|(k, v)| 8 + k.len() + v.len()).sum::<usize>();
        // Rounded up, so that the size doesn't tell how long a password is.
        let size = size.next_multiple_of(256);
        let mut o = Out(Vec::with_capacity(size));
        o.u8(1).u8(self.kind as u8).bytes(self.id.as_bytes()).bytes(body.as_bytes());
        o.list(self.secrets.iter(), |o, (k, v)| {
            o.bytes(k.as_bytes()).bytes(v.as_bytes());
        });
        o.0.resize(size, 0);
        Zeroizing::new(o.0)
    }

    pub(crate) fn from_bytes(b: &[u8]) -> Option<Self> {
        let mut i = In(b);
        (i.u8()? == 1).then_some(())?;
        let kind = match i.u8()? {
            0 => Kind::Session,
            1 => Kind::Login,
            2 => Kind::Folder,
            3 => Kind::Group,
            _ => return None,
        };
        let id = i.text(64)?;
        let body = serde_json::from_slice(i.bytes(MAX_TEXT)?).ok()?;
        let secrets = i.list(16, |i| Some((i.text(64)?, Zeroizing::new(i.text(MAX_TEXT)?))))?;
        good_id(&id).then_some(Self { kind, id, body, secrets: secrets.into_iter().collect() })
    }
}

/// Without the data key it can't be told which session this is.
pub fn item(group: &Id, kind: Kind, id: &str) -> Id {
    hash("item", &[group, &[kind as u8], id.as_bytes()])
}

/// Only ids like the ones made here: they become names of folders and entries
/// in the log.
fn good_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Lays `patch` over `base`; what only `base` has stays.
pub(crate) fn overlay(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => p.iter().for_each(|(k, v)| overlay(b.entry(k.clone()).or_insert(Value::Null), v)),
        (b, p) => *b = p.clone(),
    }
}

/// Reads a session or login the way this version of the app does, and gives it
/// back with every field filled in. `None` if it can't.
#[derive(Clone, Copy)]
pub struct Forms {
    pub session: fn(Value) -> Option<Value>,
    pub login: fn(Value) -> Option<Value>,
    pub folder: fn(Value) -> Option<Value>,
}

/// The vault's sessions, logins and passwords.
pub struct Book {
    pub sessions: Vec<Value>,
    pub logins: Vec<Value>,
    pub folders: Vec<Value>,
    pub secrets: Secrets,
    pub forms: Forms,
}

/// Folders have only a name.
fn id_of(kind: Kind, v: &Value) -> String {
    let text = |k: &str| v[k].as_str().unwrap_or("");
    if kind == Kind::Group {
        return hash("folder", &[text("name").as_bytes()])[..8].iter().map(|b| format!("{b:02x}")).collect();
    }
    text("id").to_string()
}

/// Where a session is.
fn place_of(v: &Value) -> Option<Value> {
    let with = v.get("folder_login").map_or(Some(false), Value::as_bool)?;
    Some(Value::Object(Map::from_iter([("group".to_string(), v["group"].as_str()?.into()), ("folder_login".to_string(), with.into())])))
}

fn strip(mut v: Value) -> Value {
    for path in STAYS {
        let (last, front) = path.split_last().unwrap();
        let at = front.iter().try_fold(&mut v, |v, k| v.get_mut(k));
        if let Some(m) = at.and_then(Value::as_object_mut) {
            m.remove(*last);
        }
    }
    drop_local(&mut v);
    v
}

fn drop_local(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|k, _| !k.starts_with(LOCAL));
            m.values_mut().for_each(drop_local);
        }
        Value::Array(a) => a.iter_mut().for_each(drop_local),
        _ => {}
    }
}

/// Puts what stays on this device from `mine` into `new`, which has none of it.
fn keep_mine(new: &mut Value, mine: &Value) {
    for path in STAYS {
        if let Some(v) = path.iter().try_fold(mine, |v, k| v.get(k)) {
            overlay(new, &path.iter().rev().fold(v.clone(), |v, k| Value::Object(Map::from_iter([(k.to_string(), v)]))));
        }
    }
    keep_local(new, mine);
}

fn keep_local(new: &mut Value, mine: &Value) {
    let (Some(n), Some(m)) = (new.as_object_mut(), mine.as_object()) else { return };
    for (k, v) in m {
        if k.starts_with(LOCAL) {
            n.insert(k.clone(), v.clone());
        } else if let Some(n) = n.get_mut(k) {
            keep_local(n, v);
        }
    }
}

impl Book {
    fn place(kind: Kind) -> &'static str {
        if kind == Kind::Login { "credential" } else { "session" }
    }

    fn secrets_of(&self, kind: Kind, id: &str) -> Secrets {
        let name = format!("{}:{id}", Self::place(kind));
        let mine = self.secrets.iter().filter_map(|(k, v)| {
            let rest = k.strip_prefix(&name)?;
            let part = if rest.is_empty() { rest } else { rest.strip_prefix(':')? };
            Some((part.to_string(), v.clone()))
        });
        mine.collect()
    }

    /// Everything that is carried over, and which entries can't be (too large,
    /// or with an id from who knows where).
    pub fn cards(&self) -> (Vec<Card>, Vec<(Kind, String)>) {
        let mut v = Vec::new();
        let mut odd = Vec::new();
        for (kind, list) in [(Kind::Session, &self.sessions), (Kind::Login, &self.logins), (Kind::Group, &self.folders)] {
            for x in list {
                let id = id_of(kind, x);
                let secrets = if kind == Kind::Group { Secrets::new() } else { self.secrets_of(kind, &id) };
                let card = Card { kind, secrets, body: strip(x.clone()), id };
                if !good_id(&card.id) || card.to_bytes().len() > MAX_TEXT {
                    odd.push((kind, card.id));
                    continue;
                }
                if let Some(body) = place_of(x).filter(|_| kind == Kind::Session) {
                    v.push(Card { kind: Kind::Folder, id: card.id.clone(), body, secrets: Secrets::new() });
                }
                v.push(card);
            }
        }
        (v, odd)
    }

    fn list(&mut self, kind: Kind) -> &mut Vec<Value> {
        match kind {
            Kind::Login => &mut self.logins,
            Kind::Group => &mut self.folders,
            Kind::Session | Kind::Folder => &mut self.sessions,
        }
    }

    /// The card as it would come out again after `put`. `None` if this version
    /// of the app can't read it.
    pub fn as_read(&self, c: &Card) -> Option<Card> {
        let body = match c.kind {
            Kind::Session => strip((self.forms.session)(strip(c.body.clone()))?),
            Kind::Login => strip((self.forms.login)(strip(c.body.clone()))?),
            Kind::Group => strip((self.forms.folder)(strip(c.body.clone()))?),
            Kind::Folder => place_of(&c.body)?,
        };
        (c.kind == Kind::Folder || id_of(c.kind, &body) == c.id).then_some(Card { body, ..c.clone() })
    }

    /// Puts it in the vault. False if there is no place for it (a folder of a
    /// session that isn't here).
    pub fn put(&mut self, c: &Card) -> bool {
        let Some(read) = self.as_read(c) else { return false };
        let forms = self.forms;
        let list = self.list(c.kind);
        let old = list.iter().position(|x| id_of(c.kind, x) == c.id);
        let mine = match (old, c.kind) {
            (Some(n), _) => list[n].clone(),
            (None, Kind::Folder) => return false,
            (None, Kind::Session) => (forms.session)(Value::Object(Map::from_iter([("id".to_string(), c.id.clone().into())]))).unwrap_or(Value::Null),
            (None, Kind::Login | Kind::Group) => Value::Null,
        };
        // Replaced as a whole: a field that is gone must not come back from
        // here. Only what belongs to this device stays.
        let mut new = read.body;
        if c.kind == Kind::Folder {
            let place = std::mem::replace(&mut new, mine);
            overlay(&mut new, &place);
        } else {
            keep_mine(&mut new, &mine);
        }
        match old {
            Some(n) => list[n] = new,
            None => list.push(new),
        }
        if matches!(c.kind, Kind::Session | Kind::Login) {
            self.drop_secrets(c.kind, &c.id);
            for (part, v) in &c.secrets {
                let name = format!("{}:{}{}{part}", Self::place(c.kind), c.id, if part.is_empty() { "" } else { ":" });
                self.secrets.insert(name, v.clone());
            }
        }
        true
    }

    pub fn remove(&mut self, kind: Kind, id: &str) {
        self.list(kind).retain(|x| id_of(kind, x) != id);
        if kind != Kind::Group {
            self.drop_secrets(kind, id);
        }
    }

    fn drop_secrets(&mut self, kind: Kind, id: &str) {
        for part in self.secrets_of(kind, id).into_keys() {
            self.secrets.remove(&format!("{}:{id}{}{part}", Self::place(kind), if part.is_empty() { "" } else { ":" }));
        }
    }
}
