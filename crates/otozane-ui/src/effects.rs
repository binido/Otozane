//! Effects chain editor: ordering, enable/disable, parameters.

use crate::app::App;
use crate::icons;
use crate::theme;
use crate::widgets::{self, icon, icon_text};
use egui::{Margin, RichText, Stroke, Ui};
use otozane_core::config::{EffectConfig, PluginRef, next_id};
use otozane_core::effects::{EffectKind, eq, hush};
use otozane_core::param::{ParamKind, ParamSpec};
use otozane_core::protocol::{EffectInfo, Request};

enum Action {
    Move(usize, usize),
    Remove(usize),
    Add(EffectKind),
    AddPlugin(PluginRef),
}

/// Icon shown next to an effect name, here and in the overview chain.
pub fn kind_icon(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Gain => icons::VOLUME_2,
        EffectKind::Rnnoise => icons::SPARKLES,
        EffectKind::Hush => icons::AUDIO_LINES,
        EffectKind::Gate => icons::SHIELD_CHECK,
        EffectKind::Equalizer => icons::SLIDERS_HORIZONTAL,
        EffectKind::Compressor => icons::GAUGE,
        EffectKind::Limiter => icons::BRICK_WALL,
        EffectKind::Plugin => icons::PUZZLE,
    }
}

const LABEL_W: f32 = 150.0;

pub(crate) const AI_TIP: &str = "Uses a neural network to process the sound.";

pub(crate) fn heavy_tip() -> String {
    let ms = hush::LATENCY as f32 * 1000.0 / otozane_core::SAMPLE_RATE as f32;
    format!("Costs noticeably more CPU and adds about {ms:.0} ms of latency.")
}

/// Draws the AI and Heavy badges the effect kind has, with hover text.
fn kind_badges(ui: &mut Ui, kind: EffectKind) {
    badges(ui, kind.is_ai(), kind.is_heavy());
}

/// Draws the AI badge, and the Heavy one next to it, with hover text.
pub(crate) fn badges(ui: &mut Ui, ai: bool, heavy: bool) {
    let p = theme::current(ui.ctx());
    if ai {
        widgets::badge(ui, "AI", p.accent, p.accent_soft).on_hover_text(AI_TIP);
    }
    if heavy {
        widgets::badge(ui, "Heavy", p.text_weak, p.raised).on_hover_text(heavy_tip());
    }
}

/// Size [`badges`] take, spacing included.
pub(crate) fn badges_size(ui: &Ui, ai: bool, heavy: bool) -> egui::Vec2 {
    let gap = ui.spacing().item_spacing.x;
    let mut size = egui::Vec2::ZERO;
    for text in [ai.then_some("AI"), heavy.then_some("Heavy")]
        .into_iter()
        .flatten()
    {
        let s = widgets::badge_size(ui, text);
        size = egui::vec2(size.x + gap + s.x, size.y.max(s.y));
    }
    size
}

