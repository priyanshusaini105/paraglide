//! What the window in front is made of: its buttons, fields and links by role and name, read from
//! the accessibility tree, so a step can say `tap "button" "Find trips"` instead of a position.
//! Linux: AT-SPI. On Wayland apps don't know where they are on screen (GTK reports every element at
//! 0,0), so elements are pressed through their own actions and not with the pointer.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};

/// One thing you can use in the window in front.
#[derive(Clone, Debug)]
pub struct Element {
    pub role: String,
    pub name: String,
    /// 0 for the first element with this role and name, 1 for the second...
    pub nth: usize,
    /// "checked", "focused", what a field holds...
    pub note: String,
    handle: imp::Handle,
}

/// The window in front: its title, what you can use, and what it says.
#[derive(Clone, Debug, Default)]
pub struct Screen {
    pub window: String,
    pub items: Vec<Element>,
    pub text: Vec<String>,
    /// A web page can be read here. A browser without one keeps its pages to itself.
    pub page: bool,
}

/// How a press ended.
pub enum Pressed {
    Done,
    /// It has no action of its own but took the focus: Enter presses it.
    FocusedNeedsEnter,
}

const MAX_ITEMS: usize = 120;
const MAX_TEXT: usize = 3500;

impl Screen {
    /// A line about it to remember: the window and the start of its text.
    pub fn gist(&self) -> String {
        let text = self.text.join(" / ");
        if text.is_empty() { String::new() } else { format!("(saw \"{}\": {})", self.window, short(&text, 300)) }
    }

    /// The list the model reads: `[3] button "Find trips"`, then the text on screen.
    pub fn listing(&self) -> String {
        self.listing_after(&[])
    }

    /// The same, with the links these steps already opened marked, so no page is visited twice by mistake.
    pub fn listing_after(&self, steps: &[String]) -> String {
        let mut out = format!("Window in front: \"{}\"\nElements (use by number):\n", self.window);
        for (i, e) in self.items.iter().take(MAX_ITEMS).enumerate() {
            let mut note = if e.note.is_empty() { String::new() } else { format!(" ({})", e.note) };
            if e.role == "link" && !e.name.is_empty() && steps.iter().any(|s| s.starts_with(&format!("tap link \"{}\"", e.name))) {
                note += " (you opened this already)";
            }
            out += &format!("[{}] {} \"{}\"{note}\n", i + 1, e.role, short(&e.name, 90));
        }
        if self.items.len() > MAX_ITEMS {
            out += &format!("... and {} more below: scroll to reach them\n", self.items.len() - MAX_ITEMS);
        }
        if !self.text.is_empty() {
            out += "Text on screen:\n";
            let mut left = MAX_TEXT;
            for t in &self.text {
                let t = short(t, 300);
                if t.len() + 1 > left {
                    out += "...\n";
                    break;
                }
                left -= t.len() + 1;
                out += &t;
                out.push('\n');
            }
        }
        out
    }

    /// Enough named controls and words to work from the list alone, without a picture.
    pub fn rich(&self) -> bool {
        self.items.len() >= 5 && self.text.iter().map(String::len).sum::<usize>() >= 40
    }

    pub fn find(&self, role: &str, name: &str, nth: usize) -> Option<&Element> {
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        let exact: Vec<&Element> = self.items.iter().filter(|e| e.role == role && same(&e.name, name)).collect();
        if let Some(e) = exact.get(nth) {
            return Some(e);
        }
        // The role can change with state (a button that became a toggle): the name alone, if only one has it.
        let named: Vec<&Element> = self.items.iter().filter(|e| same(&e.name, name)).collect();
        (exact.is_empty() && named.len() == 1 && !name.trim().is_empty()).then(|| named[0])
    }

    /// The one element with this label, for turning a click by position into a click by name.
    pub fn only(&self, label: &str) -> Option<&Element> {
        let l = label.trim().to_lowercase();
        let mut hits = self.items.iter().filter(|e| !l.is_empty() && e.name.trim().to_lowercase() == l);
        match (hits.next(), hits.next()) {
            (Some(e), None) => Some(e),
            _ => None,
        }
    }

