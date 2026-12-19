//! Server table, inspector, bulk actions and subscription sources.

mod dialogs;
mod source;
mod subscription;

#[allow(unused_imports)]
use crate::shell::widgets::FluentTip;
use std::collections::HashSet;

use egui::{
    Button, Frame, Id, Key, Modal, Modifiers, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui,
};
use egui_extras::{Column, TableBuilder};
use lumen_core::i18n::tr;
use serde_json::{Value, json};

use super::{PageContext, flag, node_editor::NodeEditor, search_field};
use crate::shell::{
    onboarding::{import_clipboard, import_config_file},
    theme::{Theme, semibold},
    win_native,
    widgets::{ButtonKind, FluentButton},
};
use crate::view_models::{AppBridge, app_bridge::UiEvent, node_list_model::NodeListModel};

const COLUMNS: [(&str, &str, &str, f32, f32); 10] = [
    ("name", "name", "Сервер", 200.0, 140.0),
    ("type", "scheme", "Тип", 80.0, 56.0),
    ("transport", "transport", "Транспорт", 92.0, 60.0),
    ("address", "address", "Адрес", 160.0, 110.0),
    ("port", "", "Порт", 60.0, 44.0),
    ("group", "group", "Группа", 120.0, 70.0),
    ("ping", "ping", "Пинг", 76.0, 56.0),
    ("speed", "speed", "Скорость", 100.0, 76.0),
    ("status", "status", "Статус", 64.0, 50.0),
    ("last", "last", "Последнее", 130.0, 70.0),
];

const INSPECTOR_BREAKPOINT: f32 = 1100.0;
const INSPECTOR_WIDTH: f32 = 300.0;
const TABLE_LEFT_PAD: f32 = 12.0;
const TABLE_RIGHT_PAD: f32 = 26.0;
const TABLE_CARD_MARGIN: f32 = 20.0;

#[derive(Clone)]
enum Dialog {
    Group,
    Subscription,
    Info,
    DeleteGroup(String),
    Move(Vec<String>),
}

#[derive(Default)]
pub(super) struct NodesPage {
    editor: NodeEditor,
    query: String,
    picked: HashSet<String>,
    /// Inspector priority: click order for single and Ctrl clicks, or the
    /// row reached by a drag. Shift and Ctrl+A fall back to table order.
    pick_order: Vec<String>,
    anchor: Option<String>,
    drag_start: Option<usize>,
    dialog: Option<Dialog>,
    subscription_url_focus_pending: bool,
    input: String,
    second: String,
    info_id: String,
    inspector_node: bool,
    widths: Option<Vec<f32>>,
    resized_column: Option<usize>,
    resize_origin: Option<(usize, f32, f32)>,
    scroll_row: Option<usize>,
    imported_node: Option<String>,
    imported_group: Option<String>,
    file_error: Option<String>,
}

