//! In-memory [`Platform`] for tests, demos and CI. Records every call.

use crate::action::{MouseButton, WindowOp};
use crate::error::{Error, Result};
use crate::frame::Frame;
use crate::geometry::{Point, Rect, ScreenInfo};
use crate::platform::{DesktopInfo, Platform, WindowInfo};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Move(Point),
    Button(MouseButton, bool),
    /// A click delivered to the window under the point without moving the pointer.
    BackgroundClick(Point, MouseButton, u32),
    Scroll(i32, i32),
    Key(String, bool),
    Type(String),
    Focus(u64),
    OpenUrl(String),
    Launch(String),
    /// Switched to this workspace (0-based).
    Desktop(u32),
    /// A window operation on the active window (or the desktop).
    Window(WindowOp),
    /// Handle of the control pressed through accessibility.
    Press(String),
    SetText(String, String),
}

pub struct MockPlatform {
    size: (u32, u32),
    state: Mutex<State>,
}

struct State {
    cursor: Point,
    calls: Vec<Call>,
    windows: Vec<WindowInfo>,
    monitors: Option<Vec<crate::monitors::MonitorInfo>>,
    clipboard: String,
    frame: Frame,
    /// When set, the n-th capture (from 0) returns `generator(n)` instead of `frame`.
    generator: Option<FrameGen>,
    captures: usize,
    launch_fails: bool,
    background_ok: bool,
    desktops: Option<DesktopInfo>,
    a11y: Option<Vec<crate::a11y::A11yNode>>,
}

type FrameGen = Box<dyn Fn(usize) -> Frame + Send>;

impl MockPlatform {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            size: (width, height),
            state: Mutex::new(State {
                cursor: Point::new(0, 0),
                calls: vec![],
                windows: vec![],
                monitors: None,
                clipboard: String::new(),
                frame: Frame::solid(width, height, [255, 255, 255, 255]),
                generator: None,
                captures: 0,
                launch_fails: false,
                background_ok: false,
                desktops: None,
                a11y: None,
            }),
        }
    }

    /// Simulate several monitors (rectangles on the combined desktop; the first is primary).
    pub fn set_monitors(&self, rects: Vec<Rect>) {
        let list = rects
            .into_iter()
            .enumerate()
            .map(|(i, rect)| crate::monitors::MonitorInfo {
                index: i,
                name: format!("MOCK-{}", i + 1),
                rect,
                primary: i == 0,
            })
            .collect();
        self.state.lock().unwrap().monitors = Some(crate::monitors::normalize(list));
    }

    pub fn set_windows(&self, w: Vec<WindowInfo>) {
        self.state.lock().unwrap().windows = w;
    }

    pub fn set_frame(&self, f: Frame) {
        self.state.lock().unwrap().frame = f;
    }

    /// Make the screen change over time: the n-th capture (from 0) returns `f(n)`.
    pub fn set_frame_generator(&self, f: impl Fn(usize) -> Frame + Send + 'static) {
        self.state.lock().unwrap().generator = Some(Box::new(f));
    }

    /// Give the mock a tree of accessible controls (turns accessibility on). Replacing the tree
    /// after a snapshot simulates the UI changing under the agent.
    pub fn set_a11y(&self, nodes: Vec<crate::a11y::A11yNode>) {
        self.state.lock().unwrap().a11y = Some(nodes);
    }

    /// Make `launch_app` fail, as for an application that is not installed.
    /// Simulate `count` workspaces with `current` (0-based) showing. Without this, the mock has
    /// no workspaces (like a backend that does not support them).
    pub fn set_desktops(&self, current: u32, count: u32) {
        self.state.lock().unwrap().desktops = Some(DesktopInfo { current, count });
    }

    /// Whether `background_click` succeeds (it declines by default, like most real windows).
    pub fn set_background_click(&self, ok: bool) {
        self.state.lock().unwrap().background_ok = ok;
    }

    pub fn set_launch_fails(&self, fails: bool) {
        self.state.lock().unwrap().launch_fails = fails;
    }

    /// How many times the screen has been captured.
    pub fn capture_count(&self) -> usize {
        self.state.lock().unwrap().captures
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    /// The re-check a real backend does right before acting.
    fn check_still_there(&self, node: &crate::a11y::A11yNode) -> Result<()> {
        let st = self.state.lock().unwrap();
        let same = st.a11y.as_ref().is_some_and(|t| {
            t.iter()
                .any(|n| n.handle == node.handle && n.name == node.name && n.role == node.role)
        });
        if same {
            Ok(())
        } else {
            Err(Error::platform(format!(
                "the control {} changed or disappeared; look at the new list",
                node.label()
            )))
        }
    }

    fn rec(&self, c: Call) {
        self.state.lock().unwrap().calls.push(c);
    }
}

