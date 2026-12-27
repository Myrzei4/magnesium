use crate::{
    edit, image,
    lang::{tf, tr},
    look::{self, icon},
    shell, App,
};
use eframe::egui::{self, *};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    center: Pos2,
    size: Vec2,
    angle: f32,
}

impl Frame {
    fn axes(&self) -> [Vec2; 2] {
        let u = Vec2::angled(self.angle);
        [u, u.rot90() * -1.0]
    }

    fn corners(&self) -> [Pos2; 4] {
        let [u, v] = self.axes();
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(a, b)| self.center + u * self.size.x * a + v * self.size.y * b)
    }

    fn local(&self, p: Pos2) -> Vec2 {
        let [u, v] = self.axes();
        let d = p - self.center;
        vec2(d.dot(u), d.dot(v))
    }

    fn holds(&self, p: Pos2) -> bool {
        let d = self.local(p).abs();
        d.x <= self.size.x / 2.0 && d.y <= self.size.y / 2.0
    }

    fn between(a: Pos2, b: Pos2, angle: f32) -> Self {
        let mut frame = Self { center: a + (b - a) / 2.0, size: Vec2::ZERO, angle };
        frame.size = frame.local(b).abs() * 2.0;
        frame
    }

    fn scaled(&self, k: f32) -> Self {
        Self { center: (self.center.to_vec2() * k).to_pos2(), size: self.size * k, angle: self.angle }
    }

    fn crosses(&self, other: &Self) -> bool {
        let apart = |axis: Vec2| {
            let span = |f: &Self| f.corners().iter().map(|c| c.to_vec2().dot(axis)).fold((f32::MAX, f32::MIN), |s, v| (s.0.min(v), s.1.max(v)));
            let (a, b) = (span(self), span(other));
            a.1 < b.0 || b.1 < a.0
        };
        !self.axes().into_iter().chain(other.axes()).any(apart)
    }
}

fn hull(mut points: Vec<Pos2>) -> Vec<Pos2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let half = |points: &mut dyn Iterator<Item = &Pos2>| {
        let mut out: Vec<Pos2> = vec![];
        for p in points {
            while let [.., a, b] = out[..] {
                if (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(*p);
        }
        out.pop();
        out
    };
    let mut all = half(&mut points.iter());
    all.extend(half(&mut points.iter().rev()));
    all
}

fn tight(points: &[Pos2]) -> Frame {
    let mut best: Option<Frame> = None;
    for i in 0..points.len() {
        let side = points[(i + 1) % points.len()] - points[i];
        if side.length() < 0.01 {
            continue;
        }
        let mut angle = side.angle().rem_euclid(std::f32::consts::FRAC_PI_2);
        if angle > std::f32::consts::FRAC_PI_4 {
            angle -= std::f32::consts::FRAC_PI_2;
        }
        let frame = Frame { center: Pos2::ZERO, size: Vec2::ZERO, angle };
        let (mut low, mut high) = (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN));
        for p in points {
            let at = frame.local(*p);
            (low, high) = (low.min(at), high.max(at));
        }
        let ([u, v], middle, size) = (frame.axes(), (low + high) / 2.0, high - low);
        if best.is_none_or(|b| size.x * size.y < b.size.x * b.size.y) {
            best = Some(Frame { center: (u * middle.x + v * middle.y).to_pos2(), size, angle });
        }
    }
    best.unwrap_or(Frame { center: points.first().copied().unwrap_or_default(), size: Vec2::ZERO, angle: 0.0 })
}