impl NodesPage {
    pub(super) fn on_event(&mut self, event: &UiEvent) {
        match event {
            UiEvent::NodeImported(id) => self.imported_node = Some(id.clone()),
            UiEvent::SubscriptionImported(group) => self.imported_group = Some(group.clone()),
            _ => {}
        }
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui,
        page: &mut PageContext<'_>,
        qr_dialog_open: bool,
    ) {
        let theme = page.theme;
        let bridge = &mut *page.bridge;
        let subscriptions = bridge.subscriptions();
        if let Some(group) = self.imported_group.take() {
            let id = subscriptions
                .iter()
                .find(|sub| subscription::group(sub) == group)
                .map_or("", |sub| field(sub, "id"));
            self.choose_source(bridge, &group, id);
        }
        if let Some(id) = self.imported_node.take() {
            self.reveal(bridge, &id);
        }
        let selected_sub = subscriptions
            .iter()
            .find(|sub| field(sub, "id") == bridge.selected_subscription_id());
        let show_inspector = ui.available_width() >= INSPECTOR_BREAKPOINT;
        let spacing = theme.spacing as f32;
        Frame::new().inner_margin(spacing).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::Vec2::splat(spacing);
            self.toolbar(ui, theme, bridge, &subscriptions, selected_sub);
            if let Some(error) = &self.file_error {
                ui.colored_label(theme.danger, error);
            }
            self.shortcuts(ui, bridge, qr_dialog_open);
            let height = ui.available_height();
            if show_inspector {
                let left = ui.available_width() - INSPECTOR_WIDTH - spacing;
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(left, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left);
                            self.table(ui, theme, bridge, height);
                        },
                    );
                    ui.allocate_ui_with_layout(
                        egui::vec2(INSPECTOR_WIDTH, height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(INSPECTOR_WIDTH);
                            self.inspector(ui, theme, bridge, selected_sub, height);
                        },
                    );
                });
            } else {
                self.table(ui, theme, bridge, height);
            }
        });
        if let Some(id) = self.editor.render(page.ctx, theme, bridge) {
            self.reveal(bridge, &id);
        }
        if let Some(dialog) = self.dialog.clone() {
            self.render_dialog(page.ctx, theme, bridge, &subscriptions, dialog);
        }
        if bridge.subscription_importing() {
            import_progress_dialog(page.ctx, theme, bridge);
        }
    }

    fn reveal(&mut self, bridge: &mut AppBridge, id: &str) {
        self.query.clear();
        let group = field(&bridge.node_details(id), "group").to_string();
        let source = bridge
            .subscriptions()
            .into_iter()
            .find(|sub| subscription::group(sub) == group);
        self.choose_source(
            bridge,
            &group,
            source.as_ref().map_or("", |sub| field(sub, "id")),
        );
        let index = bridge.node_model.index_of_id(id);
        self.scroll_row = usize::try_from(index).ok();
        self.picked.insert(id.into());
        self.pick_order = vec![id.into()];
        self.anchor = Some(id.into());
        self.inspector_node = true;
    }

    fn choose_source(&mut self, bridge: &mut AppBridge, group: &str, id: &str) {
        self.picked.clear();
        self.anchor = None;
        self.inspector_node = id.is_empty();
        bridge.set_selected_subscription_id(id);
        bridge.set_node_filter(group, &self.query);
    }

    fn sync_source_after_delete(&mut self, bridge: &AppBridge) {
        self.query.clear();
        self.picked.clear();
        self.pick_order.clear();
        self.anchor = None;
        self.inspector_node = bridge.selected_subscription_id().is_empty();
    }

    fn remove_source(&mut self, bridge: &mut AppBridge, sub: &Value) {
        let active = bridge.node_filter_group() == subscription::group(sub);
        bridge.remove_subscription(field(sub, "url"), true);
        if active {
            self.sync_source_after_delete(bridge);
        }
    }

    fn open(&mut self, dialog: Dialog) {
        self.input.clear();
        self.second.clear();
        self.subscription_url_focus_pending = matches!(dialog, Dialog::Subscription | Dialog::Group);
        self.dialog = Some(dialog);
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        bridge: &mut AppBridge,
        subscriptions: &[Value],
        selected_sub: Option<&Value>,
    ) {
        let group = bridge.node_filter_group();
        let available = ui.available_width();
        let source_width = (available * 0.24)
            .clamp(240.0, 340.0)
            .min((available - 238.0).max(100.0));
        toolbar_row(ui, 10.0, |ui| {
            // addMenu (280 px, icons) below the button.
            let add = FluentButton::new(ButtonKind::Accent, "\u{e710}", &tr("Добавить", &[]))
                .width(112.0)
                .show(ui, theme);
            crate::shell::fluent_menu::dropdown(&add, theme, 280.0, |ui| {
                use crate::shell::fluent_menu::{Item, separator};
                if Item::new("\u{e71b}", &tr("Импорт подписки", &[])).show(ui, theme, true) {
                    self.open(Dialog::Subscription);
                }
                if Item::new("\u{e77f}", &tr("Импорт из буфера", &[])).hint("Ctrl+V").show(ui, theme, true) {
                    import_clipboard(bridge);
                }
                if Item::new("\u{e8e5}", &tr("Импорт файла конфигурации", &[])).show(ui, theme, true) {
                    self.file_error = import_config_file(bridge)
                        .err()
                        .map(|error| error.to_string());
                }
                if Item::new("\u{e70f}", &tr("Добавить сервер вручную", &[])).show(ui, theme, true) {
                    self.editor.create(bridge, &group);
                }
                separator(ui, theme);
                if Item::new("\u{e8f4}", &tr("Создать группу", &[])).show(ui, theme, true) {
                    self.open(Dialog::Group);
                }
            });
            self.source_picker(ui, theme, bridge, subscriptions, selected_sub, &group, source_width);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(RichText::new(tr("Серверы", &[])).font(semibold(theme.font_title as f32)));
                if !self.picked.is_empty() && ui.available_width() > 76.0 {
                    ui.label(
                        RichText::new(tr(
                            "Выбрано: {count}",
                            &[("count", &self.picked.len().to_string())],
                        ))
                        .size(theme.font_small as f32)
                        .color(theme.text_muted),
                    );
                }
            });
        });
        let sort_width = (available - 345.0).clamp(100.0, 190.0);
        toolbar_row(ui, 8.0, |ui| {
            // moreMenu (290 px, icons) below the button.
            let more = FluentButton::icon("\u{e712}", "").width(32.0).show(ui, theme);
            crate::shell::fluent_menu::dropdown(&more, theme, 290.0, |ui| {
                use crate::shell::fluent_menu::{Item, separator};
                let has_rows = bridge.node_model.row_count() > 0;
                if Item::new("\u{e8b3}", &tr("Выбрать все", &[]))
                    .hint("Ctrl+A")
                    .enabled(has_rows)
                    .show(ui, theme, true)
                {
                    self.select_all(bridge);
                }
                if Item::new("\u{ec4a}", &tr("Тест скорости всех в списке", &[]))
                    .enabled(has_rows)
                    .show(ui, theme, true)
                {
                    let targets = visible_ids(bridge).into_iter().collect::<HashSet<_>>();
                    if !targets.is_empty() {
                        bridge.speed_test_nodes(Some(&targets));
                    }
                }
                if Item::new("\u{e71a}", &tr("Остановить тест", &[]))
                    .enabled(bridge.tests_running())
                    .show(ui, theme, true)
                {
                    bridge.cancel_tests();
                }
                if Item::new("\u{ede1}", &tr("Экспорт всех (ссылки)", &[])).show(ui, theme, true) {
                    copy(ui, bridge.export_node_links(&[]));
                }
                separator(ui, theme);
                if Item::new("\u{e946}", &tr("Свойства подписки", &[]))
                    .enabled(selected_sub.is_some())
                    .show(ui, theme, true)
                    && let Some(sub) = selected_sub
                {
                    self.open_info(sub);
                }
                if Item::new("\u{e895}", &tr("Обновить все подписки", &[]))
                    .enabled(!subscriptions.is_empty())
                    .show(ui, theme, true)
                {
                    bridge.update_all_subscriptions();
                }
                if Item::new("\u{e74d}", &tr("Удалить подписку (с серверами)", &[]))
                    .danger()
                    .enabled(selected_sub.is_some())
                    .show(ui, theme, true)
                    && let Some(sub) = selected_sub
                {
                    self.remove_source(bridge, sub);
                }
            });
            if FluentButton::new(ButtonKind::Ghost, "\u{e724}", &tr("Пинг", &[]))
                .width(81.0)
                .show(ui, theme)
                .clicked()
            {
                let targets = self.targets(bridge);
                if !targets.is_empty() {
                    bridge.ping_nodes(Some(&targets));
                }
            }
            let key = bridge.node_sort_key();
            let ascending = bridge.node_sort_ascending();
            if FluentButton::icon(if ascending { "\u{e74a}" } else { "\u{e74b}" }, "")
                .show(ui, theme)
                .fluent_tip(tr(
                    if ascending {
                        "По возрастанию"
                    } else {
                        "По убыванию"
                    },
                    &[],
                ))
                .clicked()
            {
                bridge.set_node_sort(&key, !ascending);
            }
            let mut next = None;
            let sorts = std::iter::once(("manual", "Вручную")).chain(
                COLUMNS
                    .iter()
                    .filter(|column| !column.1.is_empty())
                    .map(|column| {
                        (
                            column.1,
                            if column.1 == "name" {
                                "Имя"
                            } else {
                                column.2
                            },
                        )
                    }),
            );
            let options = sorts.collect::<Vec<_>>();
            crate::shell::widgets::fading_combo(ui, |ui| egui::ComboBox::from_id_salt("node-sort-order").icon(crate::shell::widgets::combo_chevron)
                .width(sort_width)
                .height(350.0)
                .selected_text(tr(
                    options
                        .iter()
                        .find(|option| option.0 == key)
                        .map_or("Вручную", |option| option.1),
                    &[],
                ))
                .show_ui(ui, |ui| {
                    for (value, label) in options {
                        if ui.selectable_label(key == value, tr(label, &[])).clicked() {
                            next = Some(value);
                        }
                    }
                }));
            if let Some(key) = next {
                bridge.set_node_sort(key, true);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let (response, _) = search_field::show(
                    ui,
                    theme,
                    &mut self.query,
                    &tr("Поиск серверов…", &[]),
                    false,
                );
                if response.changed() {
                    bridge.set_node_filter(&group, &self.query);
                    self.picked.clear();
                }
            });
        });
    }

    fn shortcuts(&mut self, ui: &mut Ui, bridge: &mut AppBridge, qr_dialog_open: bool) {
        if qr_dialog_open
            || ui.ctx().text_edit_focused()
            || egui::Popup::is_any_open(ui.ctx())
            || self.editor.is_open()
            || self.dialog.is_some()
            || bridge.subscription_importing()
        {
            return;
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::A)) {
            self.select_all(bridge);
        }
        let (copy_requested, paste) = ui.input_mut(clipboard_shortcuts);
        match paste {
            Some(Paste::Text(text)) => bridge.import_clipboard_text(&text),
            Some(Paste::Clipboard) => import_clipboard(bridge),
            None => {}
        }
        if copy_requested && !self.picked.is_empty() {
            let ids: Vec<_> = visible_ids(bridge).into_iter()
                .filter(|id| self.picked.contains(id))
                .collect();
            match ids.as_slice() {
                [] => {}
                [id] => copy(ui, bridge.copy_node_link(id)),
                _ => copy(ui, bridge.export_node_links(&ids)),
            }
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Delete)) {
            self.delete(bridge);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.picked.clear();
            self.anchor = None;
        }
    }

    fn select_all(&mut self, bridge: &AppBridge) {
        self.picked = visible_ids(bridge).into_iter().collect();
        self.pick_order.clear();
    }

    fn targets(&self, bridge: &AppBridge) -> HashSet<String> {
        if self.picked.is_empty() {
            visible_ids(bridge).into_iter().collect()
        } else {
            self.picked.clone()
        }
    }

    fn delete(&mut self, bridge: &mut AppBridge) {
        bridge.delete_nodes(&self.picked.drain().collect::<Vec<_>>());
        self.anchor = None;
    }

    fn table(&mut self, ui: &mut Ui, theme: &Theme, bridge: &mut AppBridge, height: f32) {
        let row_height = if bridge.compact_mode() { 30.0 } else { 34.0 };
        let ids = visible_ids(bridge);
        let sort = bridge.node_sort_key();
        let ascending = bridge.node_sort_ascending();
        let (primary_down, released) =
            ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_released()));
        if !primary_down {
            self.drag_start = None;
        }
        if self.widths.is_none() {
            let layout = bridge.node_table_layout();
            if layout["manual"].as_bool() == Some(true) {
                self.widths = Some(
                    COLUMNS
                        .iter()
                        .map(|column| layout[column.0].as_f64().unwrap_or(column.3 as f64) as f32)
                        .collect(),
                );
            }
        }
        let width = (ui.available_width() - 2.0 * TABLE_CARD_MARGIN).max(0.0);
        let preferred = fit_widths(width, self.widths.as_deref(), self.resized_column);
        let table_width = preferred.iter().sum::<f32>() + TABLE_LEFT_PAD + TABLE_RIGHT_PAD;
        let scroll_height = (height
            - 2.0 * TABLE_CARD_MARGIN
            - 30.0
            - if table_width > width + 1.0 { 12.0 } else { 0.0 })
        .max(0.0);
        let mut sort_clicked = None;
        let mut resized = None;
        Frame::new()
            .fill(theme.card)
            .stroke(Stroke::new(1.0, theme.border_solid))
            .corner_radius(theme.radius as u8)
            .inner_margin(TABLE_CARD_MARGIN - 1.0)
            .show(ui, |ui| {
                ui.set_min_height((height - 2.0 * TABLE_CARD_MARGIN).max(0.0));
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                ui.visuals_mut().selection.bg_fill = theme.accent_soft;
                ScrollArea::horizontal()
                    .id_salt("nodes-columns")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(table_width.max(width));
                        let mut table = TableBuilder::new(ui)
                            .id_salt("nodes-table")
                            .striped(false)
                            .sense(Sense::click_and_drag())
                            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                            .min_scrolled_height(scroll_height)
                            .max_scroll_height(scroll_height)
                            .auto_shrink([false, false]);
                        for (index, width) in preferred.iter().enumerate() {
                            table = table.column(Column::exact(
                                *width + if index == 0 { TABLE_LEFT_PAD } else { 0.0 },
                            ));
                        }
                        if let Some(index) = self.scroll_row.take() {
                            table = table.scroll_to_row(index, Some(egui::Align::Center));
                        }
                        let mut header_cells = [egui::Rect::NOTHING; COLUMNS.len()];
                        let mut hovered_row = None;
                        table
                            .header(30.0, |mut row| {
                                for (index, (_, key, label, _, _)) in
                                    COLUMNS.into_iter().enumerate()
                                {
                                    row.col(|ui| {
                                        header_cells[index] = ui.max_rect();
                                        row_rule(ui, theme);
                                        ui.add_space(if index == 0 {
                                            TABLE_LEFT_PAD + 4.0
                                        } else {
                                            4.0
                                        });
                                        let caption = tr(label, &[]);
                                        if key.is_empty() {
                                            ui.label(
                                                RichText::new(caption)
                                                    .font(semibold(12.0))
                                                    .color(theme.text_faint),
                                            );
                                        } else {
                                            let arrow = if key == sort {
                                                if ascending { " ▲" } else { " ▼" }
                                            } else {
                                                ""
                                            };
                                            if ui
                                                .add(
                                                    Button::new(
                                                        RichText::new(format!("{caption}{arrow}"))
                                                            .font(semibold(12.0))
                                                            .color(theme.text_faint),
                                                    )
                                                    .frame(false)
                                                    .truncate(),
                                                )
                                                .clicked()
                                            {
                                                sort_clicked = Some(key);
                                            }
                                        }
                                    });
                                }
                            })
                            .body(|body| {
                                body.rows(row_height, ids.len(), |mut row| {
                                    let index = row.index();
                                    let id = &ids[index];
                                    row.set_selected(self.picked.contains(id));
                                    for column in 0..COLUMNS.len() {
                                        row.col(|ui| {
                                            row_rule(ui, theme);
                                            if column == 0 && bridge.node_model.selected_at(index) {
                                                let rect = ui.max_rect();
                                                ui.painter().rect_filled(
                                                    egui::Rect::from_min_size(
                                                        rect.min,
                                                        egui::vec2(3.0, rect.height()),
                                                    ),
                                                    0.0,
                                                    theme.accent,
                                                );
                                            }
                                            ui.add_space(if column == 0 {
                                                TABLE_LEFT_PAD + 4.0
                                            } else {
                                                4.0
                                            });
                                            render_cell(
                                                ui,
                                                theme,
                                                &bridge.node_model,
                                                index,
                                                column,
                                            )
                                        });
                                    }
                                    let response = row.response();
                                    if response.double_clicked() {
                                        bridge.select_node(id);
                                    }
                                    if response.clicked() {
                                        let modifiers = response.ctx.input(|i| i.modifiers);
                                        self.pick_row(&ids, index, modifiers);
                                    }
                                    if response.drag_started_by(egui::PointerButton::Primary) {
                                        // onPressed: `selectOnly(row)` sets the anchor.
                                        self.drag_start = Some(index);
                                        self.anchor = Some(id.clone());
                                        self.inspector_node = true;
                                    }
                                    if primary_down && response.contains_pointer() {
                                        hovered_row = Some(index);
                                    }
                                    crate::shell::fluent_menu::context_menu(&response, theme, 290.0, |ui| {
                                        if !self.picked.contains(id) {
                                            self.pick_row(&ids, index, Modifiers::NONE);
                                        }
                                        self.context_menu(ui, theme, bridge, id);
                                    });
                                });
                            });
                        // Resolve after both rows have been visited, including upward drags.
                        if let (Some(start), Some(end)) = (self.drag_start, hovered_row) {
                            self.picked = range(&ids, start, end).iter().cloned().collect();
                            self.pick_order.clear();
                            self.pick_order.push(ids[end].clone());
                        }
                        // Register handles after the table so its cells cannot claim the drag.
                        for (index, rect) in header_cells.into_iter().enumerate() {
                            let grip = egui::Rect::from_min_max(
                                egui::pos2(rect.right() - 5.0, rect.top()),
                                egui::pos2(rect.right() + 4.0, rect.bottom()),
                            );
                            let handle = ui
                                .interact(
                                    grip,
                                    ui.id().with(("column-width", index)),
                                    Sense::drag(),
                                )
                                .on_hover_cursor(egui::CursorIcon::ResizeColumn);
                            if handle.drag_started_by(egui::PointerButton::Primary)
                                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
                            {
                                self.resize_origin = Some((index, preferred[index], origin.x));
                            }
                            if (handle.dragged() || handle.drag_stopped())
                                && let Some((column, width, start_x)) = self.resize_origin
                                && column == index
                                && let Some(pointer) = handle.interact_pointer_pos()
                            {
                                let width =
                                    (width + pointer.x - start_x).clamp(COLUMNS[index].4, 2000.0);
                                resized = Some((index, width));
                            }
                            if handle.hovered() || handle.dragged() {
                                ui.painter().vline(
                                    rect.right(),
                                    rect.y_range(),
                                    Stroke::new(1.0, theme.accent),
                                );
                            }
                        }
                    });
            });
        if let Some(key) = sort_clicked {
            if key == sort && !ascending {
                bridge.set_node_sort("manual", true);
            } else {
                bridge.set_node_sort(key, key != sort);
            }
        }
        if let Some((index, width)) = resized {
            let widths = self.widths.get_or_insert(preferred);
            widths[index] = width;
            self.resized_column = Some(index);
        }
        if released
            && self.resize_origin.take().is_some()
            && let Some(widths) = &self.widths
        {
            let mut layout = serde_json::Map::from_iter([("manual".into(), json!(true))]);
            for (column, value) in COLUMNS.iter().zip(widths) {
                layout.insert(column.0.into(), json!(value.round()));
            }
            bridge.set_node_table_layout(&Value::Object(layout));
        }
    }

    /// First surviving inspector preference, or the topmost selected row.
    fn first_picked(&self, bridge: &AppBridge) -> Option<String> {
        if let Some(id) = self.pick_order.iter().find(|id| self.picked.contains(*id)) {
            return Some(id.clone());
        }
        if self.picked.is_empty() {
            return None;
        }
        visible_ids(bridge)
            .into_iter()
            .find(|id| self.picked.contains(id))
            .or_else(|| self.picked.iter().min().cloned())
    }

    fn pick_row(&mut self, ids: &[String], index: usize, modifiers: Modifiers) {
        let id = &ids[index];
        self.inspector_node = true;
        if modifiers.shift {
            let anchor = self
                .anchor
                .as_ref()
                .and_then(|id| ids.iter().position(|row| row == id))
                .unwrap_or(index);
            self.picked = range(ids, anchor, index).iter().cloned().collect();
            self.pick_order.clear();
        } else {
            if modifiers.ctrl {
                if !self.picked.remove(id) {
                    self.picked.insert(id.clone());
                    self.pick_order.push(id.clone());
                }
            } else {
                self.picked = HashSet::from([id.clone()]);
                self.pick_order = vec![id.clone()];
            }
            self.anchor = Some(id.clone());
        }
    }

    /// `ctxMenu` in `NodesPage.qml` (290 px, icons): every server action.
    fn context_menu(&mut self, ui: &mut Ui, theme: &Theme, bridge: &mut AppBridge, id: &str) {
        use crate::shell::fluent_menu::{Item, separator, submenu};
        let single = self.picked.len() == 1;
        let count = self.picked.len().to_string();
        let counted = |text: &str| tr(text, &[("count", &count)]);
        if Item::new("\u{e768}", &tr("Установить как активный", &[])).enabled(single).show(ui, theme, true) {
            bridge.select_node(id);
        }
        separator(ui, theme);
        let ping_title = if self.picked.len() > 1 {
            counted("Пинг — способ из настроек ({count})")
        } else {
            tr("Пинг", &[])
        };
        let picked = self.picked.clone();
        // Click = ping with the method from settings; hover opens the others.
        if submenu(ui, theme, true, "\u{e724}", &ping_title, 260.0, true, |ui| {
            if Item::new("\u{e713}", &tr("Способ из настроек", &[])).show(ui, theme, true) {
                bridge.ping_nodes(Some(&picked));
            }
            separator(ui, theme);
            if Item::new("\u{e968}", &tr("Тест TCP ping", &[])).show(ui, theme, true) {
                bridge.tcping_nodes(Some(&picked));
            }
            if Item::new("\u{e774}", &tr("Тест HTTP GET", &[])).show(ui, theme, true) {
                bridge.http_get_nodes(Some(&picked));
            }
            if Item::new("\u{e968}", &tr("Тест ICMP", &[])).show(ui, theme, true) {
                bridge.icmp_nodes(Some(&picked));
            }
        }) {
            bridge.ping_nodes(Some(&self.picked));
        }
        if Item::new("\u{ec4a}", &counted("Тест скорости загрузки ({count})")).show(ui, theme, true) {
            bridge.speed_test_nodes(Some(&self.picked));
        }
        if Item::new("\u{e71a}", &tr("Остановить тест", &[]))
            .enabled(bridge.tests_running())
            .show(ui, theme, true)
        {
            bridge.cancel_tests();
        }
        separator(ui, theme);
        if Item::new("\u{e70f}", &tr("Редактировать", &[])).enabled(single).show(ui, theme, true) {
            self.editor.edit(bridge, id);
        }
        let move_label = if self.picked.len() > 1 {
            counted("Переместить ({count})")
        } else {
            tr("Переместить", &[])
        };
        if Item::new("\u{e762}", &move_label).enabled(!self.picked.is_empty()).show(ui, theme, true) {
            self.open(Dialog::Move(self.picked.iter().cloned().collect()));
        }
        if Item::new("\u{e8c8}", &tr("Копировать ссылку", &[]))
            .hint("Ctrl+C")
            .enabled(single)
            .show(ui, theme, true)
        {
            copy(ui, bridge.copy_node_link(id));
        }
        submenu(ui, theme, true, "\u{ede1}", &tr("Экспорт", &[]), 270.0, false, |ui| {
            if Item::new("\u{e71b}", &counted("Экспорт выбранных — ссылки ({count})")).show(ui, theme, true) {
                copy(ui, bridge.export_node_links(&picked.iter().cloned().collect::<Vec<_>>()));
            }
            if Item::new("\u{ed14}", &tr("Экспорт в QR-код", &[])).enabled(single).show(ui, theme, true) {
                bridge.show_node_qr(id);
            }
            separator(ui, theme);
            for (glyph, label, runtime) in [
                ("\u{e943}", "Экспорт outbound JSON", false),
                ("\u{e792}", "Экспорт runtime JSON", true),
            ] {
                if Item::new(glyph, &tr(label, &[])).enabled(single).show(ui, theme, true) {
                    export_json(ui, bridge, id, runtime);
                }
            }
        });
        separator(ui, theme);
        for (glyph, label, direction) in [
            ("\u{e70e}", "В начало списка", "top"),
            ("\u{e70d}", "В конец списка", "bottom"),
        ] {
            if Item::new(glyph, &tr(label, &[])).enabled(single).show(ui, theme, true) {
                bridge.reorder_node(id, direction);
            }
        }
        if Item::new("\u{e8b3}", &tr("Выбрать все", &[])).hint("Ctrl+A").show(ui, theme, true) {
            self.select_all(bridge);
        }
        separator(ui, theme);
        if Item::new("\u{e74d}", &counted("Удалить ({count})"))
            .hint("Del")
            .danger()
            .enabled(!self.picked.is_empty())
            .show(ui, theme, true)
        {
            self.delete(bridge);
        }
    }

    fn inspector(
        &mut self,
        ui: &mut Ui,
        theme: &Theme,
        bridge: &mut AppBridge,
        sub: Option<&Value>,
        height: f32,
    ) {
        let selected_sub = sub.filter(|_| !self.inspector_node);
        // `inspectedNodeId`: the first selected server, else the active one.
        let id = self
            .first_picked(bridge)
            .unwrap_or_else(|| bridge.selected_node_id().to_owned());
        let details = bridge.node_details(&id);
        let has_node = details.get("id").is_some();
        Frame::new()
            .fill(theme.card)
            .stroke(Stroke::new(1.0, theme.border_solid))
            .corner_radius(theme.radius as u8)
            .show(ui, |ui| {
                ui.set_min_size(egui::vec2(INSPECTOR_WIDTH - 2.0, (height - 2.0).max(0.0)));
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                if sub.is_some() {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.add_space(10.0);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (node, label) in [(false, "Подписка"), (true, "Сервер")] {
                            if inspector_tab(ui, theme, &tr(label, &[]), node == self.inspector_node) {
                                self.inspector_node = node;
                            }
                        }
                    });
                    inspector_rule(ui, theme);
                }
                let footer_height = if selected_sub.is_some() {
                    55.0
                } else if has_node {
                    93.0
                } else {
                    0.0
                };
                let body_height =
                    (height - footer_height - if sub.is_some() { 41.0 } else { 2.0 }).max(0.0);
                ScrollArea::vertical()
                    .id_salt("nodes-inspector")
                    .max_width(INSPECTOR_WIDTH - 2.0)
                    .max_height(body_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new().inner_margin(14).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 12.0;
                            if let Some(sub) = selected_sub {
                                subscription::inspector(ui, theme, sub);
                            } else {
                                server_inspector(ui, theme, &details, has_node);
                            }
                        });
                    });
                if footer_height > 0.0 {
                    inspector_rule(ui, theme);
                    Frame::new().inner_margin(11).show(ui, |ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                        ui.spacing_mut().button_padding.x = 7.0;
                        ui.spacing_mut().button_padding.y = 0.0;
                        if let Some(sub) = selected_sub {
                            let url = field(sub, "url");
                            let can_copy = sub["presentation"]["hideUrl"].as_bool() != Some(true);
                            ui.horizontal(|ui| {
                                let update_width = (ui.available_width()
                                    - if can_copy { 114.0 } else { 76.0 })
                                .max(32.0);
                                if FluentButton::new(ButtonKind::Ghost, "\u{e72c}", &tr("Обновить", &[]))
                                    .width(update_width)
                                    .show(ui, theme)
                                    .clicked()
                                {
                                    bridge.update_subscription(url);
                                }
                                if icon_button(ui, theme, "", "Свойства подписки") {
                                    self.open_info(sub);
                                }
                                if can_copy && icon_button(ui, theme, "", "Копировать ссылку")
                                {
                                    copy(ui, bridge.copy_text(url));
                                }
                                if FluentButton::new(ButtonKind::Danger, "\u{e74d}", "")
                                    .width(32.0)
                                    .show(ui, theme)
                                    .fluent_tip(tr("Удалить подписку (с серверами)", &[]))
                                    .clicked()
                                {
                                    self.remove_source(bridge, sub);
                                }
                            });
                        } else if has_node {
                            if FluentButton::new(
                                ButtonKind::Accent, "\u{e768}", &tr("Установить как активный", &[]),
                            ).width(ui.available_width()).show(ui, theme).clicked() {
                                bridge.select_node(&id);
                            }
                            ui.horizontal(|ui| {
                                let edit_width = (ui.available_width() - 114.0).max(32.0);
                                if FluentButton::new(ButtonKind::Ghost, "\u{e70f}", &tr("Редактировать", &[]))
                                    .width(edit_width)
                                    .show(ui, theme)
                                    .clicked()
                                {
                                    self.editor.edit(bridge, &id);
                                }
                                if icon_button(ui, theme, "", "Пинг") {
                                    bridge.ping_nodes(Some(&HashSet::from([id.clone()])));
                                }
                                if icon_button(ui, theme, "", "Копировать ссылку") {
                                    copy(ui, bridge.copy_node_link(&id));
                                }
                                if icon_button(ui, theme, "", "Экспорт в QR-код") {
                                    bridge.show_node_qr(&id);
                                }
                            });
                        }
                    });
                }
            });
    }

    fn open_info(&mut self, sub: &Value) {
        self.info_id = field(sub, "id").into();
        self.open(Dialog::Info);
    }

    fn render_dialog(
        &mut self,
        ctx: &egui::Context,
        theme: &Theme,
        bridge: &mut AppBridge,
        subs: &[Value],
        dialog: Dialog,
    ) {
        let open = match &dialog {
            Dialog::Group => self.group_dialog(ctx, theme, bridge),
            Dialog::Info => self.info_dialog(ctx, theme, bridge, subs),
            Dialog::DeleteGroup(group) => self.delete_group_dialog(ctx, theme, bridge, &group.clone()),
            Dialog::Move(ids) => self.move_dialog(ctx, theme, bridge, subs, &ids.clone()),
            Dialog::Subscription => {
                self.subscription_dialog(ctx, theme, bridge);
                return;
            }
        };
        if !open {
            self.dialog = None;
        }
    }

    /// `subDialog`: the subscription import dialog (480 px, padding 18).
    fn subscription_dialog(&mut self, ctx: &egui::Context, theme: &Theme, bridge: &mut AppBridge) {
        let modal = Modal::new(Id::unique("nodes-dialog"))
            .backdrop_color(egui::Color32::from_black_alpha(115))
            .frame(
                Frame::new()
                    .fill(theme.flyout)
                    .stroke(Stroke::new(1.0, theme.flyout_border))
                    .corner_radius(10.0)
                    .inner_margin(18.0),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.set_width((480.0_f32 - 36.0).min((ctx.content_rect().width() - 48.0).max(0.0)));
                ui.label(
                    RichText::new(tr("Импорт подписки", &[]))
                        .size(theme.font_title as f32)
                        .family(crate::shell::theme::semibold_family()),
                );
                let reset_import_fields = self.subscription_url_focus_pending;
                ui.label(
                    RichText::new(tr(
                        "Вставьте ссылку на подписку. Серверы автоматически попадут в новую группу.",
                        &[],
                    ))
                    .color(theme.text_muted),
                );
                ui.add_space(2.0);
                ui.label(RichText::new(tr("URL подписки", &[])).color(theme.text_muted));
                let url = super::text_edit_menu::show(
                    ui,
                    TextEdit::singleline(&mut self.input)
                        .desired_width(f32::INFINITY)
                        .min_size(egui::vec2(0.0, theme.control_height as f32))
                        .hint_text("https://…"),
                    "subscription-url-field",
                    true,
                    reset_import_fields,
                );
                if self.subscription_url_focus_pending {
                    url.request_focus();
                    self.subscription_url_focus_pending = false;
                }
                ui.label(RichText::new(tr("Имя группы (необязательно)", &[])).color(theme.text_muted));
                super::text_edit_menu::show(
                    ui,
                    TextEdit::singleline(&mut self.second)
                        .desired_width(f32::INFINITY)
                        .min_size(egui::vec2(0.0, theme.control_height as f32))
                        .hint_text(tr("Пусто — имя будет создано автоматически", &[])),
                    "subscription-name-field",
                    true,
                    reset_import_fields,
                );
                let valid = !self.input.trim().is_empty();
                ui.add_space(6.0);
                let mut cancel = false;
                let mut apply = false;
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), theme.control_height as f32),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        apply = FluentButton::new(ButtonKind::Accent, "", &tr("Импортировать", &[]))
                            .enabled(valid)
                            .show(ui, theme)
                            .clicked();
                        cancel = FluentButton::new(ButtonKind::Ghost, "", &tr("Отмена", &[]))
                            .show(ui, theme)
                            .clicked();
                    },
                );
                (cancel, apply)
            });
        let (cancel, apply) = modal.inner;
        if apply {
            bridge.import_subscription(self.input.trim(), self.second.trim());
        }
        if cancel || apply || modal.should_close() {
            self.dialog = None;
        }
    }
}