impl Platform for MockPlatform {
    fn name(&self) -> &str {
        "mock"
    }
    fn screen_info(&self) -> Result<ScreenInfo> {
        Ok(ScreenInfo {
            width: self.size.0,
            height: self.size.1,
        })
    }
    fn monitors(&self) -> Result<Vec<crate::monitors::MonitorInfo>> {
        if let Some(m) = self.state.lock().unwrap().monitors.clone() {
            return Ok(m);
        }
        Ok(vec![crate::monitors::MonitorInfo {
            index: 0,
            name: "MOCK-1".into(),
            rect: Rect::new(0, 0, self.size.0, self.size.1),
            primary: true,
        }])
    }
    fn capture(&self, region: Option<Rect>) -> Result<Frame> {
        let f = {
            let mut st = self.state.lock().unwrap();
            let n = st.captures;
            st.captures += 1;
            match &st.generator {
                Some(g) => g(n),
                None => st.frame.clone(),
            }
        };
        match region {
            Some(r) => f.crop(r),
            None => Ok(f),
        }
    }
    fn cursor_position(&self) -> Result<Point> {
        Ok(self.state.lock().unwrap().cursor)
    }
    fn mouse_move(&self, to: Point) -> Result<()> {
        self.state.lock().unwrap().cursor = to;
        self.rec(Call::Move(to));
        Ok(())
    }
    fn mouse_button(&self, b: MouseButton, down: bool) -> Result<()> {
        self.rec(Call::Button(b, down));
        Ok(())
    }
    fn background_click(&self, at: Point, b: MouseButton, count: u32) -> Result<bool> {
        if !self.state.lock().unwrap().background_ok {
            return Ok(false);
        }
        self.rec(Call::BackgroundClick(at, b, count));
        Ok(true)
    }
    fn scroll(&self, dx: i32, dy: i32) -> Result<()> {
        self.rec(Call::Scroll(dx, dy));
        Ok(())
    }
    fn key(&self, key: &str, down: bool) -> Result<()> {
        self.rec(Call::Key(key.to_string(), down));
        Ok(())
    }
    fn type_text(&self, text: &str) -> Result<()> {
        self.rec(Call::Type(text.to_string()));
        Ok(())
    }
    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.state.lock().unwrap().windows.clone())
    }
    fn active_window(&self) -> Result<Option<WindowInfo>> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .windows
            .iter()
            .find(|w| w.active)
            .cloned())
    }
    fn focus_window(&self, id: u64) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        if !s.windows.iter().any(|w| w.id == id) {
            return Err(Error::platform(format!("no window {id}")));
        }
        for w in s.windows.iter_mut() {
            w.active = w.id == id;
        }
        s.calls.push(Call::Focus(id));
        Ok(())
    }
    fn clipboard_get(&self) -> Result<String> {
        Ok(self.state.lock().unwrap().clipboard.clone())
    }
    fn clipboard_set(&self, text: &str) -> Result<()> {
        self.state.lock().unwrap().clipboard = text.to_string();
        Ok(())
    }
    fn open_url(&self, url: &str) -> Result<()> {
        self.rec(Call::OpenUrl(url.to_string()));
        Ok(())
    }
    fn a11y_available(&self) -> bool {
        self.state.lock().unwrap().a11y.is_some()
    }
    fn a11y_snapshot(&self, limit: usize) -> Result<Vec<crate::a11y::A11yNode>> {
        let st = self.state.lock().unwrap();
        let tree = st
            .a11y
            .as_ref()
            .ok_or_else(|| Error::Unsupported("no a11y".into()))?;
        Ok(tree.iter().take(limit).cloned().collect())
    }
    fn a11y_press(&self, node: &crate::a11y::A11yNode) -> Result<()> {
        self.check_still_there(node)?;
        self.rec(Call::Press(node.handle.clone()));
        Ok(())
    }
    fn a11y_set_text(&self, node: &crate::a11y::A11yNode, text: &str) -> Result<()> {
        self.check_still_there(node)?;
        self.rec(Call::SetText(node.handle.clone(), text.to_string()));
        Ok(())
    }
    fn desktops(&self) -> Result<DesktopInfo> {
        self.state
            .lock()
            .unwrap()
            .desktops
            .ok_or_else(|| Error::Unsupported("the mock has no workspaces".into()))
    }
    fn switch_desktop(&self, index: u32) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        let d = s
            .desktops
            .as_mut()
            .ok_or_else(|| Error::Unsupported("the mock has no workspaces".into()))?;
        if index >= d.count {
            return Err(Error::platform(format!("no workspace {index}")));
        }
        d.current = index;
        s.calls.push(Call::Desktop(index));
        Ok(())
    }
    fn window_op(&self, op: WindowOp) -> Result<()> {
        self.rec(Call::Window(op));
        Ok(())
    }
    fn launch_app(&self, name: &str) -> Result<()> {
        if self.state.lock().unwrap().launch_fails {
            return Err(Error::platform(format!("no application named '{name}'")));
        }
        self.rec(Call::Launch(name.to_string()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::{Action, MouseButton, WindowOp};
    use crate::config::{SafetyConfig, SpeedProfile};
    use crate::executor::Executor;
    use crate::overlay::{NullOverlay, OverlayItem};
    use crate::safety::SafetyPolicy;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    fn exec(mock: Arc<MockPlatform>, cfg: SafetyConfig, speed: SpeedProfile) -> Executor {
        Executor::new(mock, Arc::new(NullOverlay), SafetyPolicy::new(cfg)).with_speed(speed, 0.0)
    }

    fn ctl(handle: &str, role: &str, name: &str, r: Rect) -> crate::a11y::A11yNode {
        crate::a11y::A11yNode {
            handle: handle.into(),
            role: role.into(),
            name: name.into(),
            rect: r,
            editable: role == "entry",
            sensitive: role == "password text",
        }
    }

    fn form() -> Arc<MockPlatform> {
        let m = Arc::new(MockPlatform::new(400, 300));
        m.set_a11y(vec![
            ctl("ok", "button", "OK", Rect::new(10, 10, 60, 20)),
            ctl("send", "button", "Send", Rect::new(100, 10, 60, 20)),
            ctl("to", "entry", "To", Rect::new(10, 50, 200, 20)),
            ctl(
                "pw",
                "password text",
                "Password",
                Rect::new(10, 90, 200, 20),
            ),
        ]);
        m
    }

    fn exec_in(m: &Arc<MockPlatform>, mode: crate::config::InputMode) -> (Executor, Arc<Recorder>) {
        let rec = Arc::new(Recorder::default());
        let e = Executor::new(
            m.clone(),
            rec.clone(),
            SafetyPolicy::new(SafetyConfig::default()),
        )
        .with_speed(SpeedProfile::Fastest, 0.0)
        .with_mode(mode);
        (e, rec)
    }

    #[test]
    fn background_click_leaves_the_pointer_alone_and_falls_back_when_declined() {
        use crate::config::InputMode;
        let click = Action::Click {
            x: 30,
            y: 40,
            button: MouseButton::Left,
            count: 2,
        };
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_background_click(true);
        let (e, _) = exec_in(&m, InputMode::Drive);
        let e = e.with_background_click(true);
        e.execute(&click).unwrap();
        assert_eq!(
            m.calls(),
            vec![Call::BackgroundClick(
                Point::new(30, 40),
                MouseButton::Left,
                2
            )]
        );

        // The window declines: a normal click is made instead.
        let m = Arc::new(MockPlatform::new(100, 100));
        let (e, _) = exec_in(&m, InputMode::Drive);
        e.with_background_click(true).execute(&click).unwrap();
        assert!(m.calls().contains(&Call::Move(Point::new(30, 40))));
        assert!(m.calls().contains(&Call::Button(MouseButton::Left, true)));

        // Switched off: never tried.
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_background_click(true);
        let (e, _) = exec_in(&m, InputMode::Drive);
        e.execute(&click).unwrap();
        assert!(
            !m.calls()
                .iter()
                .any(|c| matches!(c, Call::BackgroundClick(..)))
        );
    }

    fn input_calls(m: &MockPlatform) -> Vec<Call> {
        m.calls()
    }

    fn every_kind_of_input() -> Vec<Action> {
        vec![
            Action::Click {
                x: 5,
                y: 6,
                button: MouseButton::Left,
                count: 1,
            },
            Action::MouseMove { x: 1, y: 1 },
            Action::Drag {
                from_x: 1,
                from_y: 1,
                to_x: 9,
                to_y: 9,
            },
            Action::Scroll {
                x: 1,
                y: 1,
                dx: 0,
                dy: 3,
            },
            Action::Type {
                text: "hello".into(),
            },
            Action::Key {
                keys: "ctrl+t".into(),
            },
            Action::OpenUrl {
                url: "https://example.com".into(),
            },
            Action::Launch {
                name: "firefox".into(),
            },
            Action::ClipboardSet { text: "x".into() },
            Action::FocusWindow { id: 1 },
        ]
    }

    #[test]
    fn dry_run_sends_no_input_but_shows_where_it_would_act() {
        use crate::config::InputMode;
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_windows(vec![crate::platform::WindowInfo {
            id: 1,
            title: "w".into(),
            class: "c".into(),
            rect: Rect::new(0, 0, 10, 10),
            active: false,
        }]);
        let (e, rec) = exec_in(&m, InputMode::DryRun);
        for a in every_kind_of_input() {
            let out = e.execute(&a).unwrap_or_else(|err| panic!("{a:?}: {err}"));
            assert!(out.message.unwrap().starts_with("dry-run: would "), "{a:?}");
        }
        assert!(
            input_calls(&m).is_empty(),
            "nothing may reach the platform: {:?}",
            m.calls()
        );
        assert_eq!(
            m.cursor_position().unwrap(),
            Point::new(0, 0),
            "the real pointer did not move"
        );
        let drawn = rec.0.lock().unwrap().clone();
        assert!(drawn.contains(&OverlayItem::Cursor {
            at: Point::new(5, 6)
        }));
        assert!(
            drawn
                .iter()
                .any(|d| matches!(d, OverlayItem::Highlight { at, .. } if *at == Point::new(5, 6)))
        );
        // Looking is still allowed, and so is waiting for nothing.
        assert!(
            e.execute(&Action::Screenshot { region: None })
                .unwrap()
                .image
                .is_some()
        );
        assert!(e.execute(&Action::ListWindows).is_ok());
    }

    #[test]
    fn dry_run_still_applies_denials_and_reports_questions_instead_of_asking() {
        use crate::config::InputMode;
        let m = Arc::new(MockPlatform::new(100, 100));
        let (e, _) = exec_in(&m, InputMode::DryRun);
        let err = e
            .execute(&Action::Key {
                keys: "ctrl+alt+delete".into(),
            })
            .unwrap_err();
        assert!(matches!(err, Error::Denied(_)));
        // The default confirmer would refuse; in a dry run nothing is asked, it is just reported.
        let out = e
            .execute(&Action::Type {
                text: "sudo rm -rf /".into(),
            })
            .unwrap();
        let msg = out.message.unwrap();
        assert!(msg.contains("would ask first"), "{msg}");
        assert!(m.calls().is_empty());
        // Named controls too.
        let f = form();
        let (e, rec) = exec_in(&f, InputMode::DryRun);
        e.a11y_refresh(10).unwrap();
        let out = e.execute(&Action::PressControl { n: 2 }).unwrap();
        assert!(out.message.unwrap().contains("would ask first"));
        assert!(f.calls().is_empty());
        assert!(
            rec.0
                .lock()
                .unwrap()
                .iter()
                .any(|d| matches!(d, OverlayItem::Cursor { at } if *at == Point::new(130, 20)))
        );
    }

    #[test]
    fn guide_mode_points_and_explains_but_never_acts() {
        use crate::config::InputMode;
        let m = Arc::new(MockPlatform::new(100, 100));
        let (e, rec) = exec_in(&m, InputMode::Guide);
        for a in every_kind_of_input() {
            let err = e.execute(&a).unwrap_err();
            assert!(err.to_string().contains("guide mode"), "{a:?}: {err}");
        }
        assert!(m.calls().is_empty());
        e.execute(&Action::Point {
            x: 40,
            y: 50,
            label: Some("Click here".into()),
        })
        .unwrap();
        let drawn = rec.0.lock().unwrap().clone();
        assert!(
            drawn.iter().any(
                |d| matches!(d, OverlayItem::Highlight { at, .. } if *at == Point::new(40, 50))
            )
        );
        assert!(
            drawn
                .iter()
                .any(|d| matches!(d, OverlayItem::Text { text, .. } if text == "Click here"))
        );
        assert!(e.execute(&Action::Screenshot { region: None }).is_ok());
        assert!(
            m.calls().is_empty(),
            "pointing never moves the real pointer"
        );
    }

    #[test]
    fn background_mode_only_uses_accessibility_controls() {
        use crate::config::InputMode;
        let m = form();
        let (e, _) = exec_in(&m, InputMode::Background);
        e.a11y_refresh(10).unwrap();
        for a in [
            Action::Click {
                x: 5,
                y: 6,
                button: MouseButton::Left,
                count: 1,
            },
            Action::MouseMove { x: 1, y: 1 },
            Action::Type {
                text: "hello".into(),
            },
            Action::Key {
                keys: "ctrl+t".into(),
            },
            Action::Scroll {
                x: 1,
                y: 1,
                dx: 0,
                dy: 3,
            },
            Action::Launch {
                name: "firefox".into(),
            },
        ] {
            let err = e.execute(&a).unwrap_err();
            assert!(err.to_string().contains("background mode"), "{a:?}: {err}");
        }
        assert!(m.calls().is_empty());
        e.execute(&Action::PressControl { n: 1 }).unwrap();
        e.execute(&Action::SetText {
            n: 3,
            text: "ann".into(),
        })
        .unwrap();
        e.execute(&Action::OpenUrl {
            url: "https://example.com".into(),
        })
        .unwrap();
        assert_eq!(
            m.calls(),
            vec![
                Call::Press("ok".into()),
                Call::SetText("to".into(), "ann".into()),
                Call::OpenUrl("https://example.com".into())
            ]
        );
        assert_eq!(
            m.cursor_position().unwrap(),
            Point::new(0, 0),
            "the pointer never moved"
        );
        // Send still asks, even here.
        assert!(e.execute(&Action::PressControl { n: 2 }).is_err());
    }

    #[test]
    fn drive_mode_is_the_unchanged_default() {
        let m = Arc::new(MockPlatform::new(100, 100));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        assert_eq!(e.mode(), crate::config::InputMode::Drive);
        e.execute(&Action::Type { text: "hi".into() }).unwrap();
        assert_eq!(m.calls(), vec![Call::Type("hi".into())]);
    }

    #[test]
    fn controls_are_listed_without_secrets_and_pressed_by_number() {
        let m = form();
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let list = e.a11y_refresh(50).unwrap();
        assert_eq!(
            list.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["OK", "Send", "To"],
            "the password field must never be listed"
        );
        let out = e.execute(&Action::PressControl { n: 1 }).unwrap();
        assert!(out.message.unwrap().contains("OK"));
        assert!(m.calls().contains(&Call::Press("ok".into())));
        // Numbers outside the list (including the hidden password field's would-be #4) are refused.
        for n in [0, 4, 99] {
            assert!(e.execute(&Action::PressControl { n }).is_err(), "#{n}");
        }
        assert!(!m.calls().contains(&Call::Press("pw".into())));
    }

    #[test]
    fn send_and_friends_always_ask_even_when_the_model_did_not() {
        use crate::executor::AutoConfirm;
        let m = form();
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        e.a11y_refresh(50).unwrap();
        // By number...
        let err = e.execute(&Action::PressControl { n: 2 }).unwrap_err();
        assert!(err.to_string().contains("not confirmed"), "{err}");
        // ...and by a pixel click that lands on the same control.
        let err = e
            .execute(&Action::Click {
                x: 120,
                y: 20,
                button: MouseButton::Left,
                count: 1,
            })
            .unwrap_err();
        assert!(err.to_string().contains("Send"), "{err}");
        assert!(
            m.calls()
                .iter()
                .all(|c| !matches!(c, Call::Press(_) | Call::Button(..)))
        );
        // A click elsewhere is untouched.
        e.execute(&Action::Click {
            x: 30,
            y: 20,
            button: MouseButton::Left,
            count: 1,
        })
        .unwrap();
        // With confirmation granted it goes through.
        let e = Executor::new(
            m.clone(),
            Arc::new(NullOverlay),
            SafetyPolicy::new(SafetyConfig::default()),
        )
        .with_confirmer(Arc::new(AutoConfirm));
        e.a11y_refresh(50).unwrap();
        e.execute(&Action::PressControl { n: 2 }).unwrap();
        assert!(m.calls().contains(&Call::Press("send".into())));
    }

    #[test]
    fn a_control_that_changed_is_not_pressed() {
        let m = form();
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        e.a11y_refresh(50).unwrap();
        // The UI changes between the list and the press: #1 is now something else.
        m.set_a11y(vec![ctl(
            "ok",
            "button",
            "Reset everything",
            Rect::new(10, 10, 60, 20),
        )]);
        let err = e.execute(&Action::PressControl { n: 1 }).unwrap_err();
        assert!(err.to_string().contains("changed or disappeared"), "{err}");
        assert!(m.calls().iter().all(|c| !matches!(c, Call::Press(_))));
    }

    #[test]
    fn set_text_needs_an_editable_control() {
        let m = form();
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        e.a11y_refresh(50).unwrap();
        assert!(
            e.execute(&Action::SetText {
                n: 1,
                text: "x".into()
            })
            .is_err()
        );
        e.execute(&Action::SetText {
            n: 3,
            text: "ann@example.com".into(),
        })
        .unwrap();
        assert!(
            m.calls()
                .contains(&Call::SetText("to".into(), "ann@example.com".into()))
        );
    }

    #[test]
    fn nothing_is_read_for_blocked_windows_and_hidden_areas_are_left_out() {
        let m = form();
        let cfg = SafetyConfig {
            blackout_regions: vec![Rect::new(90, 0, 100, 40)], // covers "Send"
            blocked_window_titles: vec!["KeePass".into()],
            ..Default::default()
        };
        let e = exec(m.clone(), cfg, SpeedProfile::Fastest);
        let names: Vec<_> = e
            .a11y_refresh(50)
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect();
        assert_eq!(names, ["OK", "To"]);
        m.set_windows(vec![crate::platform::WindowInfo {
            id: 1,
            title: "KeePass vault".into(),
            class: "x".into(),
            rect: Rect::new(0, 0, 400, 300),
            active: true,
        }]);
        assert!(e.a11y_refresh(50).unwrap().is_empty());
        assert!(
            e.execute(&Action::PressControl { n: 1 }).is_err(),
            "the old list is gone too"
        );
    }

    #[test]
    fn platforms_without_accessibility_just_have_no_controls() {
        let m = Arc::new(MockPlatform::new(10, 10));
        let e = exec(m, SafetyConfig::default(), SpeedProfile::Fastest);
        assert!(e.a11y_refresh(10).unwrap().is_empty());
    }

    #[test]
    fn adaptive_settle_returns_once_the_screen_stops_changing() {
        let m = Arc::new(MockPlatform::new(64, 64));
        // Changes for the first 3 captures, then holds still.
        m.set_frame_generator(|n| {
            let v = if n < 3 { (n as u8) * 80 } else { 240 };
            Frame::solid(64, 64, [v, v, v, 255])
        });
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let t = Instant::now();
        assert!(e.settle_adaptive(3000).unwrap());
        assert!(
            t.elapsed() < Duration::from_millis(1000),
            "{:?}",
            t.elapsed()
        );
        assert!(m.capture_count() >= 4);
    }

    #[test]
    fn adaptive_settle_gives_up_on_a_screen_that_never_stops() {
        let m = Arc::new(MockPlatform::new(64, 64));
        m.set_frame_generator(|n| {
            let v = if n % 2 == 0 { 0 } else { 255 };
            Frame::solid(64, 64, [v, v, v, 255])
        });
        let e = exec(m, SafetyConfig::default(), SpeedProfile::Fastest);
        let t = Instant::now();
        assert!(!e.settle_adaptive(400).unwrap());
        let el = t.elapsed();
        assert!(
            el >= Duration::from_millis(380) && el < Duration::from_millis(900),
            "{el:?}"
        );
    }

    #[test]
    fn adaptive_settle_zero_cap_is_the_fixed_pause_and_honours_stop() {
        let m = Arc::new(MockPlatform::new(8, 8));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        assert!(e.settle_adaptive(0).unwrap());
        assert_eq!(m.capture_count(), 0);
        e.stop_flag().store(true, Ordering::SeqCst);
        assert!(e.settle_adaptive(1000).is_err());
    }

    #[test]
    fn click_moves_then_presses() {
        let m = Arc::new(MockPlatform::new(100, 100));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let r = e
            .execute(&Action::Click {
                x: 10,
                y: 20,
                button: MouseButton::Right,
                count: 2,
            })
            .unwrap();
        assert!(r.ok);
        let c = m.calls();
        assert_eq!(c[0], Call::Move(Point::new(10, 20)));
        assert_eq!(
            c.iter()
                .filter(|c| **c == Call::Button(MouseButton::Right, true))
                .count(),
            2
        );
    }

    #[test]
    fn chord_presses_and_releases_in_order() {
        let m = Arc::new(MockPlatform::new(10, 10));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        e.execute(&Action::Key {
            keys: "ctrl+shift+t".into(),
        })
        .unwrap();
        let k: Vec<_> = m.calls();
        assert_eq!(
            k,
            vec![
                Call::Key("ctrl".into(), true),
                Call::Key("shift".into(), true),
                Call::Key("t".into(), true),
                Call::Key("t".into(), false),
                Call::Key("shift".into(), false),
                Call::Key("ctrl".into(), false),
            ]
        );
        let m2 = Arc::new(MockPlatform::new(10, 10));
        let e2 = exec(m2.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        e2.execute(&Action::Key {
            keys: "ctrl++".into(),
        })
        .unwrap();
        assert!(m2.calls().contains(&Call::Key("plus".into(), true)));
    }

    #[test]
    fn denied_key_never_reaches_platform() {
        let m = Arc::new(MockPlatform::new(10, 10));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        assert!(
            e.execute(&Action::Key {
                keys: "ctrl+alt+Delete".into()
            })
            .is_err()
        );
        assert!(m.calls().is_empty());
    }

    #[test]
    fn blocked_window_stops_input_and_is_redacted() {
        let m = Arc::new(MockPlatform::new(50, 50));
        m.set_windows(vec![WindowInfo {
            id: 1,
            title: "Bank - Secret".into(),
            class: "b".into(),
            rect: Rect::new(10, 10, 10, 10),
            active: true,
        }]);
        let cfg = SafetyConfig {
            blocked_window_titles: vec!["secret".into()],
            ..Default::default()
        };
        let e = exec(m.clone(), cfg, SpeedProfile::Fastest);
        assert!(e.execute(&Action::Type { text: "x".into() }).is_err());
        let f = e.capture(None).unwrap();
        assert_eq!(f.pixel(12, 12), [0, 0, 0, 255]);
        assert_eq!(f.pixel(0, 0), [255, 255, 255, 255]);
    }

    #[test]
    fn click_rate_is_capped() {
        let m = Arc::new(MockPlatform::new(100, 100));
        let cfg = SafetyConfig {
            max_clicks_per_minute: Some(600),
            ..Default::default()
        }; // 100ms apart
        let e = exec(m, cfg, SpeedProfile::Fastest);
        let t = Instant::now();
        for _ in 0..4 {
            e.execute(&Action::Click {
                x: 1,
                y: 1,
                button: MouseButton::Left,
                count: 1,
            })
            .unwrap();
        }
        // 3 gaps of >=100ms.
        assert!(t.elapsed().as_millis() >= 290, "elapsed {:?}", t.elapsed());
    }

    #[test]
    fn stop_flag_aborts() {
        let m = Arc::new(MockPlatform::new(10, 10));
        let e = exec(m, SafetyConfig::default(), SpeedProfile::Fastest);
        e.stop_flag().store(true, Ordering::SeqCst);
        assert!(matches!(
            e.execute(&Action::Wait { ms: 5000 }),
            Err(Error::Stopped)
        ));
    }

    #[test]
    fn screenshot_returns_jpeg() {
        let m = Arc::new(MockPlatform::new(16, 16));
        let e = exec(m, SafetyConfig::default(), SpeedProfile::Fastest);
        let o = e.execute(&Action::Screenshot { region: None }).unwrap();
        assert_eq!(o.image.unwrap().mime, "image/jpeg");
    }

    #[derive(Default)]
    struct Recorder(Mutex<Vec<OverlayItem>>);
    impl crate::overlay::Overlay for Recorder {
        fn draw(&self, item: OverlayItem) -> Result<u64> {
            self.0.lock().unwrap().push(item);
            Ok(1)
        }
        fn remove(&self, _: u64) -> Result<()> {
            Ok(())
        }
        fn clear(&self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn mouse_actions_drive_the_ai_cursor_and_click_ripple() {
        let rec = Arc::new(Recorder::default());
        let m = Arc::new(MockPlatform::new(100, 100));
        let e = Executor::new(m, rec.clone(), SafetyPolicy::new(SafetyConfig::default()))
            .with_speed(SpeedProfile::Fastest, 0.0);
        e.execute(&Action::Click {
            x: 10,
            y: 20,
            button: MouseButton::Left,
            count: 2,
        })
        .unwrap();
        e.execute(&Action::Drag {
            from_x: 1,
            from_y: 2,
            to_x: 3,
            to_y: 4,
        })
        .unwrap();
        e.execute(&Action::Scroll {
            x: 7,
            y: 8,
            dx: 0,
            dy: 1,
        })
        .unwrap();
        e.execute(&Action::MouseMove { x: 9, y: 9 }).unwrap();
        e.execute(&Action::Type { text: "x".into() }).unwrap(); // no cursor for typing
        let got = rec.0.lock().unwrap().clone();
        let p = |x, y| Point::new(x, y);
        assert_eq!(
            got,
            vec![
                OverlayItem::Cursor { at: p(10, 20) },
                OverlayItem::Click { at: p(10, 20) },
                OverlayItem::Click { at: p(10, 20) }, // double click => two ripples
                OverlayItem::Cursor { at: p(1, 2) },
                OverlayItem::Cursor { at: p(3, 4) },
                OverlayItem::Cursor { at: p(7, 8) },
                OverlayItem::Cursor { at: p(9, 9) },
            ]
        );
    }

    // ---- workspaces and windows -------------------------------------------------------------

    fn win(id: u64, title: &str, class: &str, active: bool) -> WindowInfo {
        WindowInfo {
            id,
            title: title.into(),
            class: class.into(),
            rect: Rect::new(0, 0, 10, 10),
            active,
        }
    }

    fn workspace(to: &str) -> Action {
        Action::Workspace { to: to.into() }
    }

    fn window(op: WindowOp) -> Action {
        Action::Window { op, title: None }
    }

    #[test]
    fn workspaces_switch_next_previous_and_by_number() {
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_desktops(0, 3);
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let out = e.execute(&workspace("next")).unwrap();
        assert!(out.message.unwrap().contains("workspace 2 of 3"));
        e.execute(&workspace("3")).unwrap();
        e.execute(&workspace("next")).unwrap(); // wraps to the first
        e.execute(&workspace("previous")).unwrap(); // and back to the last
        assert_eq!(
            m.calls(),
            vec![
                Call::Desktop(1),
                Call::Desktop(2),
                Call::Desktop(0),
                Call::Desktop(2)
            ]
        );
        assert_eq!(m.desktops().unwrap().current, 2);
    }

    #[test]
    fn workspace_errors_are_clear_and_change_nothing() {
        let m = Arc::new(MockPlatform::new(100, 100));
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        // A backend without workspaces.
        let err = e.execute(&workspace("next")).unwrap_err().to_string();
        assert!(err.contains("no workspaces"), "{err}");
        // One workspace: nothing to switch to.
        m.set_desktops(0, 1);
        assert!(
            e.execute(&workspace("next"))
                .unwrap_err()
                .to_string()
                .contains("only one")
        );
        // Out of range / not understood.
        m.set_desktops(0, 3);
        for bad in ["4", "0", "sideways"] {
            assert!(e.execute(&workspace(bad)).is_err(), "{bad}");
        }
        assert!(m.calls().is_empty());
    }

    #[test]
    fn windows_are_focused_by_name_and_other_operations_reach_the_platform() {
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_windows(vec![
            win(1, "Inbox - Mozilla Firefox", "firefox", true),
            win(2, "Documents", "nemo", false),
        ]);
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let out = e
            .execute(&Action::Window {
                op: WindowOp::Focus,
                title: Some("documents".into()),
            })
            .unwrap();
        assert!(out.message.unwrap().contains("Documents"));
        assert_eq!(m.calls(), vec![Call::Focus(2)]);
        let err = e
            .execute(&Action::Window {
                op: WindowOp::Focus,
                title: Some("spotify".into()),
            })
            .unwrap_err()
            .to_string();
        assert!(err.contains("no open window matches"), "{err}");
        for op in [
            WindowOp::Minimize,
            WindowOp::Maximize,
            WindowOp::Restore,
            WindowOp::Fullscreen,
            WindowOp::ExitFullscreen,
            WindowOp::ShowDesktop,
        ] {
            e.execute(&window(op)).unwrap();
        }
        assert_eq!(m.calls().len(), 1 + 6);
        // Focus needs a name.
        assert!(e.execute(&window(WindowOp::Focus)).is_err());
    }

    #[test]
    fn closing_a_window_asks_and_is_refused_without_an_answer() {
        let m = Arc::new(MockPlatform::new(100, 100));
        // The default confirmer says no.
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest);
        let err = e.execute(&window(WindowOp::Close)).unwrap_err().to_string();
        assert!(
            err.contains("not confirmed") && err.contains("unsaved"),
            "{err}"
        );
        assert!(m.calls().is_empty(), "nothing was closed");
        // With a yes, it goes through.
        let e = exec(m.clone(), SafetyConfig::default(), SpeedProfile::Fastest)
            .with_confirmer(Arc::new(crate::executor::AutoConfirm));
        e.execute(&window(WindowOp::Close)).unwrap();
        assert_eq!(m.calls(), vec![Call::Window(WindowOp::Close)]);
    }

    #[test]
    fn guide_and_dry_run_modes_never_switch_or_close() {
        for mode in [
            crate::config::InputMode::Guide,
            crate::config::InputMode::Background,
        ] {
            let m = Arc::new(MockPlatform::new(100, 100));
            m.set_desktops(0, 3);
            let (e, _) = exec_in(&m, mode);
            assert!(e.execute(&workspace("next")).is_err(), "{mode:?}");
            assert!(e.execute(&window(WindowOp::Minimize)).is_err(), "{mode:?}");
            assert!(m.calls().is_empty(), "{mode:?}");
        }
        let m = Arc::new(MockPlatform::new(100, 100));
        m.set_desktops(0, 3);
        let (e, _) = exec_in(&m, crate::config::InputMode::DryRun);
        let out = e.execute(&workspace("next")).unwrap();
        assert!(out.message.unwrap().to_lowercase().contains("would"));
        e.execute(&window(WindowOp::Maximize)).unwrap();
        assert!(m.calls().is_empty(), "a dry run changes nothing");
        assert_eq!(m.desktops().unwrap().current, 0);
    }
}