fn detect(photo: &ColorImage) -> Vec<Frame> {
    let [w, h] = photo.size;
    if w < 16 || h < 16 {
        return vec![];
    }
    let step = w.max(h).div_ceil(700).max(1);
    let (sw, sh) = (w / step, h / step);
    let mut small = vec![[0i32; 3]; sw * sh];
    for (i, out) in small.iter_mut().enumerate() {
        for n in 0..step * step {
            let p = photo[(i % sw * step + n % step, i / sw * step + n / step)];
            *out = [out[0] + p.r() as i32, out[1] + p.g() as i32, out[2] + p.b() as i32];
        }
        *out = out.map(|v| v / (step * step) as i32);
    }
    let edge = (sw.min(sh) / 60).max(1);
    let on_edge = |i: usize| i % sw < edge || i % sw >= sw - edge || i / sw < edge || i / sw >= sh - edge;
    let rim: Vec<_> = (0..small.len()).filter(|i| on_edge(*i)).map(|i| small[i]).collect();
    let median = |mut v: Vec<i32>| {
        v.sort_unstable();
        v[v.len() / 2]
    };
    let back = [0, 1, 2].map(|c| median(rim.iter().map(|p| p[c]).collect()));
    let away = |p: &[i32; 3]| (0..3).map(|c| (p[c] - back[c]).abs()).max().unwrap_or(0);
    let limit = (median(rim.iter().map(away).collect()) * 5).clamp(18, 60);
    let mut mask: Vec<bool> = small.iter().map(|p| away(p) > limit).collect();
    let around = |mask: &[bool], i: usize, reach: usize, want: bool| {
        let (x, y) = (i % sw, i / sw);
        (y.saturating_sub(reach)..(y + reach + 1).min(sh)).any(|y| mask[y * sw + x.saturating_sub(reach)..y * sw + (x + reach + 1).min(sw)].contains(&want))
    };
    for (reach, grow) in [(1, false), (1, true)] {
        let old = mask.clone();
        for (i, m) in mask.iter_mut().enumerate() {
            *m = if grow { around(&old, i, reach, true) } else { !around(&old, i, reach, false) };
        }
    }
    let mut parts: Vec<(Vec<Pos2>, Frame)> = vec![];
    for start in 0..mask.len() {
        if !mask[start] {
            continue;
        }
        let (mut stack, mut rows, mut count) = (vec![start], std::collections::BTreeMap::<usize, (usize, usize)>::new(), 0);
        mask[start] = false;
        while let Some(i) = stack.pop() {
            let (x, y) = (i % sw, i / sw);
            count += 1;
            let row = rows.entry(y).or_insert((x, x));
            *row = (row.0.min(x), row.1.max(x));
            for ny in y.saturating_sub(1)..(y + 2).min(sh) {
                for nx in x.saturating_sub(1)..(x + 2).min(sw) {
                    if std::mem::take(&mut mask[ny * sw + nx]) {
                        stack.push(ny * sw + nx);
                    }
                }
            }
        }
        if count * 2000 > sw * sh {
            let points = rows.iter().flat_map(|(y, (a, b))| [(*a, *y), (*b + 1, *y), (*a, *y + 1), (*b + 1, *y + 1)]).map(|(x, y)| pos2(x as f32, y as f32)).collect();
            let points = hull(points);
            let frame = tight(&points);
            parts.push((points, frame));
        }
    }
    let shrink = |f: &Frame| Frame { size: f.size * 0.96, ..*f };
    while let Some((a, b)) = (0..parts.len()).flat_map(|a| (a + 1..parts.len()).map(move |b| (a, b))).find(|&(a, b)| shrink(&parts[a].1).crosses(&shrink(&parts[b].1))) {
        let other = parts.swap_remove(b);
        let points = hull([std::mem::take(&mut parts[a].0), other.0].concat());
        parts[a] = (points.clone(), tight(&points));
    }
    let (sheet, least) = ((sw * sh) as f32, sw.min(sh) as f32 * 0.08);
    let mut found: Vec<Frame> = parts.into_iter().map(|p| p.1).filter(|f| f.size.min_elem() > least && (0.015..0.95).contains(&(f.size.x * f.size.y / sheet))).collect();
    found.sort_by(|a, b| (a.center.y - a.size.y / 2.0).total_cmp(&(b.center.y - b.size.y / 2.0)));
    let mut ordered = vec![];
    while !found.is_empty() {
        let line = found[0].center.y;
        let (mut row, rest): (Vec<_>, Vec<_>) = found.into_iter().partition(|f| (f.center.y - line).abs() < f.size.y / 2.0);
        row.sort_by(|a, b| a.center.x.total_cmp(&b.center.x));
        ordered.extend(row);
        found = rest;
    }
    ordered.into_iter().map(|f| {
        let inset = (f.size.min_elem() * 0.006).max(0.6);
        Frame { size: f.size - Vec2::splat(inset * 2.0), angle: if f.angle.to_degrees().abs() < 0.15 { 0.0 } else { f.angle }, ..f }.scaled(step as f32)
    }).collect()
}

