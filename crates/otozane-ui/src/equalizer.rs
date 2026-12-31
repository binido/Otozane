use crate::{app::App, theme, widgets};
use egui::{Color32, Pos2, Rect, Stroke, Ui, pos2};
use otozane_core::{SAMPLE_RATE, effects::eq};

const COLORS: [u32; eq::BANDS] = [
    0x62c5ff, 0x59e2b4, 0xffd064, 0xff8585, 0xc6a0ff, 0x80e4ef, 0xffa967, 0xf198ce, 0xb6df67,
    0x96aaff, 0xff969f, 0x72dfd1, 0xf9e982, 0xd49dee, 0x97d4ff, 0xffb89a,
];

#[derive(Clone)]
struct View {
    selected: usize,
    before: bool,
    after: bool,
    expanded: bool,
    dragging: bool,
}

struct Plot(Rect);

impl Plot {
    fn x(&self, hz: f32) -> f32 {
        self.0.left() + self.0.width() * (hz / 20.0).log10() / 3.0
    }

    fn y(&self, db: f32) -> f32 {
        self.0.center().y - self.0.height() * db.clamp(-24.0, 24.0) / 48.0
    }

    fn values(&self, pos: Pos2) -> (f32, f32) {
        let p = self.0.clamp(pos);
        let hz = 20.0 * 1000f32.powf((p.x - self.0.left()) / self.0.width());
        let db = (self.0.center().y - p.y) * 48.0 / self.0.height();
        (hz.round().clamp(20.0, 20000.0), (db * 10.0).round() / 10.0)
    }

    fn point(&self, b: &[f32]) -> Pos2 {
        pos2(self.x(b[1]), self.y(if has_gain(b) { b[2] } else { 0.0 }))
    }
}

fn has_gain(b: &[f32]) -> bool {
    matches!(b[0].round() as i32, 1..=3)
}

fn new_band_frequency(active: &[usize], bands: &[[f32; 4]]) -> f32 {
    if active.is_empty() {
        return 1000.0;
    }
    (0..=32)
        .map(|k| 20.0 * 1000f32.powf(k as f32 / 32.0))
        .max_by(|a, b| {
            let distance = |f: f32| {
                active
                    .iter()
                    .map(|&j| (bands[j][1] / f).ln().abs())
                    .fold(f32::INFINITY, f32::min)
            };
            distance(*a).total_cmp(&distance(*b))
        })
        .expect("the frequency grid is nonempty")
}

