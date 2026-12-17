//! A low-rate screen sampler: "approximately watching" while the user speaks.
//!
//! Skydive feeds a video stream to its model; Ghostwright cannot, because provider APIs take one
//! image per request. What it can do cheaply is keep one recent, already-redacted, already
//! downscaled frame (plus whether the screen changed since the previous one) ready, so that
//!
//! * a task that starts right after the user finished speaking can reuse that frame instead of
//!   capturing again (only for the very first screenshot, before the agent has touched anything),
//! * and the model can be told that the screen was changing while the user was talking.
//!
//! The sampler starts paused. [`Sampler::note_activity`] wakes it; it then captures at most
//! `fps` times a second and goes back to sleep after `idle_after` (30 s) without new activity.
//! Frames live in memory only and never touch disk. Capture goes through
//! [`Executor::capture`], so blackout regions and blocked windows are redacted exactly as for the
//! model.

use ghostwright_core::executor::Executor;
use ghostwright_core::frame::Frame;
use ghostwright_core::geometry::Rect;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Screen change below this (fraction of sampled pixels) is not a change.
const CHANGED: f32 = 0.002;

#[derive(Debug, Clone)]
pub struct Sample {
    /// Redacted and downscaled like the frames the agent sends.
    pub shown: Frame,
    /// Size of the captured area in real pixels.
    pub real: (u32, u32),
    /// The area that was captured (`None` = the whole desktop).
    pub view: Option<Rect>,
    /// Differs from the sample before it.
    pub changed: bool,
    pub at: Instant,
}

#[derive(Default)]
struct State {
    latest: Option<Sample>,
    last_activity: Option<Instant>,
    last_change: Option<Instant>,
    view: Option<Rect>,
    running: bool,
}

struct Inner {
    executor: Arc<Executor>,
    interval: Duration,
    max_side: u32,
    idle_after: Duration,
    state: Mutex<State>,
}

/// Cheap to clone; all clones share one sampler.
#[derive(Clone)]
pub struct Sampler {
    inner: Arc<Inner>,
}

impl Sampler {
    pub fn new(executor: Arc<Executor>, fps: f32, max_side: u32) -> Self {
        Self::with_idle_after(executor, fps, max_side, Duration::from_secs(30))
    }

