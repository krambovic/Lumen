//! Toasts: the in-app bottom-right stack (port of `qml_app/qml/ToastHost.qml`)
//! and the Windows toast notification bridge (port of `qml_app/toast.py`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use egui::{Color32, Context, Ui, Vec2};

use super::theme::{Theme, semibold};
use super::widgets::{ButtonKind, FluentButton};

// ── Windows toast (toast.py) ─────────────────────────────────────────────

pub const AUMID: &str = "Lumen.Lumen";
const SM_SHUTTINGDOWN: u32 = 0x2000;

static TOASTS_ENABLED: AtomicBool = AtomicBool::new(true);

/// `set_toasts_enabled(enabled)`.
pub fn set_toasts_enabled(enabled: bool) {
    TOASTS_ENABLED.store(enabled, Ordering::SeqCst);
}

fn toasts_enabled() -> bool {
    TOASTS_ENABLED.load(Ordering::SeqCst)
}

/// `_is_windows_shutting_down()` via `GetSystemMetrics(SM_SHUTTINGDOWN)`.
fn is_windows_shutting_down() -> bool {
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SHUTTINGDOWN};
        unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn ps_quote(text: &str) -> String {
    text.replace('\'', "''")
}

/// `show_toast(title, message, aumid)` — raise a modern Windows toast through
/// the PowerShell/WinRT bridge. Returns True if the launch was dispatched.
pub fn show_toast(title: &str, message: &str, aumid: &str) -> bool {
    if cfg!(not(windows)) || !toasts_enabled() || is_windows_shutting_down() {
        return false;
    }
    let xml = format!(
        "<toast activationType='protocol' launch='lumen:show'>\
<visual><binding template='ToastGeneric'>\
<text>{}</text>\
<text>{}</text>\
</binding></visual></toast>",
        xml_escape(title),
        xml_escape(message)
    );
    let script_lines = [
        "$ErrorActionPreference='Stop'".to_string(),
        "[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]".to_string(),
        "[void][Windows.UI.Notifications.ToastNotification,Windows.UI.Notifications,ContentType=WindowsRuntime]".to_string(),
        "[void][Windows.Data.Xml.Dom.XmlDocument,Windows.Data.Xml.Dom,ContentType=WindowsRuntime]".to_string(),
        "$doc=New-Object Windows.Data.Xml.Dom.XmlDocument".to_string(),
        format!("$doc.LoadXml('{}')", ps_quote(&xml)),
        "$toast=New-Object Windows.UI.Notifications.ToastNotification -ArgumentList $doc".to_string(),
        format!(
            "[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{}').Show($toast)",
            ps_quote(aumid)
        ),
    ];
    let script = script_lines.join("\n");
    // Python: base64.b64encode(script.encode("utf-16-le")).decode("ascii")
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let encoded = base64_encode_std(&utf16);
    spawn_powershell_toast(&encoded)
}

fn spawn_powershell_toast(encoded: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let child = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                encoded,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn();
        child.is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = encoded;
        false
    }
}

/// std base64 has no std API; mirror `base64.b64encode(...).decode("ascii")`.
fn base64_encode_std(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

#[cfg(test)]
mod windows_toast_tests {
    use super::*;

    #[test]
    fn xml_escape_matches_python() {
        assert_eq!(xml_escape("a&<b>"), "a&amp;&lt;b&gt;");
    }

    #[test]
    fn ps_quote_doubles_single_quotes() {
        assert_eq!(ps_quote("it's"), "it''s");
    }

    #[test]
    fn toasts_are_gated_by_the_shutdown_flag() {
        set_toasts_enabled(false);
        assert_eq!(
            show_toast("Lumen", "\u{0422}\u{0435}\u{0441}\u{0442}", AUMID),
            false
        );
        set_toasts_enabled(true);
    }

    #[test]
    fn base64_encoding_is_standard() {
        assert_eq!(base64_encode_std(b"hello"), "aGVsbG8=");
    }
}

// ── In-app toast stack (ToastHost.qml) ───────────────────────────────────

const TOAST_LIFETIME: Duration = Duration::from_millis(3200);
const TOAST_FADE: Duration = Duration::from_millis(220);
const TOAST_APPEAR: Duration = Duration::from_millis(160);

/// One entry of the ToastHost ListModel.
#[derive(Clone, Debug)]
pub struct ToastEntry {
    pub message: String,
    /// "info" | "success" | "warning" | "error"
    pub kind: String,
    pub action_id: String,
    pub action_label: String,
    pub born: Instant,
    dismissed: Option<Instant>,
}

impl ToastEntry {
    pub fn new(message: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: kind.into(),
            action_id: String::new(),
            action_label: String::new(),
            born: Instant::now(),
            dismissed: None,
        }
    }

    fn fade_start(&self) -> Instant {
        self.dismissed.unwrap_or(self.born + TOAST_LIFETIME)
    }

    pub fn with_action(
        mut self,
        action_id: impl Into<String>,
        action_label: impl Into<String>,
    ) -> Self {
        self.action_id = action_id.into();
        self.action_label = action_label.into();
        self
    }
}