fn cut(photo: &ColorImage, frame: &Frame) -> ColorImage {
    let size = frame.size.round().max(Vec2::splat(1.0));
    let [u, v] = frame.axes();
    let corner = frame.center.to_vec2() - u * size.x / 2.0 - v * size.y / 2.0;
    let corner = if frame.angle == 0.0 { corner.round() } else { corner };
    let mut out = ColorImage::filled([size.x as usize, size.y as usize], Color32::WHITE);
    edit::rows(&mut out, |y, row| {
        for (x, p) in row.iter_mut().enumerate() {
            *p = edit::sample(photo, corner + u * (x as f32 + 0.5) + v * (y as f32 + 0.5));
        }
    });
    out
}

type Opened = (ColorImage, Vec2, Vec<Frame>);

enum Grip {
    Corner { fixed: Pos2 },
    Move { from: Pos2, center: Pos2 },
    New { from: Pos2 },
}

pub struct Scans {
    path: PathBuf,
    turns: u8,
    loading: mpsc::Receiver<Result<Opened, String>>,
    sheet: Option<(TextureHandle, Vec2)>,
    frames: Vec<Frame>,
    chosen: Option<usize>,
    grip: Option<Grip>,
    undo: Vec<Vec<Frame>>,
    zoom: f32,
    pan: Vec2,
    saving: Option<mpsc::Receiver<Result<Vec<PathBuf>, String>>>,
}

fn save(path: &Path, turns: u8, frames: &[Frame], size: Vec2) -> Result<Vec<PathBuf>, String> {
    let sheet = image::full(path, turns, None).map_err(|e| tf!("снимок не прочитан: {}", e.message()))?;
    if sheet.size != [size.x as usize, size.y as usize] {
        return Err(tr("файл снимка изменился, пока его правили").into());
    }
    frames.iter().map(|f| {
        let bytes = image::encode(&cut(&sheet, f), true, path).map_err(|e| e.message())?;
        crate::write_copy(path, tr("фото"), "jpg", &bytes)
    }).collect()
}

impl App {
    pub fn start_scans(&mut self, (f, p): (usize, usize), ctx: &Context) {
        let photo = &self.folders[f].photos[p];
        let (path, turns, screen) = (photo.path.clone(), photo.turns, self.images.screen.clone());
        let (tx, loading) = mpsc::channel();
        let (file, repaint) = (path.clone(), ctx.clone());
        thread::spawn(move || {
            let load = || {
                let shown = image::Decoder::new()?.load(&file, 2048)?;
                let size = if turns % 2 == 1 { shown.source_size.yx() } else { shown.source_size };
                let shown = image::turn(shown, turns);
                let k = size.x / shown.size[0] as f32;
                let frames = detect(&shown).iter().map(|f| f.scaled(k)).collect();
                Ok((image::for_screen(shown, screen.as_deref().map(|s| &s[..])), size, frames))
            };
            let _ = tx.send(load().map_err(|e: windows::core::Error| e.message()));
            repaint.request_repaint();
        });
        self.scans = Some(Scans { path, turns, loading, sheet: None, frames: vec![], chosen: None, grip: None, undo: vec![], zoom: 1.0, pan: Vec2::ZERO, saving: None });
        (self.error, self.info) = (None, None);
        self.view(true);
        (self.shown, self.fade) = (None, None);
    }