    fn number(&mut self) {
        let mut seen = std::collections::HashMap::new();
        for e in &mut self.items {
            e.name = short(&e.name, 160);
            let n = seen.entry((e.role.clone(), e.name.trim().to_lowercase())).or_insert(0usize);
            e.nth = *n;
            *n += 1;
        }
    }
}

fn short(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ").replace('"', "'");
    if s.chars().count() <= max { s } else { s.chars().take(max).collect::<String>() + "…" }
}

/// Read the window in front. An app that shows nothing gives an empty screen, not an error.
pub async fn snapshot() -> Result<Screen> {
    let mut s = tokio::time::timeout(Duration::from_millis(1500), imp::snapshot()).await??;
    s.number();
    Ok(s)
}

/// After a press: wait for the list to become something other than `old`, and to hold still. Apps
/// publish a new page to it a moment after they draw it. Gives up after `max` (nothing changed).
pub async fn changed_from(old: &Screen, max: Duration) {
    let (t, old, mut last) = (Instant::now(), old.listing(), String::new());
    while t.elapsed() < max {
        let now = snapshot().await.map(|s| s.listing()).unwrap_or_default();
        if now != old && now == last {
            return;
        }
        last = now;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

/// Follow which window is in front, from now on. Apps only keep their "active" flag right while someone
/// listens (Chromium leaves it on for good otherwise), and a wrong answer would press things in a
/// window behind the one you see. So start this before anything else, and trust only what is announced.
pub async fn watch() -> Result<()> {
    imp::watch().await
}

/// Listening, but no window has announced itself yet: nothing changed focus since the start.
pub fn front_unknown() -> bool {
    imp::front_unknown()
}

/// Whether window focus is being followed (`watch` worked).
pub fn following() -> bool {
    imp::following()
}

/// The window in front as (its id, its app's name), while following. None for Paraglide's own.
pub fn front() -> Option<(String, String)> {
    imp::front()
}

/// Is an app with this name running?
pub async fn running(app: &str) -> bool {
    imp::running(app).await
}

/// Is GNOME's overview open? None: this desktop has none.
pub async fn overview() -> Option<bool> {
    imp::overview().await
}

/// "gnome-text-editor" and "Text Editor", "Brave Browser" and "brave": the same app.
pub fn same_app(a: &str, b: &str) -> bool {
    let squash = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let (a, b) = (squash(a), squash(b));
    a.len().min(b.len()) >= 3 && (a.contains(&b) || b.contains(&a))
}

/// Find an element again right before using it, waiting up to `wait` for it to show up.
pub async fn find(role: &str, name: &str, nth: usize, wait: Duration) -> Result<Element> {
    let t = Instant::now();
    loop {
        if let Ok(s) = snapshot().await {
            if let Some(e) = s.find(role, name, nth) {
                return Ok(e.clone());
            }
        }
        if t.elapsed() >= wait {
            bail!("no {role} \"{name}\" in the window in front");
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

pub async fn press(e: &Element) -> Result<Pressed> {
    // Picking what is already picked does nothing by hand, but by name Chromium unpicks it.
    if matches!(e.role.as_str(), "option" | "radio" | "tab") && e.note.split(", ").any(|n| n == "selected" || n == "checked") {
        return Ok(Pressed::Done);
    }
    if e.note.contains("disabled") {
        bail!("{} \"{}\" is disabled", e.role, e.name);
    }
    imp::press(&e.handle).await
}

/// Put `text` in a field, replacing what it holds. False: the app doesn't allow it, but the field
/// has the focus now, so the text can be typed.
pub async fn fill(e: &Element, text: &str) -> Result<bool> {
    if e.role == "password" {
        bail!("passwords are yours to type");
    }
    imp::fill(&e.handle, text).await
}

/// Wait until typed text has arrived in the field: keys land after the call that sends them, and the
/// next press would take the focus and lose the rest. False: it isn't there after a second.
/// (A field that reformats what you type, like a phone number, counts as soon as it stops changing.)
pub async fn arrived(e: &Element, text: &str) -> bool {
    let want: String = text.trim().chars().take(200).collect();
    let (t, mut last) = (Instant::now(), String::new());
    while t.elapsed() < Duration::from_secs(1) {
        let now = imp::holds(&e.handle).await;
        if now.trim() == want {
            return true;
        }
        if !now.is_empty() && now == last && t.elapsed() > Duration::from_millis(500) {
            return now.chars().count() >= want.chars().count();
        }
        last = now;
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    false
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::{bail, Context, Result};
    use futures_util::future::{join_all, BoxFuture};
    use serde::de::DeserializeOwned;
    use zbus::zvariant::Type;
    use zbus::{OwnedObjectPath, OwnedVariant as OwnedValue};
    use zbus::Connection;

    use super::{Element, Pressed, Screen};

    pub type Handle = (String, OwnedObjectPath);

    const ACC: &str = "org.a11y.atspi.Accessible";
    const MAX_NODES: usize = 2500;

    // AT-SPI state bits.
    const ACTIVE: u32 = 1;
    const CHECKED: u32 = 4;
    const EXPANDED: u32 = 10;
    const FOCUSED: u32 = 12;
    const SELECTED: u32 = 23;
    const SENSITIVE: u32 = 24;
    const SHOWING: u32 = 25;

    async fn bus() -> Result<Connection> {
        static BUS: tokio::sync::Mutex<Option<Connection>> = tokio::sync::Mutex::const_new(None);
        let mut b = BUS.lock().await;
        if let Some(c) = &*b {
            return Ok(c.clone());
        }
        let session = Connection::session().await?;
        let address: String = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).await?.body().deserialize()?;
        let c = zbus::connection::Builder::address(address.as_str()).build().await.context("accessibility bus")?;
        *b = Some(c.clone());
        Ok(c)
    }

    /// From the announcements: the window in front (None: one that says nothing), and the last that
    /// wasn't Paraglide's own.
    #[derive(Default)]
    struct Front {
        now: Option<Handle>,
        app: String,
        ours: bool,
        other: Option<Handle>,
    }
    static FRONT: std::sync::Mutex<Option<Front>> = std::sync::Mutex::new(None);

    pub fn front_unknown() -> bool {
        FRONT.lock().unwrap().as_ref().is_some_and(|f| f.other.is_none())
    }

    pub fn following() -> bool {
        FRONT.lock().unwrap().is_some()
    }

    pub fn front() -> Option<(String, String)> {
        let f = FRONT.lock().unwrap();
        let f = f.as_ref().filter(|f| !f.ours)?;
        f.now.as_ref().map(|w| (format!("{}{}", w.0, w.1.as_str()), f.app.clone()))
    }

    pub async fn overview() -> Option<bool> {
        static SESSION: tokio::sync::OnceCell<Connection> = tokio::sync::OnceCell::const_new();
        let c = SESSION.get_or_try_init(Connection::session).await.ok()?;
        let shell: Handle = ("org.gnome.Shell".into(), OwnedObjectPath::try_from("/org/gnome/Shell").ok()?);
        let v: OwnedValue = call(c, &shell, "org.freedesktop.DBus.Properties", "Get", &("org.gnome.Shell", "OverviewActive")).await.ok()?;
        bool::try_from(v).ok()
    }

    pub async fn running(app: &str) -> bool {
        let Ok(c) = bus().await else { return false };
        let Ok(path) = OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root") else { return false };
        let c = &c;
        let names = join_all(children(c, &("org.a11y.atspi.Registry".into(), path)).await.into_iter().map(|a| async move {
            // An app that hangs is left out; one without windows has nothing to bring forward.
            let look = async { if children(c, &a).await.is_empty() { String::new() } else { name(c, &a).await } };
            tokio::time::timeout(std::time::Duration::from_millis(300), look).await.unwrap_or_default()
        }))
        .await;
        names.iter().any(|n| super::same_app(n, app))
    }

    pub async fn watch() -> Result<()> {
        use futures_util::StreamExt;
        let c = bus().await?;
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).interface("org.a11y.atspi.Event.Window").build()?;
        let mut events = zbus::MessageStream::for_match_rule(rule, &c, std::num::NonZero::new(256)).await?;
        for e in ["window:activate", "window:deactivate"] {
            c.call_method(Some("org.a11y.atspi.Registry"), "/org/a11y/atspi/registry", Some("org.a11y.atspi.Registry"), "RegisterEvent", &(e,)).await?;
        }
        *FRONT.lock().unwrap() = Some(Front::default());
        tokio::spawn(async move {
            while let Some(m) = events.next().await {
                let Ok(m) = m else { continue };
                let h = m.header();
                let (Some(from), Some(path), Some(what)) = (h.sender(), h.path(), h.member()) else { continue };
                let w: Handle = (from.to_string(), path.to_owned().into());
                match what.as_str() {
                    "Activate" => {
                        let app: Handle = (w.0.clone(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").expect("a path"));
                        let n = tokio::time::timeout(std::time::Duration::from_millis(300), name(&c, &app)).await.unwrap_or_default().to_lowercase();
                        if n == "gnome-shell" {
                            continue;
                        }
                        let mut f = FRONT.lock().unwrap();
                        let f = f.get_or_insert_default();
                        f.ours = n.contains("paraglide");
                        if !f.ours {
                            f.other = Some(w.clone());
                        }
                        (f.now, f.app) = (Some(w), n);
                    }
                    "Deactivate" => {
                        let mut f = FRONT.lock().unwrap();
                        let f = f.get_or_insert_default();
                        if f.now.as_ref() == Some(&w) {
                            (f.now, f.ours) = (None, false);
                        }
                    }
                    _ => {}
                }
            }
        });
        Ok(())
    }

    async fn call<R, B>(c: &Connection, h: &Handle, iface: &str, method: &str, body: &B) -> Result<R>
    where
        R: DeserializeOwned + Type,
        B: serde::Serialize + zbus::zvariant::DynamicType,
    {
        Ok(c.call_method(Some(h.0.as_str()), h.1.as_ref(), Some(iface), method, body).await?.body().deserialize::<R>()?)
    }

    async fn name(c: &Connection, h: &Handle) -> String {
        let v: Result<OwnedValue> = call(c, h, "org.freedesktop.DBus.Properties", "Get", &(ACC, "Name")).await;
        v.ok().and_then(|v| String::try_from(v).ok()).unwrap_or_default()
    }

    async fn has(c: &Connection, h: &Handle, bit: u32) -> bool {
        state(c, h).await & (1 << bit) != 0
    }

    async fn state(c: &Connection, h: &Handle) -> u64 {
        let v: Vec<u32> = call(c, h, ACC, "GetState", &()).await.unwrap_or_default();
        v.first().copied().unwrap_or(0) as u64 | (v.get(1).copied().unwrap_or(0) as u64) << 32
    }

    async fn children(c: &Connection, h: &Handle) -> Vec<Handle> {
        call(c, h, ACC, "GetChildren", &()).await.unwrap_or_default()
    }

    async fn text_of(c: &Connection, h: &Handle) -> String {
        call(c, h, "org.a11y.atspi.Text", "GetText", &(0i32, 200i32)).await.unwrap_or_default()
    }

    /// AT-SPI's role names, as one short word the model and a saved step both use. None: not something to use.
    fn role(r: &str) -> Option<&'static str> {
        Some(match r {
            "button" | "push button" => "button",
            "toggle button" | "switch" => "toggle",
            "check box" | "check menu item" => "checkbox",
            "radio button" | "radio menu item" => "radio",
            "link" => "link",
            "entry" | "text" | "spin button" => "field",
            "password text" => "password",
            "combo box" => "dropdown",
            "menu item" | "menu" => "option",
            "list item" | "table cell" | "tree item" | "icon" => "item",
            "page tab" => "tab",
            "slider" => "slider",
            _ => return None,
        })
    }

    enum Found {
        Page,
        Item(Element),
        Text(String),
    }

    /// Everything showing under `h`, in reading order. `hidden`: also what isn't showing (the choices
    /// of a closed dropdown, which can be picked without opening it).
    fn walk<'a>(c: &'a Connection, h: Handle, left: &'a AtomicUsize, hidden: bool) -> BoxFuture<'a, Vec<Found>> {
        Box::pin(async move {
            if left.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_err() {
                return Vec::new();
            }
            let st = state(c, &h).await;
            let on = |bit: u32| st & (1 << bit) != 0;
            if !on(SHOWING) && !hidden {
                return Vec::new();
            }
            let (raw, name, kids) = tokio::join!(call::<String, _>(c, &h, ACC, "GetRoleName", &()), name(c, &h), children(c, &h));
            let raw = raw.unwrap_or_default();
            let mut out = Vec::new();
            let mut inside: Vec<Found> = join_all(kids.into_iter().take(400).map(|k| walk(c, k, left, hidden || raw == "combo box"))).await.into_iter().flatten().collect();
            if raw == "document web" {
                out.push(Found::Page);
            }
            match role(&raw) {
                Some(role) => {
                    let mut notes = Vec::new();
                    if role == "field" {
                        let v = text_of(c, &h).await;
                        if !v.trim().is_empty() {
                            notes.push(format!("holds '{}'", super::short(&v, 80)));
                        }
                    }
                    for (bit, word) in [(CHECKED, "checked"), (SELECTED, "selected"), (EXPANDED, "expanded"), (FOCUSED, "focused")] {
                        if on(bit) {
                            notes.push(word.into());
                        }
                    }
                    if !on(SENSITIVE) {
                        notes.push("disabled".into());
                    }
                    // A button's own label is its name, not more text to read.
                    let label = if name.trim().is_empty() {
                        inside.iter().find_map(|f| if let Found::Text(t) = f { Some(t.clone()) } else { None }).unwrap_or_default()
                    } else {
                        name
                    };
                    if role != "item" {
                        inside.retain(|f| !matches!(f, Found::Text(_)));
                    } else {
                        inside.retain(|f| !matches!(f, Found::Text(t) if label.contains(t.as_str())));
                    }
                    if !label.trim().is_empty() || matches!(role, "field" | "dropdown" | "password") {
                        out.push(Found::Item(Element { role: role.into(), name: label.trim().into(), nth: 0, note: notes.join(", "), handle: h }));
                    }
                }
                None if matches!(raw.as_str(), "static" | "label" | "heading" | "paragraph" | "status bar" | "alert" | "notification") => {
                    if !name.trim().is_empty() && !inside.iter().any(|f| matches!(f, Found::Text(_))) {
                        out.push(Found::Text(name.trim().into()));
                    }
                }
                None => {}
            }
            out.extend(inside);
            out
        })
    }

    pub async fn snapshot() -> Result<Screen> {
        let c = bus().await?;
        // With Paraglide's own window up, what you mean is the one behind it.
        let told = FRONT.lock().unwrap().as_ref().map(|f| if f.ours { f.other.clone() } else { f.now.clone() });
        let w = match told {
            Some(Some(w)) => w,
            Some(None) => return Ok(Screen::default()),
            None => match active_flag(&c).await? {
                Some(w) => w,
                None => return Ok(Screen::default()),
            },
        };
        let c = &c;
        let left = AtomicUsize::new(MAX_NODES);
        let mut s = Screen { window: name(c, &w).await, ..Default::default() };
        for f in walk(c, w, &left, false).await {
            match f {
                Found::Page => s.page = true,
                Found::Item(e) => s.items.push(e),
                Found::Text(t) if s.text.last() != Some(&t) => s.text.push(t),
                Found::Text(_) => {}
            }
        }
        Ok(s)
    }

    /// Without `watch` (the `elements` command): the window whose flag says it is active. Any other
    /// app's flag beats a browser's, which can be left over.
    async fn active_flag(c: &Connection) -> Result<Option<Handle>> {
        let root: Handle = ("org.a11y.atspi.Registry".into(), OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root")?);
        // Every app is asked at once, and one that hangs is left out.
        let windows = join_all(children(c, &root).await.into_iter().map(|app| async move {
            let look = async {
                let n = name(c, &app).await.to_lowercase();
                if n == "gnome-shell" || n.contains("paraglide") {
                    return None;
                }
                for w in children(c, &app).await {
                    if has(c, &w, ACTIVE).await {
                        return Some((["brave", "chrom", "edge", "vivaldi"].iter().any(|b| n.contains(b)), w));
                    }
                }
                None
            };
            tokio::time::timeout(std::time::Duration::from_millis(400), look).await.ok().flatten()
        }))
        .await;
        let mut windows: Vec<(bool, Handle)> = windows.into_iter().flatten().collect();
        windows.sort_by_key(|(browser, _)| *browser);
        Ok(windows.into_iter().next().map(|(_, w)| w))
    }

    /// Actions that mean "use it". GTK also lists every menu command an element could run ("page.print").
    const USE: &[&str] = &["click", "press", "activate", "jump", "open", "select", "check", "uncheck", "toggle", "dodefault", "expand or contract"];

    pub async fn press(h: &Handle) -> Result<Pressed> {
        let c = bus().await?;
        let actions: Vec<(String, String, String)> = call(&c, h, "org.a11y.atspi.Action", "GetActions", &()).await.unwrap_or_default();
        // Chromium leaves the names blank; its first action is the default one.
        let named = actions.iter().position(|a| USE.contains(&a.0.to_lowercase().as_str()));
        if let Some(i) = named.or_else(|| actions.first().filter(|a| a.0.is_empty()).map(|_| 0)) {
            if call::<bool, _>(&c, h, "org.a11y.atspi.Action", "DoAction", &(i as i32,)).await? {
                return Ok(Pressed::Done);
            }
        }
        if focus(&c, h).await {
            return Ok(Pressed::FocusedNeedsEnter);
        }
        bail!("the app doesn't let it be pressed by name")
    }

    async fn focus(c: &Connection, h: &Handle) -> bool {
        call::<bool, _>(c, h, "org.a11y.atspi.Component", "GrabFocus", &()).await.unwrap_or(false)
    }

    pub async fn holds(h: &Handle) -> String {
        match bus().await {
            Ok(c) => text_of(&c, h).await,
            Err(_) => String::new(),
        }
    }

    pub async fn fill(h: &Handle, text: &str) -> Result<bool> {
        let c = bus().await?;
        let focused = focus(&c, h).await;
        if call::<bool, _>(&c, h, "org.a11y.atspi.EditableText", "SetTextContents", &(text,)).await.unwrap_or(false) && text_of(&c, h).await.trim() == text.trim().chars().take(200).collect::<String>().trim() {
            return Ok(true);
        }
        anyhow::ensure!(focused || has(&c, h, FOCUSED).await, "the field can't be filled in by name");
        Ok(false)
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::{Pressed, Screen};
    pub type Handle = ();
    pub async fn watch() -> anyhow::Result<()> {
        Ok(())
    }
    pub fn front_unknown() -> bool {
        false
    }
    pub fn following() -> bool {
        false
    }
    pub fn front() -> Option<(String, String)> {
        None
    }
    pub async fn overview() -> Option<bool> {
        None
    }
    pub async fn running(_: &str) -> bool {
        false
    }
    pub async fn snapshot() -> anyhow::Result<Screen> {
        Ok(Screen::default())
    }
    pub async fn press(_: &Handle) -> anyhow::Result<Pressed> {
        anyhow::bail!("not on this system yet")
    }
    pub async fn holds(_: &Handle) -> String {
        String::new()
    }
    pub async fn fill(_: &Handle, _: &str) -> anyhow::Result<bool> {
        anyhow::bail!("not on this system yet")
    }
}

/// `elements [--tap role name] [--fill name text]`: show the window in front as the agent sees it.
pub async fn cli(args: &[String]) -> Result<()> {
    match args {
        [f, role, name] if f == "--tap" => {
            let t = Instant::now();
            let e = find(role, name, 0, Duration::from_secs(2)).await?;
            let r = press(&e).await?;
            println!("{} in {:?}", if matches!(r, Pressed::Done) { "pressed" } else { "focused (Enter presses it)" }, t.elapsed());
        }
        [f, name, text] if f == "--fill" => {
            let t = Instant::now();
            let e = find("field", name, 0, Duration::from_secs(2)).await?;
            println!("{} in {:?}", if fill(&e, text).await? { "filled" } else { "focused (type it)" }, t.elapsed());
        }
        _ => {
            let t = Instant::now();
            let s = snapshot().await?;
            println!("{}\n{} elements, read in {:?}", s.listing(), s.items.len(), t.elapsed());
        }
    }
    Ok(())
}
