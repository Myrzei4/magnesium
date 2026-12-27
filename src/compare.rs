use crate::{
    file_name, fit,
    lang::{tf, tr},
    look::{self, icon, icon_button},
    shell, App, Size,
};
use eframe::egui::{self, *};
use std::path::PathBuf;

impl App {
    pub fn start_compare(&mut self, group: &[(usize, usize)]) {
        if let [a, b] = *group {
            if self.no_video(group) {
                return;
            }
            self.compare = Some([self.path(a), self.path(b)]);
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
            (self.error, self.info) = (None, None);
        }
    }

    pub fn run_compare(&mut self, ctx: &Context) -> bool {
        let Some(pair) = self.compare.clone() else { return false };
        let places = pair.each_ref().map(|path| self.place_of(path));
        let [Some(a), Some(b)] = places else {
            self.compare = None;
            return false;
        };
        let mut close = self.asking.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        shell::work_bar(ctx, "compare bar", true, |_| {}, |ui| {
            close |= icon_button(ui, icon::BACK, tr("К папке"), "Esc").clicked();
            ui.label(RichText::new(tr("Сравнение")).font(look::strong(14.0)));
            ui.label(RichText::new(tr("Колесо приближает оба, двойной щелчок показывает 1:1")).color(look::secondary()));
        });
        let area = CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
            let all = ui.max_rect();
            let (left, right) = all.split_left_right_at_fraction(0.5);
            let panes = [left.with_max_x(left.right() - 1.0), right.with_min_x(right.left() + 1.0)];
            let bodies = panes.map(|r| r.with_max_y(r.bottom() - 48.0));
            let hits = [0, 1].map(|i| ui.interact(bodies[i], ui.id().with(("pane", i)), Sense::click_and_drag()));
            let lead = hits.iter().position(|r| r.dragged()).or(hits.iter().position(|r| r.hovered())).unwrap_or(0);
            for i in [lead, 1 - lead] {
                self.pane(ui, &pair[i], [a, b][i], &hits[i], bodies[i], i == lead);
                self.caption(ui, [a, b][i], panes[i].with_min_y(bodies[i].bottom()));
            }
            all
        }).inner;
        self.toast(ctx, area, false);
        self.ask(ctx);
        if close {
            self.compare = None;
            (self.zoom, self.pan) = (1.0, Vec2::ZERO);
            ctx.request_repaint();
        }
        self.images.submit();
        true
    }

    pub fn place_of(&self, path: &PathBuf) -> Option<(usize, usize)> {
        self.folders.iter().enumerate().find_map(|(f, x)| Some((f, x.photos.iter().position(|p| p.path == *path)?)))
    }

    fn pane(&mut self, ui: &mut Ui, path: &PathBuf, (f, p): (usize, usize), hit: &Response, area: Rect, lead: bool) {
        let turns = self.folders[f].photos[p].turns;
        let screen = self.images.get(path, Size::Screen);
        let Some(image) = screen.clone().unwrap_or_else(|| self.images.get(path, Size::Thumb).flatten()) else {
            let text = if screen.is_some() { tr("Не удалось открыть файл") } else { tr("Загрузка…") };
            ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), look::secondary());
            return;
        };
        let (size, ppp) = (image.turned(turns), ui.ctx().pixels_per_point());
        let base = fit(size, area.shrink(8.0), f32::INFINITY);
        let actual = (size.x / ppp / base.width()).max(1.0);
        let goal = (hit.double_clicked() && screen.is_some()).then(|| if self.zoom > 1.0 { 1.0 } else { actual });
        let kept = (self.zoom, self.pan);
        let rect = self.pan_zoom(ui, hit, area, base, goal.filter(|_| lead), if lead { hit.drag_delta() } else { Vec2::ZERO });
        if !lead {
            (self.zoom, self.pan) = kept;
        }
        let image = if screen.is_some() { self.sharpest(path, image, rect.size() * ppp).0 } else { image };
        crate::draw(&ui.painter().with_clip_rect(area), &image.texture, rect, turns, 1.0);
    }

    fn caption(&mut self, ui: &mut Ui, at: (usize, usize), rect: Rect) {
        let photo = &self.folders[at.0].photos[at.1];
        let (name, starred, path) = (file_name(&photo.path), photo.starred, photo.path.clone());
        let size = self.images.get(&path, Size::Screen).flatten().map(|i| i.turned(photo.turns));
        let layout = Layout::right_to_left(Align::Center);
        let mut ui = ui.new_child(UiBuilder::new().id_salt(&path).max_rect(rect.shrink2(vec2(12.0, 8.0))).layout(layout));
        ui.spacing_mut().item_spacing.x = 4.0;
        if icon_button(&mut ui, icon::DELETE, &tf!("Удалить в корзину: {}", name), "").clicked() {
            self.asking = Some(vec![path]);
        }
        let (glyph, word) = if starred { (icon::STARRED, tf!("Убрать звёздочку: {}", name)) } else { (icon::STAR, tf!("Отметить звёздочкой: {}", name)) };
        if look::toggle(&mut ui, glyph, &word, "", starred).clicked() {
            self.toggle_star(&[at]);
        }
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
            let size = size.map_or(String::new(), |s| format!("{} × {}", s.x, s.y));
            ui.label(RichText::new(size).color(look::secondary()));
            ui.label(name);
        });
    }
}