    pub fn run_scans(&mut self, ctx: &Context) -> bool {
        let Some(mut job) = self.scans.take() else { return false };
        if ctx.input(|i| i.viewport().close_requested()) && job.saving.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        if let Some(result) = job.saving.as_ref().map(|rx| rx.try_recv()).filter(|r| *r != Err(mpsc::TryRecvError::Empty)) {
            job.saving = None;
            match result.unwrap_or_else(|_| Err(tr("ошибка в программе").into())) {
                Ok(saved) => {
                    for copy in saved.iter().rev() {
                        self.show_copy(&job.path, copy.clone(), false, true);
                    }
                    self.view(false);
                    self.say(Ok(tf!("Сохранено фото: {}. Лист остался как был", saved.len())));
                    return false;
                }
                Err(e) => self.say(Err(tf!("Фото не сохранено: {}", e))),
            }
        }
        if job.sheet.is_none() {
            match job.loading.try_recv() {
                Ok(Ok((shown, size, frames))) => {
                    let texture = ctx.load_texture("scan", shown, TextureOptions::LINEAR);
                    (job.sheet, job.frames) = (Some((texture, size)), frames);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    self.say(Err(tr("Этот файл не открывается, править нечего").into()));
                    self.view(true);
                    return false;
                }
            }
        }
        let leave = keys(ctx, &mut job) | bar(ctx, &mut job);
        let area = canvas(ctx, &mut job);
        tools(ctx, &mut job, area);
        self.toast(ctx, area, true);
        self.images.submit();
        if leave {
            self.view(true);
            ctx.request_repaint();
        } else {
            self.scans = Some(job);
        }
        true
    }
}

impl Scans {
    fn remember(&mut self) {
        self.undo.push(self.frames.clone());
    }

    fn drop_chosen(&mut self) {
        if let Some(i) = self.chosen.take().filter(|i| *i < self.frames.len()) {
            self.remember();
            self.frames.remove(i);
        }
    }

    fn back(&mut self) {
        if let Some(old) = self.undo.pop() {
            (self.frames, self.chosen, self.grip) = (old, None, None);
        }
    }

    fn save(&mut self, ctx: &Context) {
        let Some((_, size)) = &self.sheet else { return };
        if self.frames.is_empty() || self.saving.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.saving = Some(rx);
        let (path, turns, frames, size, ctx) = (self.path.clone(), self.turns, self.frames.clone(), *size, ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(save(&path, turns, &frames, size));
            ctx.request_repaint();
        });
    }
}

fn keys(ctx: &Context, job: &mut Scans) -> bool {
    if job.saving.is_some() || job.grip.is_some() {
        return false;
    }
    let pressed = |k| ctx.input(|i| i.key_pressed(k));
    let command = ctx.input(|i| i.modifiers.command);
    if command && pressed(Key::S) {
        job.save(ctx);
    } else if command && pressed(Key::Z) {
        job.back();
    } else if pressed(Key::Delete) || pressed(Key::Backspace) {
        job.drop_chosen();
    } else if pressed(Key::Escape) {
        return job.chosen.take().is_none();
    }
    false
}

fn bar(ctx: &Context, job: &mut Scans) -> bool {
    let mut leave = false;
    let enabled = job.saving.is_none();
    let name = crate::file_name(&job.path);
    shell::work_bar(ctx, "scans", enabled, |ui| {
        let hint = tr("Каждое фото станет отдельным файлом рядом, лист не изменится");
        if look::primary(ui, !job.frames.is_empty(), &tf!("Сохранить фото: {}", job.frames.len())).on_hover_text(hint).clicked() {
            job.save(ui.ctx());
        }
        ui.add_space(8.0);
        if ui.add_enabled_ui(!job.undo.is_empty(), |ui| look::icon_button(ui, icon::UNDO, tr("Отменить"), "Ctrl+Z")).inner.clicked() {
            job.back();
        }
        if job.saving.is_some() {
            ui.label(RichText::new(tr("Сохраняю…")).color(look::secondary()));
            ui.spinner();
        }
    }, |ui| {
        leave = look::icon_button(ui, icon::BACK, tr("Закончить"), "Esc").clicked();
        ui.label(RichText::new(tr("Разрезать скан")).font(look::strong(14.0)));
        ui.label(RichText::new(name).color(look::secondary()));
    });
    leave
}