/// One parameter line: fixed-width label, then the control filling the rest,
/// so sliders line up across all effect cards.
fn param_row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(30.0);
        ui.allocate_ui_with_layout(
            egui::vec2(LABEL_W, 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(LABEL_W);
                ui.add(egui::Label::new(RichText::new(label).weak()).truncate());
            },
        );
        ui.spacing_mut().slider_width = (ui.available_width() - 110.0).max(80.0);
        add(ui);
    });
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let Some((status_chain, meters, infos)) = app
        .status()
        .map(|s| (s.chain.clone(), s.meters.clone(), s.effects.clone()))
    else {
        return;
    };
    let p = theme::current(ui.ctx());
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            widgets::heading(
                ui,
                "Effects",
                Some("Sound passes through the chain from top to bottom."),
            );
        });
        // Button labels follow the layout's cross alignment, so Min would pin them to the top.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(2.0);
            let add = widgets::primary(ui, icon_text(icons::PLUS, "Add effect"));
            egui::containers::menu::MenuButton::from_button(add).ui(ui, |ui| {
                ui.set_min_width(200.0);
                for &kind in EffectKind::ALL {
                    let mut button = egui::Button::new(icon_text(kind_icon(kind), kind.name()));
                    if kind.is_ai() {
                        let tag = if kind.is_heavy() { "AI · Heavy" } else { "AI" };
                        button = button.right_text(RichText::new(tag).weak());
                    }
                    let mut resp = ui.add(button);
                    if kind.is_ai() {
                        let tip = if kind.is_heavy() {
                            format!("{AI_TIP}\n{}", heavy_tip())
                        } else {
                            AI_TIP.to_string()
                        };
                        resp = resp.on_hover_text(tip);
                    }
                    if resp.clicked() {
                        app_action(app, Action::Add(kind));
                    }
                }
                ui.separator();
                if ui
                    .button(icon_text(icons::PUZZLE, "VST3 / CLAP / JSFX plugin..."))
                    .clicked()
                {
                    app.browser.get_or_insert_with(String::new);
                }
            });
        });
    });
    if let Some(a) = browser(app, ui) {
        app_action(app, a);
        app.browser = None;
    }

    if app.chain.is_empty() {
        widgets::card(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(14.0);
                ui.label(icon(icons::AUDIO_WAVEFORM, 30.0).color(p.text_weak));
                ui.label(widgets::medium("No effects yet"));
                ui.label(
                    RichText::new(
                        "The microphone passes through unchanged. Add an effect to start.",
                    )
                    .weak(),
                );
                ui.add_space(14.0);
            });
        });
    }

    let mut action = None;
    let n = app.chain.len();
    for i in 0..n {
        let id = app.chain[i].id;
        let kind = app.chain[i].kind;
        let on = app.chain[i].enabled;
        let expanded = !app.collapsed.contains(&id);
        let remote_idx = status_chain.iter().position(|e| e.id == id);
        let info = remote_idx
            .and_then(|k| infos.get(k))
            .cloned()
            .unwrap_or_default();
        let meter = remote_idx.and_then(|k| meters.get(k)).copied();
        let failed = kind == EffectKind::Plugin && info.error.is_some() && info.params.is_empty();
        let plugin_format = app.chain[i].plugin.as_ref().map(|p| p.format.name());
        let resp = widgets::card_frame(ui)
            .inner_margin(Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.set_min_height(36.0);
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.dnd_drag_source(egui::Id::unique(("effect-drag", id)), i, |ui| {
                        ui.label(icon(icons::GRIP_VERTICAL, 16.0).color(p.text_weak));
                    })
                    .response
                    .on_hover_cursor(egui::CursorIcon::Grab)
                    .on_hover_text("Drag to reorder");
                    // Kind tile, tinted while active or errored.
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                    let (tile, fg) = if info.error.is_some() {
                        (p.raised, p.error)
                    } else if on {
                        (p.accent_soft, p.accent)
                    } else {
                        (p.raised, p.text_weak)
                    };
                    ui.painter().rect_filled(rect, 9.0, tile);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        kind_icon(kind),
                        egui::FontId::proportional(16.0),
                        fg,
                    );
                    ui.add_space(4.0);
                    // Buttons first, right to left, so the title and badge get only the
                    // width left of them.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut enabled = on;
                        if widgets::switch(ui, &mut enabled)
                            .on_hover_text("Enable or bypass")
                            .changed()
                        {
                            app.chain[i].enabled = enabled;
                            app.edited();
                            app.send(Request::SetEffectEnabled { id, enabled });
                        }
                        ui.add_space(6.0);
                        if widgets::icon_button(ui, icons::TRASH_2, "Remove").clicked() {
                            action = Some(Action::Remove(i));
                        }
                        ui.add_enabled_ui(i + 1 < n, |ui| {
                            if widgets::icon_button(ui, icons::ARROW_DOWN, "Move down").clicked() {
                                action = Some(Action::Move(i, i + 1));
                            }
                        });
                        ui.add_enabled_ui(i > 0, |ui| {
                            if widgets::icon_button(ui, icons::ARROW_UP, "Move up").clicked() {
                                action = Some(Action::Move(i, i - 1));
                            }
                        });
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            if failed {
                                let mut title = widgets::medium(app.chain[i].display_name());
                                if !on {
                                    title = title.weak();
                                }
                                ui.add(egui::Label::new(title).truncate());
                            } else {
                                let chevron = if expanded {
                                    icons::CHEVRON_DOWN
                                } else {
                                    icons::CHEVRON_RIGHT
                                };
                                let mut title = widgets::medium(format!(
                                    "{}  {chevron}",
                                    app.chain[i].display_name()
                                ));
                                if !on {
                                    title = title.weak();
                                }
                                if ui
                                    .add(
                                        egui::Label::new(title)
                                            .sense(egui::Sense::click())
                                            .truncate(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    if expanded {
                                        app.collapsed.insert(id);
                                    } else {
                                        app.collapsed.remove(&id);
                                    }
                                }
                            }
                            kind_badges(ui, kind);
                            if failed {
                                if let Some(format_name) = plugin_format
                                    && ui.available_width()
                                        >= widgets::badge_size(ui, format_name).x
                                {
                                    widgets::badge(ui, format_name, p.text_weak, p.raised);
                                }
                                if ui.available_width()
                                    >= widgets::badge_size(ui, "Unavailable").x
                                {
                                    widgets::badge(ui, "Unavailable", p.error, p.raised);
                                }
                            }
                            let badge = if !on {
                                Some("Bypassed".to_string())
                            } else if let (Some((label, unit)), Some(v)) = (kind.meter(), meter) {
                                Some(format!("{label} {v:.0} {unit}"))
                            } else {
                                None
                            };
                            // The badge only repeats what the switch or the parameters show,
                            // so it is left out when it does not fit next to the title.
                            if let Some(text) = badge
                                && ui.available_width() >= widgets::badge_size(ui, &text).x
                            {
                                widgets::badge(ui, &text, p.text_weak, p.raised);
                            }
                        });
                    });
                });
                if let Some(e) = &info.error {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(icon(icons::CIRCLE_ALERT, 15.0).color(p.error));
                        ui.add(egui::Label::new(RichText::new(e).color(p.error)).wrap());
                    });
                    if failed {
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Passes audio through unchanged. Saved settings are preserved on save and export.",
                                )
                                .small()
                                .weak(),
                            )
                            .wrap(),
                        );
                    }
                }
                // A plugin that failed to load has nothing under its error line.
                if expanded && !failed {
                    ui.add_space(6.0);
                    widgets::divider(ui);
                    ui.add_space(6.0);
                    if !on {
                        ui.multiply_opacity(0.5);
                    }
                    if kind == EffectKind::Plugin {
                        plugin_params(app, ui, i, &info);
                    } else {
                        params(app, ui, i);
                    }
                    ui.add_space(2.0);
                }
            })
            .response;
        if let Some(src) = resp.dnd_release_payload::<usize>() {
            action = Some(Action::Move(*src, i));
        } else if resp.dnd_hover_payload::<usize>().is_some() {
            let y = resp.rect.top() - 6.0;
            ui.painter()
                .hline(resp.rect.x_range(), y, Stroke::new(3.0, p.accent_bg));
        }
        // Connector to the next effect: the signal flows down.
        if i + 1 < n {
            let (rect, _) = ui
                .allocate_exact_size(egui::vec2(ui.available_width(), 14.0), egui::Sense::hover());
            let x = resp.rect.left() + 14.0 + 16.0 + 6.0 + 16.0;
            ui.painter()
                .vline(x, rect.y_range().expand(4.0), Stroke::new(2.0, p.border));
        }
    }
    if let Some(a) = action {
        app_action(app, a);
    }
}

