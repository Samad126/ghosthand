//! AT-SPI backend: the focused application's controls over the accessibility D-Bus.
//!
//! * Only the **active window** of the **focused application** is walked.
//! * **Password fields** are never listed and never descended into; only names and roles are read,
//!   never the contents of any field.
//! * The walk is capped in nodes, depth and time, so a huge document (a web page) cannot stall
//!   the agent.
//! * Before pressing or typing, the control is looked up again and must still have the same role,
//!   name and about the same place; otherwise nothing is done.
//!
//! Applications only expose a tree if accessibility is enabled for them (GTK and Qt do by default
//! on most desktops; Chromium and Firefox may need it switched on). When the bus is not there,
//! everything here reports "not available" and the agent carries on with screenshots.

use atspi::proxy::accessible::AccessibleProxy;
use atspi::proxy::action::ActionProxy;
use atspi::proxy::bus::BusProxy;
use atspi::proxy::component::ComponentProxy;
use atspi::proxy::editable_text::EditableTextProxy;
use atspi::zbus::proxy::CacheProperties;
use atspi::zbus::Connection;
use atspi::{CoordType, ObjectRefOwned, Role, State};
use ghostwright_core::a11y::A11yNode;
use ghostwright_core::geometry::Rect;
use ghostwright_core::{Error, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one snapshot may take.
const BUDGET: Duration = Duration::from_millis(900);
const MAX_DEPTH: usize = 40;
const MAX_VISITED: usize = 3000;
/// A control may have moved this many pixels between the list and the press.
const MOVE_TOLERANCE: i32 = 12;
const SEP: char = '\u{1f}';

/// What a role is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Pressable (button, link, menu item, tab, …).
    Press,
    /// A field text can be put into.
    Edit,
    /// Only a container: look inside, list nothing.
    Skip,
}

pub fn kind_of(role: Role, editable_state: bool) -> Kind {
    match role {
        Role::Button
        | Role::ToggleButton
        | Role::CheckBox
        | Role::RadioButton
        | Role::MenuItem
        | Role::CheckMenuItem
        | Role::RadioMenuItem
        | Role::Menu
        | Role::PageTab
        | Role::Link
        | Role::ListItem
        | Role::TreeItem
        | Role::PushButtonMenu => Kind::Press,
        Role::Entry | Role::SpinButton | Role::Autocomplete => Kind::Edit,
        Role::ComboBox => Kind::Press,
        Role::Text | Role::DocumentText | Role::DocumentEmail if editable_state => Kind::Edit,
        _ => Kind::Skip,
    }
}

/// The words shown to the model for a role.
pub fn role_label(role: Role) -> String {
    match role {
        Role::Button => "button".into(),
        r => r.name().to_lowercase(),
    }
}

pub fn encode_handle(bus: &str, path: &str) -> String {
    format!("{bus}{SEP}{path}")
}

pub fn decode_handle(h: &str) -> Option<(&str, &str)> {
    h.split_once(SEP)
        .filter(|(b, p)| !b.is_empty() && p.starts_with('/'))
}

/// Is `now` still where the listed control was?
pub fn about_same_place(was: Rect, now: Rect) -> bool {
    (was.x - now.x).abs() <= MOVE_TOLERANCE
        && (was.y - now.y).abs() <= MOVE_TOLERANCE
        && (was.width as i32 - now.width as i32).abs() <= MOVE_TOLERANCE * 2
        && (was.height as i32 - now.height as i32).abs() <= MOVE_TOLERANCE * 2
}

fn err(e: impl std::fmt::Display) -> Error {
    Error::platform(format!("accessibility: {e}"))
}

async fn proxy_for(conn: &Connection, r: &ObjectRefOwned) -> Result<AccessibleProxy<'static>> {
    // `as_accessible_proxy` borrows; build an owned-lifetime proxy from the parts instead.
    let name = r
        .name()
        .ok_or_else(|| err("object has no bus name"))?
        .clone();
    AccessibleProxy::builder(conn)
        .destination(name)
        .map_err(err)?
        .path(r.path().clone())
        .map_err(err)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)
}