fn fit_widths(available: f32, manual: Option<&[f32]>, resized: Option<usize>) -> Vec<f32> {
    let content = (available - TABLE_LEFT_PAD - TABLE_RIGHT_PAD).floor();
    if let Some(manual) = manual {
        let mut widths = manual.to_vec();
        let extra = content - widths.iter().sum::<f32>();
        if extra >= 0.0 {
            *widths.last_mut().expect("last table column") += extra;
        } else {
            shrink_widths(&mut widths, -extra, 0, resized);
        }
        return widths;
    }
    let mut widths = COLUMNS.map(|column| column.3);
    let extra = content - widths.iter().sum::<f32>();
    if extra >= 0.0 {
        widths[0] += extra;
        return widths.to_vec();
    }
    let cut = (-extra).min(widths[0] - COLUMNS[0].4);
    widths[0] -= cut;
    shrink_widths(&mut widths, -extra - cut, 1, None);
    widths.to_vec()
}

fn shrink_widths(widths: &mut [f32], deficit: f32, start: usize, keep: Option<usize>) {
    let slack = |index: usize, width: f32| {
        if Some(index) == keep {
            0.0
        } else {
            (width - COLUMNS[index].4).max(0.0)
        }
    };
    let room = widths
        .iter()
        .enumerate()
        .skip(start)
        .map(|(index, &width)| slack(index, width))
        .sum::<f32>();
    if room > 0.0 {
        let fraction = (deficit / room).min(1.0);
        for (index, width) in widths.iter_mut().enumerate().skip(start) {
            *width = (*width - slack(index, *width) * fraction).round();
        }
    }
}