fn app_action(app: &mut App, action: Action) {
    let mut chain = app.chain.clone();
    match action {
        Action::Move(from, to) if from != to && from < chain.len() && to < chain.len() => {
            let e = chain.remove(from);
            chain.insert(to, e);
        }
        Action::Remove(i) if i < chain.len() => {
            chain.remove(i);
        }
        Action::Add(kind) => {
            let e = EffectConfig::new(next_id(&chain), kind);
            chain.push(e);
        }
        Action::AddPlugin(plugin) => {
            let e = EffectConfig::new_plugin(next_id(&chain), plugin);
            chain.push(e);
        }
        _ => return,
    }
    app.chain = chain.clone();
    app.edited();
    app.send(Request::SetChain { chain });
}

fn params(app: &mut App, ui: &mut Ui, i: usize) {
    let kind = app.chain[i].kind;
    let id = app.chain[i].id;
    let values = app.chain[i].values();
    let mut changes = Vec::new();
    if kind == EffectKind::Equalizer {
        eq_editor(ui, id, &values, &mut changes);
    } else {
        for (spec, &v) in kind.params().iter().zip(&values) {
            let mut v = v;
            param_row(ui, spec.name, |ui| {
                if param(ui, spec, &mut v, id) {
                    changes.push((spec.key, v));
                }
            });
        }
    }
    for (key, value) in changes {
        app.chain[i].params.insert(key.to_string(), value);
        app.edited();
        app.send(Request::SetParam {
            id,
            key: key.to_string(),
            value,
        });
    }
}