async fn proxy_at(conn: &Connection, bus: &str, path: &str) -> Result<AccessibleProxy<'static>> {
    AccessibleProxy::builder(conn)
        .destination(bus.to_string())
        .map_err(err)?
        .path(path.to_string())
        .map_err(err)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)
}

/// The registry's root object: its children are the running applications.
async fn registry_root(conn: &Connection) -> Result<AccessibleProxy<'static>> {
    AccessibleProxy::builder(conn)
        .destination("org.a11y.atspi.Registry")
        .map_err(err)?
        .path("/org/a11y/atspi/accessible/root")
        .map_err(err)?
        // The registry implements only part of the interface; never cache its properties.
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)
}

/// Connect to the accessibility bus. Deliberately not `atspi`'s `AccessibilityConnection`: that
/// also opens a direct connection to every running application, which is slow, noisy for stale
/// entries, and not needed to read one window.
async fn connect() -> Result<Connection> {
    let session = Connection::session().await.map_err(err)?;
    let address = BusProxy::new(&session)
        .await
        .map_err(err)?
        .get_address()
        .await
        .map_err(err)?;
    atspi::zbus::connection::Builder::address(address.as_str())
        .map_err(err)?
        .build()
        .await
        .map_err(err)
}

async fn extents(conn: &Connection, acc: &AccessibleProxy<'_>) -> Option<Rect> {
    let comp = ComponentProxy::builder(conn)
        .destination(acc.inner().destination().to_owned())
        .ok()?
        .path(acc.inner().path().to_owned())
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    let (x, y, w, h) = comp.get_extents(CoordType::Screen).await.ok()?;
    (w > 0 && h > 0).then(|| Rect::new(x, y, w as u32, h as u32))
}

/// The active top-level window of whichever application has one.
async fn active_window(conn: &Connection, deadline: Instant) -> Option<ObjectRefOwned> {
    let root = registry_root(conn).await.ok()?;
    for app in root.get_children().await.ok()? {
        if Instant::now() > deadline || app.is_null() {
            break;
        }
        let Ok(app_proxy) = proxy_for(conn, &app).await else {
            continue;
        };
        let Ok(windows) = app_proxy.get_children().await else {
            continue;
        };
        for w in windows {
            if w.is_null() {
                continue;
            }
            let Ok(wp) = proxy_for(conn, &w).await else {
                continue;
            };
            if wp
                .get_state()
                .await
                .is_ok_and(|s| s.contains(State::Active))
            {
                return Some(w);
            }
        }
    }
    None
}