fn toolbar_row(ui: &mut Ui, spacing: f32, content: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 32.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            ui.spacing_mut().interact_size.y = 32.0;
            ui.spacing_mut().button_padding.x = 8.0;
            ui.spacing_mut().button_padding.y = 0.0;
            content(ui);
        },
    );
}

fn icon_button(ui: &mut Ui, theme: &Theme, glyph: &str, label: &str) -> bool {
    FluentButton::icon(glyph, "").width(32.0).show(ui, theme)
        .fluent_tip(tr(label, &[]))
        .clicked()
}

fn render_cell(ui: &mut Ui, theme: &Theme, model: &NodeListModel, row: usize, column: usize) {
    let mut color = if matches!(column, 3 | 7 | 8) {
        theme.text
    } else {
        theme.text_muted
    };
    let text = match column {
        0 => {
            let country = model.country_at(row);
            let full_name = model.name_at(row);
            let (symbol, name) = flag::split_symbol(&country, &full_name);
            let size = egui::vec2(24.0, 18.0);
            if symbol.is_empty() {
                flag::show(ui, &country, size, flag::FlagBorder::UnderSprite { radius: 3 });
            } else {
                flag::show_symbol(ui, symbol, size);
            }
            ui.add_space(8.0);
            let name = name.to_owned();
            let description = model.description_at(row);
            if description.is_empty() {
                // The QML Column is centred on the row; with no description
                // the name sits in the middle.
                ui.add(egui::Label::new(RichText::new(&name).size(13.0).color(theme.text)).truncate())
                    .fluent_tip(name);
                return;
            }
            ui.vertical(|ui| {
                ui.add(egui::Label::new(RichText::new(&name).size(13.0).color(theme.text)).truncate())
                    .fluent_tip(name);
                ui.add(
                    egui::Label::new(RichText::new(description).size(10.0).color(theme.text_muted))
                        .truncate(),
                );
            });
            return;
        }
        1 => model.scheme_at(row),
        2 => model.transport_at(row),
        3 => model.server_at(row),
        4 => match model.port_at(row) {
            port if port > 0 => port.to_string(),
            _ => "—".into(),
        },
        5 => model.group_at(row),
        6 => {
            let ping = model.ping_at(row);
            color = theme.ping_color((ping >= 0).then_some(ping));
            if model.pinging_at(row) {
                // A 15 px U+E895 (sync) glyph in the accent colour, turning
                // once every 850 ms (`RotationAnimator`).
                let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                let turn = (ui.input(|input| input.time) % 0.85 / 0.85) as f32;
                let galley = ui.painter().layout_no_wrap(
                    "\u{e895}".into(),
                    egui::FontId::proportional(15.0),
                    theme.accent,
                );
                let angle = turn * std::f32::consts::TAU;
                let origin = rect.center()
                    - egui::emath::Rot2::from_angle(angle) * galley.mesh_bounds.center().to_vec2();
                ui.painter().add(
                    egui::epaint::TextShape::new(origin, galley, theme.accent).with_angle(angle),
                );
                ui.ctx().request_repaint();
                return;
            } else if ping < 0 {
                color = theme.text_faint;
                "—".into()
            } else {
                format!("{ping} ms")
            }
        }
        7 => {
            let progress = model.speed_progress_at(row);
            let speed = model.speed_at(row);
            if progress >= 0 {
                color = theme.accent;
                format!("{progress}%")
            } else if speed >= 0.0 {
                format!("{speed:.1} MB/s")
            } else {
                color = theme.text_faint;
                "—".into()
            }
        }
        8 => {
            if model.alive_at(row) {
                color = theme.success;
                "OK".into()
            } else if model.tested_at(row) {
                color = theme.danger;
                "✕".into()
            } else {
                color = theme.text_faint;
                "—".into()
            }
        }
        _ => subscription::time_label(&json!(model.last_used_at(row))),
    };
    let label = RichText::new(&text).size(13.0).color(color);
    ui.add(egui::Label::new(if column == 8 { label.family(egui::FontFamily::Name("Segoe UI Bold".into())) } else { label }).truncate())
        .fluent_tip(text);
}

