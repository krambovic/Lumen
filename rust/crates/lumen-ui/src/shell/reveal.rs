//! Window reveal (port of `qml_app/window_reveal.py`).
//!
//! Avoid exposing the native window surface before the first frame painted.
//! The Qt window calls become a [`RevealSink`] the shell maps onto eframe
//! viewport commands.

use std::time::Duration;

/// Keep the hidden first frame at the initial pose. A tray launch can
/// spend hours there, so only start the clock once the window is visible.
#[derive(Default)]
pub(super) struct StartupReveal {
    started_at: Option<f64>,
    level: f32,
}

impl StartupReveal {
    const SECONDS: f64 = 0.260;

    pub fn shown(&self) -> bool {
        self.started_at.is_some()
    }

    pub fn finished(&self) -> bool {
        self.shown() && self.level >= 1.0
    }

    /// Returns true only while a visible window needs another animation frame.
    pub fn advance(&mut self, now: f64, visible: bool, animated: bool) -> bool {
        if visible {
            self.started_at.get_or_insert(now);
        }
        if !animated {
            self.level = 1.0;
        } else if let Some(start) = self.started_at {
            let progress = ((now - start) / Self::SECONDS) as f32;
            self.level = self.level.max(super::motion::ease_out_cubic(progress));
        }
        visible && self.level < 1.0
    }

    pub fn opacity(&self) -> f32 {
        0.16 + 0.84 * self.level
    }

    pub fn scale(&self) -> f32 {
        0.985 + 0.015 * self.level
    }
}

/// What `WindowReveal` used to do to the QQuickWindow.
pub trait RevealSink {
    /// `window.setOpacity(value)`; 1.0 means fully revealed.
    fn set_opacity(&mut self, value: f64);
    /// `window.setVisible(value)`.
    fn set_visible(&mut self, value: bool);
    /// `window.show(); window.raise_(); window.requestActivate()`.
    fn show_raise_activate(&mut self);
}

/// Ported 1:1 from `WindowReveal`; the tests in
/// `windows/tests/test_window_reveal.py` assert the exact call order.
pub struct WindowReveal {
    pending: bool,
    frame_seen: bool,
}

impl Default for WindowReveal {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowReveal {
    pub fn new() -> Self {
        Self {
            pending: false,
            frame_seen: false,
        }
    }

    /// `request(*, activate=False)`.
    pub fn request(&mut self, sink: &mut dyn RevealSink, activate: bool) {
        self.pending = true;
        sink.set_opacity(0.0);
        if activate {
            sink.show_raise_activate();
        } else {
            sink.set_visible(true);
        }
        if self.frame_seen {
            self.frame_swapped(sink);
        }
    }

    /// `frame_swapped()`. `schedule` receives the finish callback, mirroring
    /// the Python `schedule` argument (`QTimer.singleShot(0, callback)`).
    pub fn frame_swapped(&mut self, sink: &mut dyn RevealSink) {
        self.frame_seen = true;
        if !self.pending {
            return;
        }
        self.pending = false;
        self.finish(sink);
    }

    /// `reveal_if_pending()` — fallback for render backends that do not emit
    /// frameSwapped.
    pub fn reveal_if_pending(&mut self, sink: &mut dyn RevealSink) {
        if self.pending {
            self.frame_swapped(sink);
        }
    }

    fn finish(&mut self, sink: &mut dyn RevealSink) {
        sink.set_opacity(1.0);
    }
}

/// The eframe sink: egui windows do not support a native opacity ramp, so
/// `set_opacity(0.0)` defers showing the viewport and `set_opacity(1.0)`
/// shows it. `show_raise_activate` focuses the window on reveal.
#[derive(Default)]
pub struct EframeRevealSink {
    /// The viewport must stay hidden until the reveal completes.
    pub hide_until_revealed: bool,
    pub commands: Vec<RevealCommand>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevealCommand {
    Hide,
    Show,
    Focus,
}

impl EframeRevealSink {
    /// Apply the collected commands; the shell forwards them as
    /// `ViewportCommand`s after the frame.
    pub fn drain(&mut self) -> Vec<RevealCommand> {
        std::mem::take(&mut self.commands)
    }

    /// Collapse one frame's commands to the final visibility and focus flag.
    /// A reveal emits Hide (opacity 0) followed immediately by Show (frame
    /// already swapped); forwarding both would flash an already visible
    /// window for a frame.
    pub fn drain_visibility(&mut self) -> (Option<bool>, bool) {
        let mut visible = None;
        let mut focus = false;
        for command in self.drain() {
            match command {
                RevealCommand::Hide => visible = Some(false),
                RevealCommand::Show => visible = Some(true),
                RevealCommand::Focus => focus = true,
            }
        }
        (visible, focus)
    }
}

impl RevealSink for EframeRevealSink {
    fn set_opacity(&mut self, value: f64) {
        if value < 1.0 {
            self.hide_until_revealed = true;
            self.commands.push(RevealCommand::Hide);
        } else {
            self.hide_until_revealed = false;
            self.commands.push(RevealCommand::Show);
        }
    }

    fn set_visible(&mut self, value: bool) {
        if value {
            self.commands.push(RevealCommand::Show);
        } else {
            self.commands.push(RevealCommand::Hide);
        }
    }