async fn snapshot(conn: Arc<Connection>, limit: usize) -> Result<Vec<A11yNode>> {
    let started = Instant::now();
    let deadline = started + BUDGET;
    let Some(window) = active_window(&conn, deadline).await else {
        return Ok(vec![]);
    };
    let c: &Connection = &conn;
    let mut out: Vec<A11yNode> = vec![];
    let mut stack = vec![(window, 0usize)];
    let mut visited = 0usize;
    while let Some((obj, depth)) = stack.pop() {
        if out.len() >= limit || visited >= MAX_VISITED || Instant::now() > deadline {
            break;
        }
        visited += 1;
        let Ok(acc) = proxy_for(c, &obj).await else {
            continue;
        };
        let Ok(state) = acc.get_state().await else {
            continue;
        };
        // Hidden parts (closed menus, background tabs) and disabled ones are not worth listing.
        if !state.contains(State::Showing) {
            continue;
        }
        let Ok(role) = acc.get_role().await else {
            continue;
        };
        // Secrets: neither listed nor opened.
        if role == Role::PasswordText {
            continue;
        }
        let kind = kind_of(role, state.contains(State::Editable));
        if kind != Kind::Skip
            && (state.contains(State::Enabled) || state.contains(State::Sensitive))
        {
            if let (Ok(name), Some(rect)) = (acc.name().await, extents(c, &acc).await) {
                out.push(A11yNode {
                    handle: encode_handle(obj.name_as_str().unwrap_or_default(), obj.path_as_str()),
                    role: role_label(role),
                    name: name.trim().to_string(),
                    rect,
                    editable: kind == Kind::Edit,
                    sensitive: false,
                });
            }
        }
        if depth < MAX_DEPTH {
            if let Ok(kids) = acc.get_children().await {
                // Reversed, so the stack pops them in reading order.
                for k in kids.into_iter().rev() {
                    if !k.is_null() {
                        stack.push((k, depth + 1));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Look the control up again; refuse unless it is still the one that was listed.
async fn verified(
    conn: &Connection,
    node: &A11yNode,
) -> Result<(AccessibleProxy<'static>, String, String)> {
    let (bus, path) = decode_handle(&node.handle).ok_or_else(|| err("bad control handle"))?;
    let acc = proxy_at(conn, bus, path).await?;
    let changed = || {
        Error::platform(format!(
            "the control {} changed or disappeared; look at the new list",
            node.label()
        ))
    };
    let role = acc.get_role().await.map_err(|_| changed())?;
    let name = acc.name().await.map_err(|_| changed())?;
    let state = acc.get_state().await.map_err(|_| changed())?;
    let now = extents(conn, &acc).await.ok_or_else(changed)?;
    if role_label(role) != node.role
        || name.trim() != node.name
        || !state.contains(State::Showing)
        || !about_same_place(node.rect, now)
    {
        return Err(changed());
    }
    Ok((acc, bus.to_string(), path.to_string()))
}

async fn press(conn: Arc<Connection>, node: A11yNode) -> Result<()> {
    let (_acc, bus, path) = verified(&conn, &node).await?;
    let action = ActionProxy::builder(&conn)
        .destination(bus)
        .map_err(err)?
        .path(path)
        .map_err(err)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)?;
    if action.n_actions().await.map_err(err)? < 1 {
        return Err(Error::platform(format!(
            "the control {} cannot be pressed this way; click it instead",
            node.label()
        )));
    }
    if action.do_action(0).await.map_err(err)? {
        Ok(())
    } else {
        Err(Error::platform(format!("{} did not react", node.label())))
    }
}

async fn set_text(conn: Arc<Connection>, node: A11yNode, text: String) -> Result<()> {
    let (_acc, bus, path) = verified(&conn, &node).await?;
    let editable = EditableTextProxy::builder(&conn)
        .destination(bus)
        .map_err(err)?
        .path(path)
        .map_err(err)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(err)?;
    if editable.set_text_contents(&text).await.map_err(err)? {
        Ok(())
    } else {
        Err(Error::platform(format!(
            "{} refused the new text; click it and type instead",
            node.label()
        )))
    }
}

impl Drop for Atspi {
    fn drop(&mut self) {
        // A runtime must not be dropped from async code (the backend can be dropped anywhere).
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// The AT-SPI connection, made on first use. A failed attempt is not retried for 30 seconds.
pub struct Atspi {
    rt: Option<tokio::runtime::Runtime>,
    conn: Mutex<Conn>,
}

enum Conn {
    Unknown,
    Up(Arc<Connection>),
    Down(Instant),
}

impl Default for Atspi {
    fn default() -> Self {
        Self::new()
    }
}

impl Atspi {
    pub fn new() -> Self {
        Self {
            rt: Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(1)
                    .thread_name("ghostwright-atspi")
                    .enable_all()
                    .build()
                    .expect("tokio runtime for AT-SPI"),
            ),
            conn: Mutex::new(Conn::Unknown),
        }
    }

    /// Run `fut` on the AT-SPI runtime and wait for it (works from any thread).
    fn block<T: Send + 'static>(
        &self,
        limit: Duration,
        fut: impl std::future::Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        let Some(rt) = &self.rt else {
            return Err(Error::platform("accessibility backend is shut down"));
        };
        rt.spawn(async move {
            let r = match tokio::time::timeout(limit, fut).await {
                Ok(r) => r,
                Err(_) => Err(Error::platform("accessibility request timed out")),
            };
            let _ = tx.send(r);
        });
        rx.recv_timeout(limit + Duration::from_secs(1))
            .map_err(|_| Error::platform("accessibility request timed out"))?
    }

    fn connection(&self) -> Option<Arc<Connection>> {
        let mut g = self.conn.lock().unwrap();
        match &*g {
            Conn::Up(c) => return Some(c.clone()),
            Conn::Down(t) if t.elapsed() < Duration::from_secs(30) => return None,
            _ => {}
        }
        match self.block(Duration::from_secs(2), async { connect().await }) {
            Ok(c) => {
                let c = Arc::new(c);
                *g = Conn::Up(c.clone());
                Some(c)
            }
            Err(e) => {
                tracing::debug!("AT-SPI not available: {e}");
                *g = Conn::Down(Instant::now());
                None
            }
        }
    }

    pub fn available(&self) -> bool {
        self.connection().is_some()
    }

    pub fn snapshot(&self, limit: usize) -> Result<Vec<A11yNode>> {
        let c = self
            .connection()
            .ok_or_else(|| err("the accessibility bus is not available"))?;
        self.block(BUDGET + Duration::from_secs(1), snapshot(c, limit))
    }

    pub fn press(&self, node: &A11yNode) -> Result<()> {
        let c = self
            .connection()
            .ok_or_else(|| err("the accessibility bus is not available"))?;
        self.block(Duration::from_secs(5), press(c, node.clone()))
    }

    pub fn set_text(&self, node: &A11yNode, text: &str) -> Result<()> {
        let c = self
            .connection()
            .ok_or_else(|| err("the accessibility bus is not available"))?;
        self.block(
            Duration::from_secs(5),
            set_text(c, node.clone(), text.to_string()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_sorted_into_press_edit_and_skip() {
        for r in [
            Role::Button,
            Role::Link,
            Role::MenuItem,
            Role::CheckBox,
            Role::PageTab,
            Role::ListItem,
            Role::ComboBox,
        ] {
            assert_eq!(kind_of(r, false), Kind::Press, "{r}");
        }
        assert_eq!(kind_of(Role::Entry, false), Kind::Edit);
        assert_eq!(kind_of(Role::Text, true), Kind::Edit);
        assert_eq!(
            kind_of(Role::Text, false),
            Kind::Skip,
            "read-only text is not a field"
        );
        for r in [
            Role::Panel,
            Role::Frame,
            Role::Label,
            Role::Filler,
            Role::Image,
            Role::ScrollBar,
        ] {
            assert_eq!(kind_of(r, false), Kind::Skip, "{r}");
        }
        // Passwords are not a kind at all: the walk skips them before asking.
        assert_eq!(kind_of(Role::PasswordText, true), Kind::Skip);
    }

    #[test]
    fn handles_round_trip_and_reject_garbage() {
        let h = encode_handle(":1.42", "/org/a11y/atspi/accessible/17");
        assert_eq!(
            decode_handle(&h),
            Some((":1.42", "/org/a11y/atspi/accessible/17"))
        );
        assert_eq!(decode_handle("nonsense"), None);
        assert_eq!(decode_handle(&format!("{SEP}/x")), None);
        assert_eq!(decode_handle(&format!(":1.1{SEP}not-a-path")), None);
    }

    #[test]
    fn small_movement_is_the_same_control_a_jump_is_not() {
        let r = Rect::new(100, 100, 80, 30);
        assert!(about_same_place(r, Rect::new(104, 98, 80, 30)));
        assert!(!about_same_place(r, Rect::new(300, 100, 80, 30)));
        assert!(!about_same_place(r, Rect::new(100, 100, 200, 30)));
    }

    #[test]
    fn labels_are_lowercase_words() {
        assert_eq!(role_label(Role::Button), "button");
        assert_eq!(
            role_label(Role::MenuItem),
            role_label(Role::MenuItem).to_lowercase()
        );
    }
}