fn row_rule(ui: &Ui, theme: &Theme) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme.divider),
    );
}

fn inspector_rule(ui: &mut Ui, theme: &Theme) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, theme.divider),
    );
}

fn visible_ids(bridge: &AppBridge) -> Vec<String> {
    bridge.node_model.node_ids().map(str::to_owned).collect()
}
fn range<T>(values: &[T], a: usize, b: usize) -> &[T] {
    &values[a.min(b)..=a.max(b)]
}
fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}
fn field_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}
#[derive(Debug, PartialEq)]
enum Paste {
    Text(String),
    Clipboard,
}

// Native integrations can replace Ctrl+C/V with semantic events. Consume
// both forms once, preferring the paste payload over a second clipboard read.
fn clipboard_shortcuts(input: &mut egui::InputState) -> (bool, Option<Paste>) {
    let mut copy = input.consume_key(Modifiers::CTRL, Key::C);
    let mut paste = input.consume_key(Modifiers::CTRL, Key::V).then_some(Paste::Clipboard);
    input.events.retain_mut(|event| match event {
        egui::Event::Copy => {
            copy = true;
            false
        }
        egui::Event::Paste(text) => {
            paste = Some(Paste::Text(std::mem::take(text)));
            false
        }
        _ => true,
    });
    (copy, paste)
}