/// `ToastHost {}` — anchored bottom-right stack of transient cards.
#[derive(Default)]
pub struct ToastHost {
    entries: Vec<ToastEntry>,
}

impl ToastHost {
    /// `host.show(message, kind, actionId, actionLabel)`.
    pub fn show(
        &mut self,
        message: impl Into<String>,
        kind: impl Into<String>,
        action_id: impl Into<String>,
        action_label: impl Into<String>,
    ) {
        let message = message.into();
        if message.is_empty() {
            return;
        }
        self.entries
            .push(ToastEntry::new(message, kind).with_action(action_id, action_label));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `host.kindColor(kind)`.
    fn kind_color(&self, theme: &Theme, kind: &str) -> Color32 {
        match kind {
            "error" => theme.danger,
            "warning" => theme.warning,
            "success" => theme.success,
            _ => theme.accent,
        }
    }

    /// Render the stack; returns the pressed action id, if any, so the shell
    /// can call `App.runToastAction(action_id)`.
    pub fn render(&mut self, ctx: &Context, theme: &Theme) -> Option<String> {
        let now = Instant::now();
        let before = self.entries.len();
        self.entries
            .retain(|entry| now < entry.fade_start() + TOAST_FADE);
        if self.entries.len() != before {
            ctx.request_repaint();
        }
        if self.entries.is_empty() {
            return None;
        }

        let mut animating = false;
        let mut dismiss = None;
        let mut pressed_action: Option<String> = None;

        // Laid out by hand from the bottom-right corner. Each card is as wide
        // as its content up to 420 px (ToastHost.qml); an auto-sized `Area`
        // kept the widest size it had ever seen.
        let screen = ctx.viewport_rect();
        let mut painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("lumen-toast-host"),
        ));
        let font = egui::FontId::proportional(theme.font_normal as f32);
        let mut bottom = screen.bottom() - 18.0;
        for (index, entry) in self.entries.iter().enumerate().rev() {
            let elapsed = now.duration_since(entry.born);
            let fade_start = entry.fade_start();
            let alpha = if now >= fade_start {
                1.0 - now.duration_since(fade_start).as_secs_f32() / TOAST_FADE.as_secs_f32()
            } else {
                ctx.request_repaint_after(fade_start - now);
                (elapsed.as_secs_f32() / TOAST_APPEAR.as_secs_f32()).min(1.0)
            };
            animating |= alpha < 1.0 || now >= fade_start;
            // Color32 channels are premultiplied. Apply opacity to the whole
            // painter to avoid darkening translucent strokes a second time.
            painter.set_opacity(alpha);
            let has_action = !entry.action_id.is_empty();
            let button_size = if has_action {
                let label = painter.layout_no_wrap(
                    entry.action_label.clone(),
                    semibold(font.size),
                    theme.accent_text,
                );
                Vec2::new(label.size().x + 28.0, theme.control_height as f32)
            } else {
                Vec2::ZERO
            };
            // 14 px side padding, the 4 px kind bar and 10 px row spacing.
            let reserved = 4.0 + 10.0 + if has_action { button_size.x + 10.0 } else { 0.0 };
            let max_width = 420.0_f32.min(screen.width() - 36.0);
            let text_width = (max_width - 28.0 - reserved).max(40.0);
            // QML sizes the card from the implicit (unwrapped) text width.
            // RowLayout keeps the bar at the initial label height after wrapping.
            let message = lumen_core::i18n::tr(&entry.message, &[]);
            let natural = painter.layout_no_wrap(message.clone(), font.clone(), theme.text);
            let bar_height = natural.size().y;
            let width = natural.size().x.ceil().min(text_width);
            let galley = if natural.size().x > text_width {
                painter.layout(message, font.clone(), theme.text, text_width)
            } else {
                natural
            };
            let row_height = galley.size().y.max(button_size.y);
            let size = Vec2::new(width + reserved + 28.0, row_height + 20.0);
            let rect = egui::Rect::from_min_size(
                egui::pos2(screen.right() - 18.0 - size.x, bottom - size.y),
                size,
            );
            bottom = rect.top() - 8.0;

            painter.rect(
                rect,
                theme.radius as f32,
                theme.flyout,
                egui::Stroke::new(1.0, theme.flyout_border),
                egui::StrokeKind::Inside,
            );
            let bar = egui::Rect::from_center_size(
                egui::pos2(rect.left() + 16.0, rect.center().y),
                Vec2::new(4.0, bar_height),
            );
            painter.rect_filled(bar, 2.0, self.kind_color(theme, &entry.kind));
            let text_pos = egui::pos2(
                rect.left() + 28.0,
                rect.center().y - galley.size().y / 2.0,
            );
            painter.galley(text_pos, galley, theme.text);

            if has_action {
                let button_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        rect.right() - 14.0 - button_size.x,
                        rect.center().y - button_size.y / 2.0,
                    ),
                    button_size,
                );
                // Above the painted cards, which share the foreground order.
                egui::Area::new(egui::Id::unique(("lumen-toast-action", entry.born, index)))
                    .order(egui::Order::Tooltip)
                    .fade_in(false)
                    .default_size(button_size)
                    .fixed_pos(button_rect.min)
                    .show(ctx, |ui: &mut Ui| {
                        ui.set_opacity(alpha);
                        let button = FluentButton::new(ButtonKind::Accent, "", &entry.action_label)
                            .width(button_size.x)
                            .show(ui, theme);
                        if button.clicked() && now < fade_start {
                            pressed_action = Some(entry.action_id.clone());
                            dismiss = Some(index);
                        }
                    });
            }
        }
        if let Some(index) = dismiss {
            self.entries[index].dismissed = Some(now);
            animating = true;
        }
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        pressed_action
    }

    /// Remove every entry (used when quitting, like `set_toasts_enabled(False)`).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod host_tests {
    use super::*;

    #[test]
    fn show_skips_empty_messages_like_the_qml_host() {
        let mut host = ToastHost::default();
        host.show("", "error", "", "");
        assert!(host.is_empty());
        host.show(
            "\u{0433}\u{043E}\u{0442}\u{043E}\u{0432}\u{043E}",
            "success",
            "",
            "",
        );
        assert_eq!(host.len(), 1);
    }

    #[test]
    fn entries_expire_after_the_qml_timers() {
        let mut host = ToastHost::default();
        host.show("msg", "info", "", "");
        // Simulate an old toast by rewinding the birth instant.
        let entry = &mut host.entries[0];
        entry.born = Instant::now() - TOAST_LIFETIME - TOAST_FADE - Duration::from_millis(1);
        let now = Instant::now();
        let before = host.len();
        host.entries
            .retain(|entry| now < entry.fade_start() + TOAST_FADE);
        assert_eq!(host.len(), before - 1);
    }

    #[test]
    fn wrapped_toast_keeps_implicit_width_and_translucent_border() {
        let ctx = Context::default();
        let theme = Theme::resolve(&Default::default());
        let mut host = ToastHost::default();
        super::super::theme::apply_fonts(&ctx, &theme);
        host.show(
            "The quick brown fox jumps over the lazy dog and something ends on the second line.",
            "info", "", "",
        );
        host.entries[0].born = Instant::now() - Duration::from_secs(1);
        let mut output = ctx.run_pass(Default::default(), |ctx| {
            host.render(ctx, &theme);
        });
        output.textures_delta.clear();
        let rects: Vec<_> = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) => Some(r),
            _ => None,
        }).collect();
        let card = rects.iter().find(|r| r.rect.width() == 420.0).unwrap();
        let bar = rects.iter().find(|r| r.rect.width() == 4.0).unwrap();
        // Two lines plus the QML top and bottom padding. Allow different
        // font metrics on systems without Segoe UI.
        assert_eq!(card.rect.height(), bar.rect.height() * 2.0 + 20.0);
        assert_eq!(card.stroke.color, theme.flyout_border);
        assert_eq!(bar.rect.center().y, card.rect.center().y);
    }

    #[test]
    fn kind_colors_match_the_qml_kind_color() {
        let theme = Theme::resolve(&Default::default());
        let mut host = ToastHost::default();
        assert_eq!(host.kind_color(&theme, "error"), theme.danger);
        assert_eq!(host.kind_color(&theme, "warning"), theme.warning);
        assert_eq!(host.kind_color(&theme, "success"), theme.success);
        assert_eq!(host.kind_color(&theme, "info"), theme.accent);
        assert_eq!(host.kind_color(&theme, "unknown"), theme.accent);
    }
}