/// Plugin browser: search the last scan result and add an effect to the chain.
fn browser(app: &mut App, ui: &mut Ui) -> Option<Action> {
    let mut query = app.browser.clone()?;
    let p = theme::current(ui.ctx());
    let mut action = None;
    let mut close = false;
    widgets::card(ui, |ui| {
        ui.horizontal(|ui| {
            // Buttons first, right to left, so the field takes exactly the width left over.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(icon(icons::X, 15.0))
                    .on_hover_text("Close")
                    .clicked()
                {
                    close = true;
                }
                let scanning = app.plugins.scanning;
                let label = if scanning { "Scanning..." } else { "Rescan" };
                if ui
                    .add_enabled(
                        !scanning,
                        egui::Button::new(icon_text(icons::REFRESH_CW, label)),
                    )
                    .on_hover_text(app.plugins.dirs.join("\n"))
                    .clicked()
                {
                    app.send(Request::ScanPlugins);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(icon(icons::SEARCH, 16.0).color(p.text_weak));
                    ui.add(
                        egui::TextEdit::singleline(&mut query)
                            .hint_text("Search plugins by name, vendor or category")
                            .desired_width(f32::INFINITY),
                    );
                });
            });
        });
        ui.add_space(6.0);
        let q = query.to_lowercase();
        let matches: Vec<_> = app
            .plugins
            .plugins
            .iter()
            .filter(|i| {
                q.split_whitespace().all(|w| {
                    i.plugin.name.to_lowercase().contains(w)
                        || i.plugin.vendor.to_lowercase().contains(w)
                        || i.category.to_lowercase().contains(w)
                })
            })
            .collect();
        if app.plugins.plugins.is_empty() {
            ui.label(
                RichText::new(if app.plugins.scanning {
                    "Looking for plugins..."
                } else if cfg!(target_os = "macos") {
                    "No plugins found. Install Audio Unit plugins (~/Library/Audio/Plug-Ins/Components), VST3 plugins (~/Library/Audio/Plug-Ins/VST3), CLAP plugins (~/Library/Audio/Plug-Ins/CLAP), LV2 plugins (~/Library/Audio/Plug-Ins/LV2), LADSPA plugins (~/.ladspa or LADSPA_PATH), or JSFX scripts (~/Library/Application Support/REAPER/Effects) and press Rescan."
                } else {
                    "No plugins found. Install VST3 plugins (e.g. lsp-plugins-vst3), CLAP plugins (~/.clap), LV2 plugins (~/.lv2), LADSPA plugins (~/.ladspa or LADSPA_PATH), or JSFX scripts (~/.config/REAPER/Effects) and press Rescan."
                })
                .weak(),
            );
        }
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (k, info) in matches.into_iter().enumerate() {
                    if k > 0 {
                        ui.separator();
                    }
                    // Vendor and category are often empty, VST3 joins subcategories with "|".
                    let category = info.category.replace('|', ", ");
                    let details = [
                        info.plugin.vendor.as_str(),
                        info.plugin.format.name(),
                        &category,
                    ]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" \u{b7} ");
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(&info.plugin.name);
                            ui.label(RichText::new(details).small().weak());
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(icon_text(icons::PLUS, "Add")).clicked() {
                                action = Some(Action::AddPlugin(info.plugin.clone()));
                            }
                        });
                    });
                }
            });
        if !app.plugins.errors.is_empty() {
            egui::CollapsingHeader::new(
                RichText::new(format!(
                    "{} files could not be loaded",
                    app.plugins.errors.len()
                ))
                .color(p.text_weak),
            )
            .show(ui, |ui| {
                for (path, why) in &app.plugins.errors {
                    ui.label(RichText::new(format!("{path}: {why}")).small());
                }
            });
        }
    });
    app.browser = (!close).then_some(query);
    action
}

