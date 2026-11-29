//! Motion for the shell: eased values driven from `render`, and the shared
//! enter animation for popups.
//!
//! gpui has no CSS-style transitions, so state that should glide (the sidebar
//! width, the logo/toggle hover) lives in an [`Eased`] value that is read with
//! the current time on every frame; `render` asks for another frame while any
//! of them is still moving. One-shot entrances (menus, dialogs, banners, new
//! tabs) use `with_animation` with [`enter`].
//!
//! Set `ZYPLUS_REDUCE_MOTION=1` to collapse every duration to 1 ms (the e2e
//! runner does, so screenshots never catch a half-faded frame).

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Whether motion is switched off (`ZYPLUS_REDUCE_MOTION` set to anything but `0`).
fn reduce_motion() -> bool {
    static REDUCE: OnceLock<bool> = OnceLock::new();
    *REDUCE.get_or_init(|| {
        std::env::var("ZYPLUS_REDUCE_MOTION")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
}

/// A duration in milliseconds, or 1 ms when motion is reduced (never zero:
/// gpui divides elapsed time by it).
pub fn ms(millis: u64) -> Duration {
    if reduce_motion() {
        Duration::from_millis(1)
    } else {
        Duration::from_millis(millis)
    }
}

/// The entrance animation shared by popups: fast start, soft landing.
pub fn enter(millis: u64) -> gpui::Animation {
    gpui::Animation::new(ms(millis)).with_easing(gpui::ease_out_quint())
}

pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Decelerating curve: quick at first, settling at the end. Input is clamped.
pub fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// A value that glides to its target. Retargeting mid-flight starts from where
/// the value currently is, so reversing a half-open sidebar does not jump.
#[derive(Clone, Debug)]
pub struct Eased {
    from: f32,
    to: f32,
    started: Option<Instant>,
    duration: Duration,
}

impl Eased {
    pub fn new(value: f32, millis: u64) -> Self {
        Self {
            from: value,
            to: value,
            started: None,
            duration: ms(millis),
        }
    }

    /// Jump to `value` without animating (session restore).
    pub fn snap(&mut self, value: f32) {
        self.from = value;
        self.to = value;
        self.started = None;
    }

    /// Glide to `target` from the current value.
    pub fn set(&mut self, target: f32, now: Instant) {
        if target == self.to {
            return;
        }
        self.from = self.value(now);
        self.to = target;
        self.started = Some(now);
    }

    pub fn value(&self, now: Instant) -> f32 {
        match self.started {
            None => self.to,
            Some(start) => {
                let elapsed = now.saturating_duration_since(start).as_secs_f32();
                let t = elapsed / self.duration.as_secs_f32();
                lerp(self.from, self.to, ease_out_cubic(t))
            }
        }
    }

    /// True once the value has reached its target (no more frames needed).
    pub fn settled(&self, now: Instant) -> bool {
        match self.started {
            None => true,
            Some(start) => now.saturating_duration_since(start) >= self.duration,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_hits_endpoints_and_is_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        let mut last = 0.0;
        for step in 1..=20 {
            let value = ease_out_cubic(step as f32 / 20.0);
            assert!(value >= last);
            last = value;
        }
    }

    #[test]
    fn eased_glides_then_settles() {
        let t0 = Instant::now();
        let mut value = Eased::new(1.0, 200);
        assert!(value.settled(t0));
        value.set(0.0, t0);
        assert!(!value.settled(t0));
        let mid = value.value(t0 + value.duration / 2);
        assert!(mid > 0.0 && mid < 1.0, "mid-flight value was {mid}");
        let end = t0 + value.duration;
        assert!(value.settled(end));
        assert_eq!(value.value(end), 0.0);
    }

    #[test]
    fn retargeting_starts_from_the_current_value() {
        let t0 = Instant::now();
        let mut value = Eased::new(0.0, 200);
        value.set(1.0, t0);
        let half = t0 + value.duration / 2;
        let at_half = value.value(half);
        value.set(0.0, half);
        assert!((value.value(half) - at_half).abs() < 1e-6);
        assert!(!value.settled(half));
    }

    #[test]
    fn setting_the_same_target_does_not_restart() {
        let t0 = Instant::now();
        let mut value = Eased::new(1.0, 200);
        value.set(1.0, t0);
        assert!(value.settled(t0));
    }

    #[test]
    fn snap_cancels_motion() {
        let t0 = Instant::now();
        let mut value = Eased::new(0.0, 200);
        value.set(1.0, t0);
        value.snap(0.0);
        assert!(value.settled(t0));
        assert_eq!(value.value(t0), 0.0);
    }
}