fn copy(ui: &Ui, payload: Option<String>) {
    if let Some(text) = payload {
        ui.ctx().copy_text(text);
    }
}
/// NodesPage.qml inspector tab: text + 20 px wide, 36 px tall, DemiBold
/// and a 3 px accent bar under the active one.
fn inspector_tab(ui: &mut Ui, theme: &Theme, label: &str, active: bool) -> bool {
    let family = if active {
        crate::shell::theme::semibold_family()
    } else {
        egui::FontFamily::Proportional
    };
    let font = egui::FontId::new(theme.font_normal as f32, family);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, theme.text);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(galley.size().x + 20.0, 36.0),
        egui::Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if active || response.hovered() { theme.text } else { theme.text_muted };
    ui.painter().galley_with_override_text_color(
        rect.center() - galley.size() / 2.0,
        galley.clone(),
        color,
    );
    if active {
        let width = (galley.size().x - 4.0).max(16.0);
        let bar = egui::Rect::from_center_size(
            egui::pos2(rect.center().x, rect.bottom() - 1.5),
            egui::vec2(width, 3.0),
        );
        ui.painter().rect_filled(bar, 1.5, theme.accent);
    }
    response.clicked()
}

/// NodesPage.qml `serverInfo`: name, protocol line, ping / speed / status
/// tiles and the `serverDetailRows` table.
fn server_inspector(ui: &mut Ui, theme: &Theme, details: &Value, has_node: bool) {
    let small = theme.font_small as f32;
    if !has_node {
        ui.add(
            egui::Label::new(
                RichText::new(tr("Выберите сервер в списке.", &[]))
                    .size(small)
                    .color(theme.text_muted),
            )
            .wrap(),
        );
        return;
    }
    let protocol = field(details, "protocol");
    let security = field(details, "security");
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(
            egui::Label::new(
                RichText::new(field(details, "name"))
                    .size((theme.font_strong + 2) as f32)
                    .family(crate::shell::theme::semibold_family())
                    .color(theme.text),
            )
            .wrap(),
        );
        let subtitle = if !security.is_empty() && !protocol.contains(security) {
            format!("{protocol} \u{00B7} {security}")
        } else {
            protocol.to_owned()
        };
        ui.add(
            egui::Label::new(RichText::new(subtitle).size(small).color(theme.text_muted)).truncate(),
        );
    });

    let ping = details["ping"].as_i64().unwrap_or(-1);
    let speed = details["speed"].as_f64().unwrap_or(-1.0);
    let alive = field(details, "alive");
    let tiles = [
        (
            tr("Пинг", &[]),
            if ping > 0 { format!("{ping} ms") } else { "\u{2014}".to_owned() },
            if ping > 0 { theme.ping_color(Some(ping)) } else { theme.text_faint },
        ),
        (
            tr("Скорость", &[]),
            if speed >= 0.0 { format!("{speed:.1} MB/s") } else { "\u{2014}".to_owned() },
            if speed >= 0.0 { theme.text } else { theme.text_faint },
        ),
        (
            tr("Статус", &[]),
            match alive {
                "ok" => "OK".to_owned(),
                "fail" => "\u{2715}".to_owned(),
                _ => "\u{2014}".to_owned(),
            },
            match alive {
                "ok" => theme.success,
                "fail" => theme.danger,
                _ => theme.text_faint,
            },
        ),
    ];
    let width = ((ui.available_width() - 16.0) / 3.0).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (label, value, color) in tiles {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 54.0), egui::Sense::hover());
            let fill = if theme.dark {
                egui::Color32::from_black_alpha(41)
            } else {
                egui::Color32::from_black_alpha(10)
            };
            ui.painter().rect_filled(rect, theme.radius_small as f32, fill);
            let painter = ui.painter_at(rect);
            let label = painter.layout_no_wrap(label, egui::FontId::proportional(small), theme.text_muted);
            let value = painter.layout_no_wrap(
                value,
                egui::FontId::new(
                    (theme.font_normal + 1) as f32,
                    crate::shell::theme::semibold_family(),
                ),
                color,
            );
            let top = rect.center().y - (label.size().y + 2.0 + value.size().y) / 2.0;
            let left = rect.left() + 10.0;
            painter.galley(egui::pos2(left, top), label.clone(), theme.text_muted);
            painter.galley(egui::pos2(left, top + label.size().y + 2.0), value, color);
        }
    });

    let port = details["port"].as_i64().unwrap_or(0);
    let server = field(details, "server");
    let mut rows = vec![
        (tr("Адрес", &[]), if port > 0 { format!("{server}:{port}") } else { server.to_owned() }),
        (tr("Протокол", &[]), protocol.to_owned()),
        (tr("Транспорт", &[]), field(details, "transport").to_owned()),
        (
            tr("Безопасность", &[]),
            if security.is_empty() { "\u{2014}".to_owned() } else { security.to_owned() },
        ),
    ];
    let mut optional = |label: String, value: String| {
        if !value.is_empty() {
            rows.push((label, value));
        }
    };
    optional("SNI".to_owned(), field(details, "sni").to_owned());
    optional(tr("Отпечаток", &[]), field(details, "fingerprint").to_owned());
    optional(tr("Страна", &[]), field(details, "country").to_owned());
    rows.push((tr("Группа", &[]), field(details, "group").to_owned()));
    let mut optional = |label: String, value: String| {
        if !value.is_empty() {
            rows.push((label, value));
        }
    };
    optional(tr("Подписка", &[]), field(details, "subscription").to_owned());
    let ping_kind = match field(details, "pingKind") {
        "proxy" => "Через прокси",
        "tcping_endpoint" => "TCP до адреса",
        "icmp_endpoint" => "ICMP до адреса",
        "unavailable" => "Недоступно",
        _ => "",
    };
    if !ping_kind.is_empty() {
        optional(tr("Тип пинга", &[]), tr(ping_kind, &[]));
    }
    optional(
        tr("Последнее использование", &[]),
        subscription::time_label(&details["lastUsed"]),
    );
    optional(tr("Описание", &[]), field(details, "description").to_owned());
    for (label, value) in rows {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.allocate_ui_with_layout(
                egui::vec2(104.0, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(104.0);
                    ui.add(
                        egui::Label::new(RichText::new(label).size(small).color(theme.text_muted)).wrap(),
                    );
                },
            );
            let mut job = egui::text::LayoutJob::simple(
                value,
                egui::FontId::proportional(small),
                theme.text,
                ui.available_width(),
            );
            job.wrap.max_rows = 3;
            job.wrap.break_anywhere = true;
            ui.add(egui::Label::new(job).wrap().selectable(true));
        });
    }
}