/// Plugin parameters as reported by the service. Values are normalized (0..1).
fn plugin_params(app: &mut App, ui: &mut Ui, i: usize, info: &EffectInfo) {
    let id = app.chain[i].id;
    if info.params.is_empty() {
        if info.error.is_none() {
            ui.label(RichText::new("This plugin has no adjustable parameters.").weak());
        }
        return;
    }
    let mut changes = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt(("plugin-params", id))
        .max_height(360.0)
        .show(ui, |ui| {
            for (j, d) in info.params.iter().enumerate() {
                let remote = info.values.get(j).copied().unwrap_or(d.default);
                let mut v = app.chain[i].params.get(&d.key).copied().unwrap_or(remote);
                let mut changed = false;
                param_row(ui, &d.name, |ui| {
                    changed = if d.steps == 1 {
                        let mut on = v >= 0.5;
                        let c = widgets::switch(ui, &mut on).changed();
                        v = if on { 1.0 } else { 0.0 };
                        c
                    } else if !d.choices.is_empty() {
                        let n = d.steps as f32;
                        let mut idx = (v * n).round() as usize;
                        let before = idx;
                        egui::ComboBox::from_id_salt(("pchoice", id, j))
                            .selected_text(d.choices.get(idx).map_or("?", |s| s.as_str()))
                            .show_ui(ui, |ui| {
                                for (k, l) in d.choices.iter().enumerate() {
                                    ui.selectable_value(&mut idx, k, l);
                                }
                            });
                        v = idx as f32 / n;
                        idx != before
                    } else {
                        widgets::slider(ui, &mut v, 0.0, 1.0, false).changed()
                    };
                    // The plugin formats the value; it lags one status poll behind edits.
                    let text = info.texts.get(j).map_or("", |s| s.as_str());
                    ui.label(
                        RichText::new(format!("{text} {}", d.unit))
                            .font(egui::FontId::monospace(13.0)),
                    );
                });
                if changed {
                    changes.push((d.key.clone(), v));
                }
            }
        });
    for (key, value) in changes {
        app.chain[i].params.insert(key.clone(), value);
        app.edited();
        app.send(Request::SetParam { id, key, value });
    }
}