fn tools(ctx: &Context, job: &mut Scans, area: Rect) {
    if job.sheet.is_none() || job.saving.is_some() {
        return;
    }
    shell::bottom_pill(ctx, "scan tools", area, |ui| {
        ui.add_space(8.0);
        let Some(i) = job.chosen.filter(|i| *i < job.frames.len()) else {
            let hint = if job.frames.is_empty() { tr("Отдельных фото не нашлось. Обведите каждое рамкой") } else { tr("Щёлкните рамку, чтобы поправить. Пропущенное фото обведите") };
            ui.label(RichText::new(hint).color(look::secondary()));
            ui.add_space(8.0);
            return;
        };
        ui.label(RichText::new(tr("Наклон")).color(look::secondary()));
        let mut angle = job.frames[i].angle.to_degrees();
        let slider = ui.add(Slider::new(&mut angle, -45.0..=45.0).fixed_decimals(1).suffix("°"));
        slider.widget_info(|| WidgetInfo::slider(true, angle as f64, tr("Наклон")));
        if slider.drag_started() || slider.changed() && !slider.dragged() {
            job.undo.push(job.frames.clone());
        }
        if slider.changed() {
            job.frames[i].angle = angle.to_radians();
        }
        look::divider(ui);
        if look::icon_button(ui, icon::DELETE, tr("Удалить рамку"), "Delete").clicked() {
            job.drop_chosen();
        }
        ui.add_space(4.0);
    });
}

fn canvas(ctx: &Context, job: &mut Scans) -> Rect {
    CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
        let Some((texture, size)) = job.sheet.clone() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new(tr("Ищу фото на листе…")).color(look::secondary())));
            return;
        };
        let area = ui.max_rect();
        let response = ui.interact(area, ui.id().with("scans"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, tr("Лист с фото")));
        let side = response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle);
        let base = crate::fit(size, shell::above_pill(area), 1.0 / ui.ctx().pixels_per_point());
        let place = edit::magnify(ui, (&mut job.zoom, &mut job.pan), &response, area, base, if side { response.drag_delta() } else { Vec2::ZERO });
        let k = place.width() / size.x;
        let spot = |p: Pos2| ((p - place.min) / k).to_pos2();
        let on_screen = |p: Pos2| place.min + p.to_vec2() * k;
        let sheet = Rect::from_min_size(Pos2::ZERO, size);
        let under = |frames: &[Frame], p: Pos2| (0..frames.len()).filter(|i| frames[*i].holds(p)).min_by(|a, b| frames[*a].size.x.total_cmp(&frames[*b].size.x));
        let corner = |job: &Scans, p: Pos2| {
            let frame = job.frames.get(job.chosen?)?;
            let all = frame.corners();
            (0..4).find(|i| (all[*i] - p).length() * k < 12.0).map(|i| all[(i + 2) % 4])
        };
        if job.saving.is_none() {
            if response.drag_started_by(PointerButton::Primary) {
                if let Some(from) = ui.input(|i| i.pointer.press_origin()).map(spot) {
                    let grip = match (corner(job, from), under(&job.frames, from)) {
                        (Some(fixed), _) => Grip::Corner { fixed },
                        (None, Some(i)) => {
                            job.chosen = Some(i);
                            Grip::Move { from, center: job.frames[i].center }
                        }
                        _ => Grip::New { from },
                    };
                    job.remember();
                    if let Grip::New { from } = grip {
                        job.frames.push(Frame { center: from, size: Vec2::ZERO, angle: 0.0 });
                        job.chosen = Some(job.frames.len() - 1);
                    }
                    job.grip = Some(grip);
                }
            } else if response.clicked() {
                job.chosen = response.interact_pointer_pos().and_then(|p| under(&job.frames, spot(p)));
            }
            if let (Some(grip), Some(i), Some(mouse)) = (&job.grip, job.chosen, response.interact_pointer_pos().map(spot)) {
                let mouse = sheet.clamp(mouse);
                let frame = &mut job.frames[i];
                match grip {
                    Grip::Corner { fixed } | Grip::New { from: fixed } => *frame = Frame::between(*fixed, mouse, frame.angle),
                    Grip::Move { from, center } => frame.center = sheet.clamp(*center + (mouse - *from)),
                }
            }
            if job.grip.is_some() && !ui.input(|i| i.pointer.primary_down()) {
                job.grip = None;
                if job.chosen.is_some_and(|i| job.frames[i].size.min_elem() * k < 12.0) {
                    job.back();
                }
            }
        }
        let painter = ui.painter().with_clip_rect(area);
        painter.image(texture.id(), place, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        for (i, frame) in job.frames.iter().enumerate() {
            let chosen = job.chosen == Some(i);
            let line: Vec<_> = frame.corners().map(on_screen).into();
            let fill = look::accent().gamma_multiply(if chosen { 0.18 } else { 0.08 });
            painter.add(Shape::convex_polygon(line.clone(), fill, Stroke::new(if chosen { 3.0_f32 } else { 2.0 }, look::accent())));
            if chosen {
                for p in &line {
                    painter.circle(*p, 6.0, Color32::WHITE, Stroke::new(2.0_f32, look::accent()));
                }
            }
            painter.circle_filled(on_screen(frame.center), 13.0, Color32::from_black_alpha(170));
            painter.text(on_screen(frame.center), Align2::CENTER_CENTER, i + 1, FontId::proportional(14.0), Color32::WHITE);
        }
        if let Some(mouse) = response.hover_pos().map(spot) {
            let icon = if corner(job, mouse).is_some() { CursorIcon::Grab } else if under(&job.frames, mouse).is_some() { CursorIcon::Move } else { CursorIcon::Crosshair };
            ui.ctx().set_cursor_icon(icon);
        }
    }).response.rect
}

