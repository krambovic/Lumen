use egui::{Align, Frame, RichText, Sense, Stroke, TextEdit, Ui, vec2};

use crate::shell::theme::Theme;

pub(super) fn show(
    ui: &mut Ui,
    theme: &Theme,
    query: &mut String,
    placeholder: &str,
    clearable: bool,
) -> (egui::Response, bool) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme.control_height as f32),
        Sense::hover(),
    );
    // The focus state is only known after the edit is placed; reserve the
    // background slot now so the text paints above it.
    let background = ui.painter().add(egui::Shape::Noop);
    let border_slot = ui.painter().add(egui::Shape::Noop);
    crate::shell::widgets::centered_symbol(
        ui.painter(), egui::pos2(rect.left() + 18.0, rect.center().y),
        "\u{e721}", 16.0, theme.text_faint,
    );
    let edit_rect = egui::Rect::from_min_max(
        rect.min + vec2(44.0, 0.0),
        rect.max
            - vec2(
                if !clearable || query.is_empty() {
                    10.0
                } else {
                    32.0
                },
                0.0,
            ),
    );
    let response = ui.place(
        edit_rect,
        TextEdit::singleline(query)
            .frame(Frame::NONE)
            .vertical_align(Align::Center)
            .margin(egui::Margin::ZERO)
            .hint_text(RichText::new(placeholder).color(theme.text_faint)),
    );
    let cleared = clearable && !query.is_empty() && {
        let slot = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 16.0, rect.center().y), vec2(32.0, rect.height()),
        );
        let clear = ui.interact(slot, response.id.with("clear"), Sense::click());
        crate::shell::widgets::centered_symbol(
            ui.painter(), slot.center(), "\u{e711}", 14.0,
            if clear.hovered() { theme.text } else { theme.text_muted },
        );
        clear.clicked()
    };
    if cleared {
        query.clear();
        response.request_focus();
    }
    let border = if response.has_focus() {
        theme.accent
    } else {
        theme.border_solid
    };
    let radius = theme.radius_small as f32;
    ui.painter().set(
        background,
        egui::Shape::rect_filled(rect.shrink(1.0), (radius - 1.0).max(0.0), theme.control_fill),
    );
    ui.painter().set(
        border_slot,
        egui::Shape::rect_stroke(rect, radius, Stroke::new(1.0, border), egui::StrokeKind::Inside),
    );
    (response, cleared)
}