/// Equalizer: frequency response curve and one row per band.
fn eq_editor(ui: &mut Ui, id: u64, values: &[f32], changes: &mut Vec<(&'static str, f32)>) {
    const TYPE_LABELS: &[&str] = &[
        eq::TYPES[0],
        eq::TYPES[1],
        eq::TYPES[2],
        eq::TYPES[3],
        "Low pass (cuts highs)",
        "High pass (cuts lows)",
    ];
    const TYPE_WIDTH: f32 = 156.0;

    let p = theme::current(ui.ctx());
    let sr = otozane_core::SAMPLE_RATE as f32;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 160.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 10.0, ui.visuals().extreme_bg_color);
    let x_of = |f: f32| rect.left() + rect.width() * (f / 20.0).log10() / 3.0;
    let y_of =
        |db: f32| rect.center().y - db.clamp(-24.0, 24.0) / 24.0 * (rect.height() / 2.0 - 6.0);
    let grid = Stroke::new(1.0, p.border);
    for f in [100.0f32, 1000.0, 10000.0] {
        painter.vline(x_of(f), rect.y_range(), grid);
        let label = if f >= 1000.0 {
            format!("{}k", f / 1000.0)
        } else {
            format!("{f}")
        };
        painter.text(
            egui::pos2(x_of(f) + 4.0, rect.bottom() - 4.0),
            egui::Align2::LEFT_BOTTOM,
            label,
            egui::FontId::proportional(11.0),
            p.text_weak,
        );
    }
    for db in [-12.0, 12.0] {
        painter.hline(rect.x_range(), y_of(db), grid);
    }
    painter.hline(rect.x_range(), y_of(0.0), Stroke::new(1.0, p.text_weak));
    let points: Vec<egui::Pos2> = (0..=200)
        .map(|k| {
            let f = 20.0 * 1000f32.powf(k as f32 / 200.0);
            egui::pos2(x_of(f), y_of(eq::response_db(values, f, sr)))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.0, p.accent_bg)));
    ui.add_space(6.0);

    let specs = EffectKind::Equalizer.params();
    // The grid scrolls sideways when the card cannot fit the minimum slider widths.
    let slider_w = ((ui.available_width() - TYPE_WIDTH - 304.0) / 3.0).clamp(60.0, 110.0);
    egui::ScrollArea::horizontal()
        .id_salt(("eq-scroll", id))
        .show(ui, |ui| {
            egui::Grid::new(("eq", id))
                .num_columns(5)
                .spacing([12.0, 6.0])
                .min_col_width(0.0)
                .show(ui, |ui| {
                    for h in ["", "Type", "Frequency", "Gain", "Q"] {
                        ui.label(RichText::new(h).small().weak());
                    }
                    ui.end_row();
                    for (b, (band, vals)) in specs
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(values.as_chunks::<4>().0)
                        .enumerate()
                    {
                        ui.label(format!("{}", b + 1));
                        let on = vals[0].round() as i32 != 0;
                        let has_gain = matches!(vals[0].round() as i32, 1..=3);
                        for (k, (&spec, &v)) in band.iter().zip(vals).enumerate() {
                            let spec = if k == 0 {
                                spec.choice(TYPE_LABELS)
                            } else {
                                spec
                            };
                            let mut v = v;
                            let enabled = k == 0 || (on && (k != 2 || has_gain));
                            ui.add_enabled_ui(enabled, |ui| {
                                ui.spacing_mut().slider_width = slider_w;
                                ui.spacing_mut().combo_width = TYPE_WIDTH;
                                if param(ui, &spec, &mut v, id) {
                                    changes.push((spec.key, v));
                                }
                            });
                        }
                        ui.end_row();
                    }
                });
        });
}