fn export_json(ui: &Ui, bridge: &mut AppBridge, id: &str, runtime: bool) {
    if let Some((payload, name)) = bridge.node_json_for_export(id, runtime) {
        if bridge.finish_json_export(
            win_native::save_json_file(&tr("Экспорт JSON", &[]), name),
            &payload,
        ) {
            ui.ctx().copy_text(payload);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_clipboard_events_are_handled_once() {
        let mut input = egui::InputState::default();
        input.events = vec![
            egui::Event::Copy,
            egui::Event::Paste("first\nsecond".into()),
            egui::Event::Text("x".into()),
        ];
        let (copy, paste) = super::clipboard_shortcuts(&mut input);
        assert!(copy);
        assert_eq!(paste, Some(Paste::Text("first\nsecond".into())));
        assert_eq!(super::clipboard_shortcuts(&mut input), (false, None));
        assert_eq!(input.events.len(), 1);
    }

    use super::*;

    #[test]
    fn paste_imports_a_node_copy_exports_it_and_search_keeps_paste() {
        let dir = tempfile::tempdir().unwrap();
        let storage = lumen_core::storage::StateStorage::new(dir.path().join("test.enc"));
        let controller = lumen_app::app_controller::AppController::with_data_root(storage, dir.path());
        let mut bridge = AppBridge::with_controller(controller);
        let runtime = bridge.runtime_handle();
        let _entered = runtime.enter();
        assert!(bridge.controller().lock().load());
        let ctx = egui::Context::default();
        let mut page = NodesPage::default();
        let link = "vless://00000000-0000-0000-0000-000000000001@example.org:443?security=tls";
        ctx.run_ui(egui::RawInput {
            events: vec![egui::Event::Paste(link.into())],
            ..Default::default()
        }, |ui| page.shortcuts(ui, &mut bridge, false)).textures_delta.clear();
        let nodes = bridge.controller().lock().state.nodes.clone();
        assert_eq!(nodes.len(), 1);
        page.picked.insert(nodes[0].id.clone());
        bridge.node_model.set_nodes(nodes, None);
        let mut output = ctx.run_ui(egui::RawInput {
            events: vec![egui::Event::Copy],
            ..Default::default()
        }, |ui| page.shortcuts(ui, &mut bridge, false));
        output.textures_delta.clear();
        assert!(output.platform_output.commands.iter().any(|cmd| {
            matches!(cmd, egui::OutputCommand::CopyText(text) if text.starts_with("vless://"))
        }));
        let mut search = String::new();
        for events in [vec![], vec![egui::Event::Paste("query".into())]] {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.text_edit_singleline(&mut search).request_focus();
                page.shortcuts(ui, &mut bridge, false);
            }).textures_delta.clear();
        }
        assert_eq!(search, "query");
    }

    #[test]
    fn only_primary_drag_selects_rows_until_release() {
        let storage = lumen_core::storage::StateStorage::new(
            std::env::temp_dir().join(format!("lumen-table-test-{}.enc", uuid::Uuid::new_v4())),
        );
        let controller = lumen_app::app_controller::AppController::with_storage(storage);
        let mut bridge = AppBridge::with_controller(controller);
        let nodes = ["one", "two", "three", "four"].map(|id| {
            let mut node = lumen_core::models::Node::new();
            node.id = id.into();
            node.name = id.into();
            node
        });
        bridge.node_model.set_nodes(nodes.to_vec(), None);
        let ctx = egui::Context::default();
        let theme = Theme::resolve(&Default::default());
        crate::shell::theme::apply_visuals(&ctx, &theme);
        let mut page = NodesPage::default();
        let first = egui::pos2(100.0, 75.0);
        let second = first + egui::vec2(0.0, 34.0);
        let third = second + egui::vec2(0.0, 34.0);
        let fourth = third + egui::vec2(0.0, 34.0);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 480.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| page.table(ui, &theme, &mut bridge, 340.0))
                .textures_delta
                .clear();
            (page.picked.clone(), page.first_picked(&bridge))
        };
        let button = |pos, button, pressed| egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        use egui::PointerButton::{Primary, Secondary};

        frame(vec![]);
        frame(vec![egui::Event::PointerMoved(first)]);
        frame(vec![button(first, Secondary, true)]);
        assert!(frame(vec![egui::Event::PointerMoved(second)]).0.is_empty());
        frame(vec![button(second, Secondary, false)]);
        assert!(frame(vec![egui::Event::PointerMoved(third)]).0.is_empty());

        let picked = HashSet::from(["one".into(), "two".into(), "three".into()]);
        frame(vec![egui::Event::PointerMoved(first)]);
        frame(vec![button(first, Primary, true)]);
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(third)]),
            (picked.clone(), Some("three".into()))
        );
        assert_eq!(
            frame(vec![button(third, Primary, false)]),
            (picked.clone(), Some("three".into()))
        );
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(third)]),
            (picked.clone(), Some("three".into()))
        );
        frame(vec![button(third, Primary, true)]);
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(first)]),
            (picked.clone(), Some("one".into()))
        );
        frame(vec![button(first, Primary, false)]);
        assert_eq!(
            frame(vec![egui::Event::PointerMoved(fourth)]),
            (picked, Some("one".into()))
        );

        frame(vec![button(fourth, Secondary, true)]);
        assert_eq!(
            frame(vec![button(fourth, Secondary, false)]),
            (HashSet::from(["four".into()]), Some("four".into()))
        );
        assert!(egui::Popup::is_any_open(&ctx));
    }

    #[test]
    fn long_server_details_fit_the_inspector() {
        let theme = Theme::resolve(&Default::default());
        let ctx = egui::Context::default();
        let available = INSPECTOR_WIDTH - 2.0 - 28.0;
        let long_value = "long-label.".repeat(32);
        let details = json!({
            "name": long_value,
            "server": long_value,
            "port": 24694,
            "sni": long_value,
            "group": long_value,
            "subscription": long_value,
            "description": long_value,
        });
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let inspector = ui.vertical(|ui| {
                ui.set_max_width(available);
                server_inspector(ui, &theme, &details, true);
            });
            assert!(inspector.response.rect.width() <= available + 1.0);
        })
        .textures_delta
        .clear();
    }

    #[test]
    fn automatic_widths_match_qml_at_wide_and_narrow_sizes() {
        let default = COLUMNS.map(|column| column.3);
        let full = default.iter().sum::<f32>() + TABLE_LEFT_PAD + TABLE_RIGHT_PAD;
        let wide = fit_widths(full + 60.0, None, None);
        assert_eq!(wide[0], 260.0);
        assert_eq!(&wide[1..], &default[1..]);
        let reduced = fit_widths(full - 40.0, None, None);
        assert_eq!(reduced[0], 160.0);
        assert_eq!(&reduced[1..], &default[1..]);
        let minimum = fit_widths(530.0, None, None);
        assert_eq!(minimum, COLUMNS.map(|column| column.4));
    }

    #[test]
    fn resized_column_keeps_its_width_when_the_window_shrinks() {
        let mut widths = COLUMNS.map(|column| column.3);
        widths[1] = 240.0;
        let fitted = fit_widths(950.0, Some(&widths), Some(1));
        assert_eq!(fitted[1], 240.0);
        assert!(fitted[0] < widths[0]);
    }

    #[test]
    fn dragging_the_header_writes_the_manual_layout_on_release() {
        let path =
            std::env::temp_dir().join(format!("lumen-table-test-{}.enc", uuid::Uuid::new_v4()));
        let storage = lumen_core::storage::StateStorage::new(path);
        let controller = lumen_app::app_controller::AppController::with_storage(storage);
        let mut bridge = AppBridge::with_controller(controller);
        let mut page = NodesPage::default();
        let theme = Theme::resolve(&Default::default());
        let ctx = egui::Context::default();
        let mut geometry = (egui::Pos2::ZERO, 0.0);
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 480.0),
                )),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                let origin = ui.next_widget_position();
                let widths = fit_widths(ui.available_width() - 2.0 * TABLE_CARD_MARGIN, None, None);
                let start = origin
                    + egui::vec2(
                        TABLE_CARD_MARGIN + TABLE_LEFT_PAD + widths[0] - 1.0,
                        TABLE_CARD_MARGIN + 15.0,
                    );
                geometry = (start, widths[0]);
                page.table(ui, &theme, &mut bridge, 340.0);
            });
            output.textures_delta.clear();
            geometry
        };
        let (from, original_width) = frame(vec![]);
        let to = from + egui::vec2(50.0, 0.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(from)]);
        frame(vec![button(from, true)]);
        frame(vec![egui::Event::PointerMoved(to)]);
        frame(vec![button(to, false)]);

        let controller = bridge.controller();
        let layout = &controller.lock().state.settings.node_table_layout;
        assert_eq!(layout["manual"], true);
        assert_eq!(
            layout["name"].as_f64().unwrap() as f32,
            original_width + 50.0
        );
    }
}