    fn show_raise_activate(&mut self) {
        self.commands.push(RevealCommand::Show);
        self.commands.push(RevealCommand::Focus);
    }
}

/// `QTimer.singleShot(0, reveal.reveal_if_pending)` from `main_qml.py` —
/// the shell schedules this fallback 500 ms after a reveal request.
pub const REVEAL_FALLBACK_DELAY: Duration = Duration::from_millis(500);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_waits_for_visibility_and_never_replays() {
        let mut reveal = StartupReveal::default();
        assert!(!reveal.advance(10.0, false, true));
        assert!(!reveal.shown());
        let initial = (reveal.opacity(), reveal.scale());
        assert!(reveal.advance(500.0, true, true));
        assert_eq!((reveal.opacity(), reveal.scale()), initial);
        assert!(reveal.advance(500.1, true, true));
        assert!(reveal.opacity() > initial.0 && reveal.opacity() < 1.0);
        assert!(reveal.scale() > initial.1 && reveal.scale() < 1.0);
        assert!(!reveal.advance(500.26, true, true));
        assert!(!reveal.advance(501.0, false, true));
        assert!(!reveal.advance(502.0, true, true));
        assert_eq!((reveal.opacity(), reveal.scale()), (1.0, 1.0));
    }

    #[test]
    fn disabling_motion_finishes_startup_immediately() {
        let mut reveal = StartupReveal::default();
        assert!(!reveal.advance(0.0, false, false));
        assert!(!reveal.shown());
        assert_eq!((reveal.opacity(), reveal.scale()), (1.0, 1.0));
        assert!(!reveal.advance(1.0, true, false));
        assert!(reveal.shown());
        assert!(!reveal.advance(1.01, true, true));
    }

    /// The `_Window` double from test_window_reveal.py.
    #[derive(Default)]
    struct RecordingSink {
        calls: Vec<(String, f64)>,
    }

    impl RecordingSink {
        fn set_visible_call(&mut self, value: bool) {
            self.calls
                .push(("setVisible".into(), if value { 1.0 } else { 0.0 }));
        }
    }

    impl RevealSink for RecordingSink {
        fn set_opacity(&mut self, value: f64) {
            self.calls.push(("setOpacity".into(), value));
        }
        fn set_visible(&mut self, value: bool) {
            self.set_visible_call(value);
        }
        fn show_raise_activate(&mut self) {
            self.set_visible_call(true);
        }
    }

    /// test_window_reveal.test_reveal_waits_for_a_presented_frame_before_becoming_opaque
    #[test]
    fn reveal_waits_for_a_presented_frame_before_becoming_opaque() {
        let mut sink = RecordingSink::default();
        let mut reveal = WindowReveal::new();

        reveal.request(&mut sink, false);

        assert_eq!(
            sink.calls,
            vec![
                ("setOpacity".to_string(), 0.0),
                ("setVisible".to_string(), 1.0)
            ]
        );

        // frame_swapped finishes the pending reveal (the Python test asserts
        // the scheduled callback applied setOpacity(1.0) as the last call).
        reveal.frame_swapped(&mut sink);
        assert_eq!(sink.calls.last(), Some(&("setOpacity".to_string(), 1.0)));
    }

    #[test]
    fn activate_requests_show_and_focus() {
        let mut sink = RecordingSink::default();
        let mut reveal = WindowReveal::new();
        reveal.request(&mut sink, true);
        assert_eq!(
            sink.calls,
            vec![
                ("setOpacity".to_string(), 0.0),
                ("setVisible".to_string(), 1.0)
            ]
        );
    }

    #[test]
    fn eframe_sink_maps_opacity_to_viewport_visibility() {
        let mut sink = EframeRevealSink::default();
        let mut reveal = WindowReveal::new();
        reveal.request(&mut sink, true);
        assert!(sink.hide_until_revealed);
        assert_eq!(
            sink.drain(),
            vec![
                RevealCommand::Hide,
                RevealCommand::Show,
                RevealCommand::Focus
            ]
        );
        reveal.frame_swapped(&mut sink);
        assert!(!sink.hide_until_revealed);
        assert_eq!(sink.drain(), vec![RevealCommand::Show]);
    }

    #[test]
    fn drained_reveal_collapses_hide_and_show_to_final_visibility() {
        let mut sink = EframeRevealSink::default();
        sink.set_opacity(0.0);
        sink.set_visible(true);
        sink.set_opacity(1.0);
        assert_eq!(sink.drain_visibility(), (Some(true), false));
        assert!(sink.drain().is_empty());

        let mut sink = EframeRevealSink::default();
        sink.set_visible(true);
        sink.set_visible(false);
        assert_eq!(sink.drain_visibility(), (Some(false), false));

        let mut sink = EframeRevealSink::default();
        sink.set_visible(true);
        sink.show_raise_activate();
        assert_eq!(sink.drain_visibility(), (Some(true), true));
    }

    #[test]
    fn frame_before_request_reveals_immediately() {
        let mut sink = RecordingSink::default();
        let mut reveal = WindowReveal::new();
        reveal.frame_swapped(&mut sink);
        reveal.request(&mut sink, false);
        assert_eq!(sink.calls.last(), Some(&("setOpacity".to_string(), 1.0)));
    }
}