fn param(ui: &mut Ui, spec: &ParamSpec, v: &mut f32, id: u64) -> bool {
    match spec.kind {
        ParamKind::Continuous | ParamKind::Logarithmic => {
            let range = spec.max - spec.min;
            let decimals = if range > 500.0 {
                0
            } else if range > 20.0 {
                1
            } else {
                2
            };
            let suffix = if spec.unit.is_empty() {
                String::new()
            } else {
                format!(" {}", spec.unit)
            };
            let log = spec.kind == ParamKind::Logarithmic;
            let a = widgets::slider(ui, v, spec.min, spec.max, log).changed();
            let b = ui
                .add(
                    egui::DragValue::new(v)
                        .range(spec.min..=spec.max)
                        .fixed_decimals(decimals)
                        .suffix(suffix)
                        .speed(range / 400.0),
                )
                .changed();
            a || b
        }
        ParamKind::Toggle => {
            let mut on = *v >= 0.5;
            let changed = widgets::switch(ui, &mut on).changed();
            *v = if on { 1.0 } else { 0.0 };
            changed
        }
        ParamKind::Choice(labels) => {
            let mut idx = (v.round() as usize).min(labels.len().saturating_sub(1));
            let before = idx;
            egui::ComboBox::from_id_salt((spec.key, id))
                .selected_text(labels.get(idx).copied().unwrap_or("?"))
                .show_ui(ui, |ui| {
                    for (j, l) in labels.iter().enumerate() {
                        ui.selectable_value(&mut idx, j, *l);
                    }
                });
            *v = idx as f32;
            idx != before
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otozane_core::config::PluginFormat;
    use otozane_core::protocol::{CaptureState, Diagnostics, Status};
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn unavailable_au_slot(id: u64) -> EffectConfig {
        let mut slot = EffectConfig::new_plugin(
            id,
            PluginRef {
                format: PluginFormat::Au,
                path: String::new(),
                uid: "61756678:64656c79:6170706c".into(),
                name: "AUDelay".into(),
                vendor: "Apple".into(),
            },
        );
        slot.enabled = false;
        slot.params = BTreeMap::from([("0:0:0".into(), 0.5), ("extra_key".into(), 0.25)]);
        slot.state = Some("deadbeefcafebabe".into());
        slot
    }

    fn status_for(chain: Vec<EffectConfig>, effects: Vec<EffectInfo>) -> Status {
        Status {
            version: "0.8.2".into(),
            capture: CaptureState::Running("Mic".into()),
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: true,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            meters: vec![0.0; chain.len()],
            effects,
            chain,
            active_profile: "Default".into(),
            diagnostics: Diagnostics::default(),
        }
    }

    #[test]
    fn unavailable_plugin_card_renders_format_badge_error_and_preservation_notice() {
        for format in [
            PluginFormat::Vst3,
            PluginFormat::Jsfx,
            PluginFormat::Clap,
            PluginFormat::Au,
            PluginFormat::Lv2,
            PluginFormat::Ladspa,
        ] {
            check_unavailable_card(format);
        }
    }

    fn check_unavailable_card(format: PluginFormat) {
        let gain = EffectConfig::new(1, EffectKind::Gain);
        let mut slot = unavailable_au_slot(2);
        let plugin = slot.plugin.as_mut().unwrap();
        plugin.format = format;
        plugin.name = "Missing effect".into();
        let error_msg = "Plugin could not be loaded";
        let st = status_for(
            vec![gain, slot],
            vec![
                EffectInfo::default(),
                EffectInfo {
                    error: Some(error_msg.into()),
                    ..Default::default()
                },
            ],
        );
        let (mut app, _rx) = App::for_test(st);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.set_width(720.0);
                page(&mut app, ui);
            });
        });
        out.textures_delta.clear();

        let rendered: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        let joined = rendered.join("\n");
        for expected in [
            "Gain",
            "Missing effect",
            format.name(),
            "Unavailable",
            "Bypassed",
            error_msg,
            "Passes audio through unchanged. Saved settings are preserved on save and export.",
        ] {
            assert!(
                joined.contains(expected),
                "missing expected UI text {expected:?} in:\n{joined}"
            );
        }
    }

    #[test]
    fn reordering_and_editing_chain_preserves_unavailable_plugin_payload() {
        let gain = EffectConfig::new(1, EffectKind::Gain);
        let au = unavailable_au_slot(2);
        let limiter = EffectConfig::new(3, EffectKind::Limiter);
        let st = status_for(
            vec![gain.clone(), au.clone(), limiter.clone()],
            vec![
                EffectInfo::default(),
                EffectInfo {
                    error: Some(
                        "AUDelay (AU): Audio Unit plugins are only supported on macOS".into(),
                    ),
                    ..Default::default()
                },
                EffectInfo::default(),
            ],
        );
        let (mut app, rx) = App::for_test(st);

        // Move unavailable AU slot from index 1 to index 0.
        app_action(&mut app, Action::Move(1, 0));
        let Request::SetChain { chain } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("expected SetChain");
        };
        assert_eq!(chain, vec![au.clone(), gain.clone(), limiter.clone()]);

        // Add another built-in effect and verify the unavailable slot stays lossless.
        app_action(&mut app, Action::Add(EffectKind::Gate));
        let Request::SetChain { chain } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("expected SetChain");
        };
        assert_eq!(chain[0], au);
        assert_eq!(chain.len(), 4);

        // Remove an unrelated effect (Limiter at index 2) and verify the unavailable slot stays lossless.
        app_action(&mut app, Action::Remove(2));
        let Request::SetChain { chain } = rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("expected SetChain");
        };
        assert_eq!(chain[0], au);
        assert_eq!(chain[1], gain);
        assert_eq!(chain.len(), 3);
    }
}