pub fn editor(
    app: &App,
    ui: &mut Ui,
    id: u64,
    values: &[f32],
    changes: &mut Vec<(&'static str, f32)>,
) {
    let key = ui.make_persistent_id(("eq", id));
    let mut view = ui.data_mut(|d| d.get_temp::<View>(key)).unwrap_or(View {
        selected: 0,
        before: true,
        after: true,
        expanded: false,
        dragging: false,
    });
    let mut params = values.to_vec();
    let bands = params.as_chunks_mut::<4>().0;
    let active: Vec<_> = (0..eq::BANDS)
        .filter(|&j| bands[j][0].round() != 0.0)
        .collect();
    if !active.contains(&view.selected) {
        view.selected = active.first().copied().unwrap_or(0);
    }
    let empty = bands.iter().position(|b| b[0].round() == 0.0);
    ui.horizontal_wrapped(|ui| {
        ui.weak(format!("{} / {} bands", active.len(), eq::BANDS));
        ui.toggle_value(&mut view.before, "Before")
            .on_hover_text("Spectrum entering this equalizer");
        ui.toggle_value(&mut view.after, "After")
            .on_hover_text("Spectrum leaving this equalizer");
        if ui
            .button(if view.expanded { "Compact" } else { "Expand" })
            .clicked()
        {
            view.expanded = !view.expanded;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::link(ui, "Reset")
                .on_hover_text("Reset all equalizer bands to their defaults")
                .clicked()
            {
                for (b, specs) in bands.iter_mut().zip(eq::PARAMS.as_chunks::<4>().0) {
                    for (v, s) in b.iter_mut().zip(specs) {
                        *v = s.default;
                    }
                }
            }
        });
    });
    let height = if view.expanded { 450.0 } else { 270.0 };
    let (outer, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::click_and_drag(),
    );
    let plot = Plot(Rect::from_min_max(
        outer.min + egui::vec2(38.0, 18.0),
        outer.max - egui::vec2(24.0, 30.0),
    ));
    let selected = view.selected;
    let hit = |pos: Pos2| {
        active
            .iter()
            .copied()
            .filter(|&j| plot.point(&bands[j]).distance(pos) <= 14.0)
            .min_by_key(|&j| (plot.point(&bands[j]).distance(pos) as i32, j != selected))
    };
    let mut add = None;
    if response.drag_started() {
        let target = ui.input(|i| i.pointer.press_origin()).and_then(hit);
        view.dragging = target.is_some();
        if let Some(j) = target {
            view.selected = j;
        }
    }
    if response.clicked()
        && let Some(pos) = response.interact_pointer_pos()
    {
        if let Some(j) = hit(pos) {
            view.selected = j;
        } else if response.double_clicked() && plot.0.contains(pos) {
            add = Some(plot.values(pos));
        }
    }
    if let Some(j) = response.hover_pos().and_then(hit) {
        let scroll = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta.y));
        if scroll != 0.0 {
            view.selected = j;
            bands[j][3] = (bands[j][3] * (scroll * 0.005).exp()).clamp(0.1, 10.0);
        }
    }
    if view.dragging
        && response.dragged()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let b = &mut bands[view.selected];
        let (hz, db) = plot.values(pos);
        b[1] = hz;
        if has_gain(b) {
            b[2] = db;
        }
    }
    if ui.is_rect_visible(outer) {
        let bins = if view.before || view.after {
            app.spectrum(id)
        } else {
            Vec::new()
        };
        draw(ui, outer, &plot, &view, bands, &bins);
    }
    response.on_hover_text(
        "Double-click to add a band. Drag a point to adjust it. Scroll over a point to change Q.",
    );
    ui.horizontal_wrapped(|ui| {
        if !active.is_empty() {
            egui::ComboBox::from_id_salt(key.with("band"))
                .width(78.0)
                .selected_text(format!("Band {}", view.selected + 1))
                .show_ui(ui, |ui| {
                    for &j in &active {
                        ui.selectable_value(&mut view.selected, j, format!("Band {}", j + 1));
                    }
                });
            let b = &mut bands[view.selected];
            egui::ComboBox::from_id_salt(key.with("filter"))
                .width(96.0)
                .selected_text(eq::TYPES[b[0].round() as usize])
                .show_ui(ui, |ui| {
                    for (n, name) in eq::TYPES.iter().enumerate().skip(1) {
                        ui.selectable_value(&mut b[0], n as f32, *name);
                    }
                });
            for k in 1..4 {
                let spec = &eq::PARAMS[view.selected * 4 + k];
                let enabled = k != 2 || has_gain(b);
                let speed = [0.0, b[1] * 0.005, 0.1, 0.01][k];
                ui.add_enabled(
                    enabled,
                    egui::DragValue::new(&mut b[k])
                        .speed(speed)
                        .range(spec.min..=spec.max)
                        .fixed_decimals(k - 1)
                        .prefix(if k == 3 { "Q " } else { "" })
                        .suffix(format!(" {}", spec.unit)),
                )
                .on_hover_text(spec.name);
            }
            if ui.button("Remove").clicked() {
                b[0] = 0.0;
            }
        }
        if ui
            .add_enabled(empty.is_some(), egui::Button::new("+ Band"))
            .clicked()
        {
            let hz = new_band_frequency(&active, bands);
            add = Some((hz.round(), 0.0));
        }
    });
    if let (Some(j), Some((hz, db))) = (empty, add) {
        bands[j] = [1.0, hz, db, 1.0];
        view.selected = j;
    }
    // Set frequency, gain and Q before enabling a reused slot.
    for j in 0..eq::BANDS {
        for k in [1, 2, 3, 0] {
            let idx = j * 4 + k;
            if params[idx] != values[idx] {
                changes.push((eq::PARAMS[idx].key, params[idx]));
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(key, view));
}

fn draw(ui: &Ui, outer: Rect, plot: &Plot, view: &View, bands: &[[f32; 4]], bins: &[[f32; 2]]) {
    let p = theme::current(ui.ctx());
    let painter = ui.painter_at(outer);
    painter.rect_filled(outer, 10.0, p.window);
    let rect = plot.0;
    let grid = Stroke::new(1.0, p.border);
    let label = |pos, text| {
        painter.text(
            pos,
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(11.0),
            p.text_weak,
        );
    };
    for db in (-24..=24).step_by(6) {
        let y = plot.y(db as f32);
        painter.hline(
            rect.x_range(),
            y,
            if db == 0 {
                Stroke::new(1.0, p.outline)
            } else {
                grid
            },
        );
        label(pos2(outer.left() + 17.0, y), db.to_string());
    }
    for f in [20, 50, 100, 200, 500, 1000, 2000, 5000, 10000, 20000] {
        let x = plot.x(f as f32);
        painter.vline(x, rect.y_range(), grid);
        if rect.width() > 360.0 || matches!(f, 20 | 100 | 500 | 2000 | 10000) {
            label(
                pos2(x, outer.bottom() - 12.0),
                if f >= 1000 {
                    format!("{}k", f / 1000)
                } else {
                    f.to_string()
                },
            );
        }
    }
    let sr = SAMPLE_RATE as f32;
    for (side, show) in [view.before, view.after].into_iter().enumerate() {
        if !show || bins.is_empty() {
            continue;
        }
        let mut points = Vec::new();
        for (i, pair) in bins.iter().enumerate().skip(1) {
            let f = i as f32 * sr / (2 * bins.len()) as f32;
            if f > 20000.0 {
                break;
            }
            let x = plot.x(f);
            let y = rect.bottom() - rect.height() * ((pair[side] + 90.0) / 90.0).clamp(0.0, 1.0);
            points.push(pos2(x, y));
        }
        let color = if side == 0 { p.outline } else { p.text };
        if side == 1 {
            let mut fill = egui::Mesh::default();
            for (i, &point) in points.iter().enumerate() {
                let base = i as u32 * 2;
                fill.colored_vertex(point, color.gamma_multiply(0.13));
                fill.colored_vertex(pos2(point.x, rect.bottom()), color.gamma_multiply(0.04));
                if i > 0 {
                    fill.add_triangle(base - 2, base - 1, base);
                    fill.add_triangle(base - 1, base, base + 1);
                }
            }
            painter.add(fill);
        }
        painter.add(egui::Shape::line(
            points,
            Stroke::new(
                if side == 0 { 1.0 } else { 1.5 },
                color.gamma_multiply(0.42),
            ),
        ));
    }
    let coefs: Vec<_> = bands.iter().filter_map(|b| eq::band_coefs(b, sr)).collect();
    let points = (0..=360)
        .map(|k| {
            let f = 20.0 * 1000f32.powf(k as f32 / 360.0);
            let db = coefs.iter().map(|c| c.response_db(f, sr)).sum();
            pos2(plot.x(f), plot.y(db))
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.2, p.accent)));
    // Paint the selected handle last so overlapping bands remain editable.
    for j in (0..eq::BANDS)
        .filter(|&j| j != view.selected)
        .chain([view.selected])
    {
        let b = &bands[j];
        if b[0].round() == 0.0 {
            continue;
        }
        let [_, r, g, blue] = COLORS[j].to_be_bytes();
        let color = Color32::from_rgb(r, g, blue);
        let center = plot.point(b);
        if j == view.selected {
            painter.circle_stroke(center, 15.0, Stroke::new(2.5, color));
        }
        painter.circle(center, 11.0, color, Stroke::new(1.5, Color32::BLACK));
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            j + 1,
            egui::FontId::proportional(12.0),
            Color32::BLACK,
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_band_starts_at_one_khz() {
        assert_eq!(super::new_band_frequency(&[], &[]), 1000.0);
    }
}