/// `importProgressDialog` in `NodesPage.qml`: a 320 px flyout (20 px padding,
/// 16 px spacing) over a 45% black backdrop with a centred bold title, an
/// indeterminate Universal progress bar, the status line and a ghost cancel
/// button. It cannot be dismissed with Escape or an outside click.
fn import_progress_dialog(ctx: &egui::Context, theme: &Theme, bridge: &mut AppBridge) {
    use crate::shell::widgets::{ButtonKind, FluentButton};
    let screen = ctx.content_rect();
    Modal::new(Id::unique("node-sub-import-progress"))
        .backdrop_color(egui::Color32::from_black_alpha(115))
        .frame(
            egui::Frame::new()
                .fill(theme.flyout)
                .stroke(egui::Stroke::new(1.0, theme.flyout_border))
                .corner_radius(10)
                .inner_margin(20),
        )
        .show(ctx, |ui| {
            let width = (320.0_f32 - 40.0).min((screen.width() - 88.0).max(0.0));
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
            let centred = |ui: &mut Ui, text: String, font: egui::FontId, color: egui::Color32| {
                let mut job = egui::text::LayoutJob::simple(text, font, color, width);
                job.halign = egui::Align::Center;
                let galley = ui.painter().layout_job(job);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, galley.size().y), egui::Sense::hover());
                ui.painter().galley(egui::pos2(rect.center().x, rect.top()), galley, color);
            };
            centred(
                ui,
                tr("Импорт подписки", &[]),
                crate::shell::theme::bold(theme.font_strong as f32),
                theme.text,
            );
            ui.add_space(16.0);
            let (bar, _) = ui.allocate_exact_size(egui::vec2(width, 10.0), egui::Sense::hover());
            crate::shell::widgets::indeterminate_progress(ui, bar, theme.accent);
            ui.add_space(16.0);
            let status = bridge.subscription_import_status();
            let status = if status.is_empty() { tr("Загрузка подписки...", &[]) } else { status.to_string() };
            centred(ui, status, egui::FontId::proportional(theme.font_normal as f32), theme.text_muted);
            ui.add_space(16.0);
            let cancel = tr("Отмена", &[]);
            // AccentButton: label width plus 14 px padding on each side.
            let button_width = ui
                .painter()
                .layout_no_wrap(cancel.clone(), egui::FontId::proportional(theme.font_normal as f32), theme.text)
                .size()
                .x
                + 28.0;
            ui.horizontal(|ui| {
                ui.add_space(((width - button_width) / 2.0).max(0.0));
                if FluentButton::new(ButtonKind::Ghost, "", &cancel).show(ui, theme).clicked() {
                    bridge.cancel_subscription_import();
                }
            });
        });
}
