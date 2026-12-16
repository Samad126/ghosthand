//! In-memory [`Platform`] for tests, demos and CI. Records every call.

use crate::action::MouseButton;
use crate::error::{Error, Result};
use crate::frame::Frame;
use crate::geometry::{Point, Rect, ScreenInfo};
use crate::platform::{Platform, WindowInfo};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Move(Point),
    Button(MouseButton, bool),
    Scroll(i32, i32),
    Key(String, bool),
    Type(String),
    Focus(u64),
    OpenUrl(String),
    Launch(String),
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

    /// Make `launch_app` fail, as for an application that is not installed.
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
    use crate::action::Action;
    use crate::config::{SafetyConfig, SpeedProfile};
    use crate::executor::Executor;
    use crate::overlay::{NullOverlay, OverlayItem};
    use crate::safety::SafetyPolicy;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    fn exec(mock: Arc<MockPlatform>, cfg: SafetyConfig, speed: SpeedProfile) -> Executor {
        Executor::new(mock, Arc::new(NullOverlay), SafetyPolicy::new(cfg)).with_speed(speed, 0.0)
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
        assert!(e
            .execute(&Action::Key {
                keys: "ctrl+alt+Delete".into()
            })
            .is_err());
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
}