#[cfg(test)]
pub fn sheet_of(size: [usize; 2], back: Color32, photos: &[(Pos2, Vec2, f32)]) -> ColorImage {
    let mut sheet = ColorImage::filled(size, back);
    for (n, &(center, side, degrees)) in photos.iter().enumerate() {
        let frame = Frame { center, size: side, angle: degrees.to_radians() };
        for y in 0..size[1] {
            for x in 0..size[0] {
                let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
                if frame.holds(p) {
                    let at = frame.local(p) + side / 2.0;
                    let wave = ((at.x / 9.0).sin() * 40.0 + (at.y / 13.0).cos() * 40.0) as i32;
                    sheet[(x, y)] = Color32::from_rgb((60 + n as i32 * 40 + wave.abs()) as u8, (90 + wave / 2) as u8, (120 - wave / 2) as u8);
                }
            }
        }
    }
    sheet
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_straightens() {
        let photos = [(pos2(300.0, 260.0), vec2(400.0, 280.0), 3.0), (pos2(800.0, 280.0), vec2(300.0, 420.0), -7.0), (pos2(420.0, 760.0), vec2(500.0, 330.0), 0.0)];
        for back in [Color32::from_rgb(250, 249, 246), Color32::from_rgb(12, 12, 14)] {
            let mut sheet = sheet_of([1100, 1000], back, &photos);
            for i in 0..30 {
                sheet[(1000 + i % 5, 900 + i / 5)] = Color32::GRAY;
            }
            let found = detect(&sheet);
            assert_eq!(found.len(), 3, "{found:?}");
            for (f, (center, size, angle)) in found.iter().zip(photos) {
                assert!((f.center - center).length() < 4.0 && (f.size - size).abs().max_elem() < 12.0 && (f.angle.to_degrees() - angle).abs() < 0.6, "{f:?}");
            }
            let piece = cut(&sheet, &found[1]);
            let bare = piece.pixels.iter().filter(|p| (p.r() as i32 - back.r() as i32).abs() < 6 && (p.b() as i32 - back.b() as i32).abs() < 6).count();
            assert!(bare * 500 < piece.pixels.len(), "по краям остался фон: {bare}");
        }
        assert!(detect(&ColorImage::filled([500, 400], Color32::WHITE)).is_empty());
        assert!(detect(&ColorImage::filled([3, 3], Color32::WHITE)).is_empty());
        let flat = Frame { center: pos2(20.0, 15.0), size: vec2(20.0, 10.0), angle: 0.0 };
        let sheet = ColorImage::new([40, 30], (0..1200).map(|i| Color32::from_rgb((i % 40) as u8, (i / 40) as u8, 0)).collect());
        let piece = cut(&sheet, &flat);
        assert_eq!((piece.size, piece[(0, 0)], piece[(19, 9)]), ([20, 10], sheet[(10, 10)], sheet[(29, 19)]));
        let dragged = Frame::between(pos2(10.0, 10.0), pos2(30.0, 25.0), 0.3);
        assert!(dragged.corners().iter().any(|c| (*c - pos2(30.0, 25.0)).length() < 0.01));
    }
}