    pub fn with_idle_after(
        executor: Arc<Executor>,
        fps: f32,
        max_side: u32,
        idle_after: Duration,
    ) -> Self {
        let fps = if fps.is_finite() {
            fps.clamp(0.1, 10.0)
        } else {
            1.0
        };
        Self {
            inner: Arc::new(Inner {
                executor,
                interval: Duration::from_secs_f32(1.0 / fps),
                max_side,
                idle_after,
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Which area to watch (the monitor the agent works on). Until set, the whole desktop.
    pub fn set_view(&self, view: Rect) {
        self.inner.state.lock().unwrap().view = Some(view);
    }

    /// The user is speaking or a task is starting: sample (again) for another `idle_after`.
    /// Starts the background task if it is not running; needs a Tokio runtime for that and just
    /// records the activity without one.
    pub fn note_activity(&self) {
        let mut st = self.inner.state.lock().unwrap();
        st.last_activity = Some(Instant::now());
        if st.running {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        st.running = true;
        let inner = self.inner.clone();
        handle.spawn(async move { Self::run(inner).await });
    }

    async fn run(inner: Arc<Inner>) {
        loop {
            let view = {
                let mut st = inner.state.lock().unwrap();
                let active = st
                    .last_activity
                    .is_some_and(|t| t.elapsed() < inner.idle_after);
                if !active {
                    st.running = false; // under the same lock note_activity takes: no stranding
                    return;
                }
                st.view
            };
            let (ex, max_side) = (inner.executor.clone(), inner.max_side);
            let shot = tokio::task::spawn_blocking(move || {
                let frame = ex.capture(view)?;
                let real = (frame.width, frame.height);
                Ok::<_, ghostwright_core::Error>((frame.downscale(max_side), real))
            })
            .await;
            if let Ok(Ok((shown, real))) = shot {
                let mut st = inner.state.lock().unwrap();
                let now = Instant::now();
                let changed = st
                    .latest
                    .as_ref()
                    .is_some_and(|l| l.view != view || l.shown.diff_ratio(&shown) > CHANGED);
                if changed {
                    st.last_change = Some(now);
                }
                st.latest = Some(Sample {
                    shown,
                    real,
                    view,
                    changed,
                    at: now,
                });
            }
            tokio::time::sleep(inner.interval).await;
        }
    }

    /// The latest sample of exactly `view`, if it is at most `max_age` old.
    pub fn fresh(&self, view: Rect, max_age: Duration) -> Option<Sample> {
        self.inner
            .state
            .lock()
            .unwrap()
            .latest
            .clone()
            .filter(|s| s.view == Some(view) && s.at.elapsed() <= max_age)
    }

    /// Did the screen change between two samples within the last `window`?
    pub fn changed_within(&self, window: Duration) -> bool {
        self.inner
            .state
            .lock()
            .unwrap()
            .last_change
            .is_some_and(|t| t.elapsed() <= window)
    }

    /// Whether the background task is currently running (false when paused).
    pub fn is_running(&self) -> bool {
        self.inner.state.lock().unwrap().running
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostwright_core::config::SafetyConfig;
    use ghostwright_core::mock::MockPlatform;
    use ghostwright_core::overlay::NullOverlay;
    use ghostwright_core::safety::SafetyPolicy;

    fn sampler(m: &Arc<MockPlatform>, fps: f32, idle: Duration) -> Sampler {
        let ex = Executor::new(
            m.clone(),
            Arc::new(NullOverlay),
            SafetyPolicy::new(SafetyConfig::default()),
        );
        Sampler::with_idle_after(Arc::new(ex), fps, 64, idle)
    }

    /// Poll `f` until it is true, for at most 5 seconds (loaded machines are slow, not wrong).
    async fn eventually(mut f: impl FnMut() -> bool) -> bool {
        for _ in 0..250 {
            if f() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    #[tokio::test]
    async fn starts_paused_samples_while_active_and_pauses_again() {
        let m = Arc::new(MockPlatform::new(100, 80));
        let s = sampler(&m, 10.0, Duration::from_millis(400));
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            m.capture_count(),
            0,
            "nothing is captured until there is activity"
        );
        assert!(!s.is_running());

        let t0 = Instant::now();
        s.note_activity();
        assert!(
            eventually(|| m.capture_count() >= 3).await,
            "it samples while active"
        );
        // At 10 fps there is one capture at once and then one per 100 ms, never a flood.
        let n = m.capture_count();
        let ms = t0.elapsed().as_millis() as usize;
        assert!(
            n <= ms / 100 + 2,
            "{n} captures in {ms} ms is faster than 10 per second"
        );
        assert!(s.is_running());

        // After the idle period it stops by itself.
        assert!(
            eventually(|| !s.is_running()).await,
            "it pauses after the idle period"
        );
        let settled = m.capture_count();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(m.capture_count(), settled, "paused: no more captures");

        // More activity wakes it again.
        s.note_activity();
        assert!(eventually(|| m.capture_count() > settled).await);
    }

    #[tokio::test]
    async fn keeps_one_downscaled_frame_with_a_changed_flag() {
        let m = Arc::new(MockPlatform::new(400, 200));
        // Still for the first captures, then a different screen.
        m.set_frame_generator(|n| {
            let v = if n < 2 { 255 } else { 10 };
            Frame::solid(400, 200, [v, v, v, 255])
        });
        let s = sampler(&m, 10.0, Duration::from_secs(10));
        let view = Rect::new(0, 0, 400, 200);
        s.set_view(view);
        s.note_activity();
        assert!(eventually(|| s.fresh(view, Duration::from_secs(5)).is_some()).await);
        let first = s.fresh(view, Duration::from_secs(5)).unwrap();
        assert_eq!(
            (first.shown.width, first.shown.height),
            (64, 32),
            "downscaled like model frames"
        );
        assert_eq!(first.real, (400, 200));
        assert!(
            eventually(|| s.changed_within(Duration::from_secs(5))).await,
            "the screen changed"
        );
        // Only the sample of the same area is handed out, and only while it is fresh.
        assert!(s
            .fresh(Rect::new(0, 0, 10, 10), Duration::from_secs(5))
            .is_none());
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(s.fresh(view, Duration::from_nanos(1)).is_none());
    }

    #[test]
    fn without_a_runtime_activity_is_only_recorded() {
        let m = Arc::new(MockPlatform::new(10, 10));
        let s = sampler(&m, 10.0, Duration::from_secs(1));
        s.note_activity(); // no Tokio runtime here: must not panic
        assert!(!s.is_running());
        assert_eq!(m.capture_count(), 0);
    }

    #[tokio::test]
    async fn redaction_applies_to_samples() {
        let m = Arc::new(MockPlatform::new(40, 40));
        m.set_frame(Frame::solid(40, 40, [200, 200, 200, 255]));
        let cfg = SafetyConfig {
            blackout_regions: vec![Rect::new(0, 0, 40, 40)],
            ..Default::default()
        };
        let ex = Executor::new(m.clone(), Arc::new(NullOverlay), SafetyPolicy::new(cfg));
        let s = Sampler::with_idle_after(Arc::new(ex), 10.0, 64, Duration::from_secs(10));
        let view = Rect::new(0, 0, 40, 40);
        s.set_view(view);
        s.note_activity();
        assert!(eventually(|| s.fresh(view, Duration::from_secs(5)).is_some()).await);
        let sample = s.fresh(view, Duration::from_secs(5)).unwrap();
        assert_eq!(
            sample.shown.pixel(5, 5),
            [0, 0, 0, 255],
            "blacked out before anything stores it"
        );
    }
}
