use crate::{
    image,
    lang::{tf, tr},
    look::{self, icon},
    ora,
    sketch::{self, How, Saved},
    App,
};
use eframe::egui::{self, emath::Rot2, *};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
};

const PREVIEW: u32 = 2048;
const LEAST: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tone {
    exposure: f32,
    contrast: f32,
    shadows: f32,
    lights: f32,
    warmth: f32,
    tint: f32,
    color: f32,
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

impl Tone {
    fn curves(&self) -> [[f32; 256]; 3] {
        let part = |v: f32| v / 100.0;
        let (warmth, tint) = (part(self.warmth) * 0.35, part(self.tint) * 0.25);
        [warmth, -tint, -warmth].map(|shift| {
            let gain = (part(self.exposure) * 2.0 + shift).exp2();
            std::array::from_fn(|i| {
                let mut y = to_srgb((to_linear(i as f32 / 255.0) * gain).min(1.0));
                let k = |v: f32| if v > 0.0 { 2.0 } else { 0.9 } * v;
                y += k(part(self.shadows)) * y * (1.0 - y) * (1.0 - y);
                y -= k(-part(self.lights)) * y * y * (1.0 - y);
                let c = part(self.contrast);
                let to = if c > 0.0 { y * y * (3.0 - 2.0 * y) } else { 0.25 + y * 0.5 };
                lerp(y..=to, c.abs()) * 255.0
            })
        })
    }

    fn apply(&self, image: &mut ColorImage) {
        if *self == Self::default() {
            return;
        }
        let curves = self.curves();
        let color = 1.0 + self.color / 100.0;
        rows(image, |_, row| {
            for p in row {
                let [r, g, b, a] = if p.a() == 255 { p.to_array() } else { p.to_srgba_unmultiplied() };
                let v = [curves[0][r as usize], curves[1][g as usize], curves[2][b as usize]];
                let gray = v[0] * 0.2126 + v[1] * 0.7152 + v[2] * 0.0722;
                let [r, g, b] = v.map(|v| (gray + (v - gray) * color).round().clamp(0.0, 255.0) as u8);
                *p = if a == 255 { Color32::from_rgb(r, g, b) } else { Color32::from_rgba_unmultiplied(r, g, b, a) };
            }
        });
    }

    fn auto(image: &ColorImage) -> Self {
        let mut counts = [0usize; 256];
        for p in &image.pixels {
            counts[(p.r() as usize * 54 + p.g() as usize * 183 + p.b() as usize * 19) >> 8] += 1;
        }
        let level = |share: f32| {
            let (mut sum, goal) = (0, (image.pixels.len() as f32 * share) as usize);
            counts.iter().position(|n| { sum += n; sum > goal }).unwrap_or(255) as f32 / 255.0
        };
        let (dark, light) = (level(0.01), level(0.99));
        let calm = ((0.8 - level(0.5)) / 0.3).clamp(0.0, 1.0);
        let exposure = (to_linear(0.97) / to_linear(light.max(0.05))).log2().clamp(0.0, 1.0) * calm;
        let middle = to_srgb((to_linear(level(0.5)) * exposure.exp2()).min(1.0));
        Self {
            exposure: (exposure * 50.0).round(),
            contrast: ((dark - 0.02) * 120.0).clamp(0.0, 25.0).round(),
            shadows: ((0.4 - middle) * 200.0).clamp(0.0, 50.0).round(),
            color: 8.0,
            ..Self::default()
        }
    }
}

fn rows(image: &mut ColorImage, work: impl Fn(usize, &mut [Color32]) + Sync) {
    let [w, h] = image.size;
    let part = h.div_ceil(thread::available_parallelism().map_or(1, |n| n.get())).max(1);
    thread::scope(|s| {
        for (i, rows) in image.pixels.chunks_mut((w * part).max(1)).enumerate() {
            let work = &work;
            s.spawn(move || rows.chunks_mut(w).enumerate().for_each(|(y, row)| work(i * part + y, row)));
        }
    });
}

const SHAPES: [(&str, Option<f32>); 6] =
    [("Свободно", None), ("Как снимок", Some(0.0)), ("1:1", Some(1.0)), ("4:3", Some(4.0 / 3.0)), ("3:2", Some(1.5)), ("16:9", Some(16.0 / 9.0))];

#[derive(Clone, Copy, Debug, PartialEq)]
struct Change {
    tone: Tone,
    angle: f32,
    crop: Rect,
    shape: usize,
    flipped: bool,
}

impl Change {
    fn new(size: Vec2) -> Self {
        Self { tone: Tone::default(), angle: 0.0, crop: Rect::from_center_size(Pos2::ZERO, size), shape: 0, flipped: false }
    }

    fn ratio(&self, size: Vec2) -> Option<f32> {
        let own = size.x / size.y;
        let r = match SHAPES[self.shape].1? {
            0.0 => own,
            r if own < 1.0 => 1.0 / r,
            r => r,
        };
        Some(if self.flipped { 1.0 / r } else { r })
    }

    fn frame(&self, size: Vec2) -> Rect {
        let turn = Rot2::from_angle(self.angle.to_radians());
        let half = size * 0.475;
        let center = (turn * (turn.inverse() * self.crop.center().to_vec2()).clamp(-half, half)).to_pos2();
        let center = if fits(self.crop, size, self.angle) { self.crop.center() } else { center };
        let sized = |k: f32| Rect::from_center_size(center, self.crop.size() * k);
        sized(most(|k| fits(sized(k), size, self.angle)))
    }

    fn output(&self, size: Vec2) -> [usize; 2] {
        let s = self.frame(size).size().round();
        [s.x.max(1.0) as usize, s.y.max(1.0) as usize]
    }

    fn render(&self, mut photo: ColorImage) -> ColorImage {
        self.tone.apply(&mut photo);
        let [w, h] = photo.size;
        let size = vec2(w as f32, h as f32);
        let frame = self.frame(size);
        let [ow, oh] = self.output(size);
        if self.angle == 0.0 {
            if [ow, oh] == photo.size {
                return photo;
            }
            let from = (frame.min + size / 2.0).round();
            let (x, y) = ((from.x.max(0.0) as usize).min(w - ow), (from.y.max(0.0) as usize).min(h - oh));
            let pixels = (y..y + oh).flat_map(|y| &photo.pixels[y * w + x..][..ow]).copied().collect();
            return ColorImage::new([ow, oh], pixels);
        }
        let back = Rot2::from_angle(-self.angle.to_radians());
        let mut out = ColorImage::filled([ow, oh], Color32::TRANSPARENT);
        rows(&mut out, |y, row| {
            for (x, p) in row.iter_mut().enumerate() {
                let at = frame.min.to_vec2() + vec2(x as f32 + 0.5, y as f32 + 0.5);
                *p = sample(&photo, back * at + size / 2.0);
            }
        });
        out
    }
}

fn sample(photo: &ColorImage, at: Vec2) -> Color32 {
    let [w, h] = photo.size;
    let at = at - Vec2::splat(0.5);
    let (left, top) = (at.x.floor(), at.y.floor());
    let weights = |t: f32| {
        let (t2, t3) = (t * t, t * t * t);
        [-0.5 * t + t2 - 0.5 * t3, 1.0 - 2.5 * t2 + 1.5 * t3, 0.5 * t + 2.0 * t2 - 1.5 * t3, -0.5 * t2 + 0.5 * t3]
    };
    let (wx, wy) = (weights(at.x - left), weights(at.y - top));
    let near = |v: f32, i: usize, side: usize| (v as i64 + i as i64 - 1).clamp(0, side as i64 - 1) as usize;
    let mut sum = [0.0_f32; 4];
    for (j, wy) in wy.iter().enumerate() {
        let row = near(top, j, h) * w;
        for (i, wx) in wx.iter().enumerate() {
            let c = photo.pixels[row + near(left, i, w)].to_array();
            for (s, v) in sum.iter_mut().zip(c) {
                *s += v as f32 * wx * wy;
            }
        }
    }
    let a = sum[3].round().clamp(0.0, 255.0);
    let [r, g, b] = [sum[0], sum[1], sum[2]].map(|v| v.round().clamp(0.0, a) as u8);
    Color32::from_rgba_premultiplied(r, g, b, a as u8)
}

fn fits(r: Rect, size: Vec2, angle: f32) -> bool {
    let back = Rot2::from_angle(-angle.to_radians());
    let half = size / 2.0 + Vec2::splat(0.01);
    [r.min, r.max, r.right_top(), r.left_bottom()].into_iter().all(|p| (back * p.to_vec2()).abs().x <= half.x && (back * p.to_vec2()).abs().y <= half.y)
}

fn most(good: impl Fn(f32) -> bool) -> f32 {
    if good(1.0) {
        return 1.0;
    }
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        *if good(middle) { &mut low } else { &mut high } = middle;
    }
    low
}

type Grip = (f32, f32);

fn pull(start: Rect, (gx, gy): Grip, by: Vec2, ratio: Option<f32>, size: Vec2, angle: f32) -> Rect {
    if (gx, gy) == (0.0, 0.0) {
        let turn = Rot2::from_angle(angle.to_radians());
        let half = start.size() / 2.0;
        let (a, b) = (turn.inverse() * half, turn.inverse() * vec2(half.x, -half.y));
        let room = (size / 2.0 - a.abs().max(b.abs())).max(Vec2::ZERO);
        let center = (turn.inverse() * (start.center() + by).to_vec2()).clamp(-room, room);
        return Rect::from_center_size((turn * center).to_pos2(), start.size());
    }
    let (w, h) = (start.width(), start.height());
    let anchor = start.center() - vec2(gx * w, gy * h) / 2.0;
    let sized = |w: f32, h: f32| Rect::from_center_size(anchor + vec2(gx * w, gy * h) / 2.0, vec2(w, h));
    let mut to = vec2((w + gx * by.x).max(LEAST.min(w)), (h + gy * by.y).max(LEAST.min(h)));
    if let Some(r) = ratio {
        to = match (gx, gy) {
            (_, 0.0) => vec2(to.x, to.x / r),
            (0.0, _) => vec2(to.y * r, to.y),
            _ => vec2(to.x.max(to.y * r), to.x.max(to.y * r) / r),
        };
        let k = most(|k| { let s = lerp(vec2(w, h)..=to, k); fits(sized(s.x, s.y), size, angle) });
        let s = lerp(vec2(w, h)..=to, k);
        return sized(s.x, s.y);
    }
    let nw = lerp(w..=to.x, most(|k| fits(sized(lerp(w..=to.x, k), h.min(to.y)), size, angle)));
    let nh = lerp(h.min(to.y)..=to.y, most(|k| fits(sized(nw, lerp(h.min(to.y)..=to.y, k)), size, angle)));
    sized(nw, nh)
}

type Opened = (ColorImage, Vec2);

pub struct Edit {
    path: PathBuf,
    turns: u8,
    loading: mpsc::Receiver<Result<Opened, String>>,
    base: Option<Arc<ColorImage>>,
    size: Vec2,
    plain: Option<TextureHandle>,
    toned: Option<TextureHandle>,
    shown: Tone,
    job: Option<(Tone, mpsc::Receiver<ColorImage>)>,
    now: Change,
    undo: Vec<Change>,
    redo: Vec<Change>,
    held: bool,
    grip: Option<(Grip, Rect, Pos2)>,
    asking: bool,
    leaving: bool,
    quit: bool,
    saving: Option<mpsc::Receiver<Result<Saved, String>>>,
}

impl Edit {
    fn new(path: PathBuf, turns: u8, ctx: &Context) -> Self {
        let (tx, loading) = mpsc::channel();
        let (file, ctx) = (path.clone(), ctx.clone());
        thread::spawn(move || {
            let load = || {
                let photo = image::Decoder::new()?.load(&file, PREVIEW)?;
                let size = if turns % 2 == 1 { photo.source_size.yx() } else { photo.source_size };
                Ok((image::turn(photo, turns), size))
            };
            let _ = tx.send(load().map_err(|e: windows::core::Error| e.message()));
            ctx.request_repaint();
        });
        let now = Change::new(Vec2::splat(1.0));
        Self {
            path, turns, loading, base: None, size: Vec2::splat(1.0), plain: None, toned: None, shown: Tone::default(), job: None, now,
            undo: vec![], redo: vec![], held: false, grip: None, asking: false, leaving: false, quit: false, saving: None,
        }
    }

    fn unsaved(&self) -> bool {
        self.base.is_some() && (self.now.tone != Tone::default() || self.now.angle != 0.0 || self.now.frame(self.size) != Rect::from_center_size(Pos2::ZERO, self.size))
    }

    fn set(&mut self, next: Change) {
        if next == self.now {
            return;
        }
        if !self.held {
            self.undo.push(self.now);
            self.redo.clear();
        }
        (self.held, self.now) = (true, next);
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(change) = from.pop() {
            to.push(std::mem::replace(&mut self.now, change));
        }
    }

    fn refresh(&mut self, ctx: &Context, screen: &crate::Screen) {
        let put = |image| ctx.load_texture("edit", image, TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear)));
        if let Some((tone, rx)) = &self.job {
            match rx.try_recv() {
                Ok(image) => {
                    let texture = put(image);
                    if *tone == Tone::default() {
                        self.plain = Some(texture.clone());
                    }
                    (self.toned, self.shown) = (Some(texture), *tone);
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.job = None,
            }
        }
        let Some(base) = &self.base else { return };
        let tone = if self.plain.is_none() { Tone::default() } else { self.now.tone };
        if self.plain.is_some() && tone == self.shown {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.job = Some((tone, rx));
        let (base, screen, ctx) = (base.clone(), screen.clone(), ctx.clone());
        thread::spawn(move || {
            let mut image = (*base).clone();
            tone.apply(&mut image);
            let _ = tx.send(image::for_screen(image, screen.as_deref().map(|s| &s[..])));
            ctx.request_repaint();
        });
    }

    fn save(&mut self, ctx: &Context, how: How) {
        self.asking = false;
        if self.saving.is_some() || !self.unsaved() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.saving = Some(rx);
        let (path, turns, size, change, ctx) = (self.path.clone(), self.turns, self.size, self.now, ctx.clone());
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let copy = save_copy(&path, turns, size, &change)?;
                Ok(sketch::deliver(&path, copy, &how))
            }));
            let _ = tx.send(result.unwrap_or_else(|_| Err(tr("ошибка в программе").into())));
            ctx.request_repaint();
        });
    }
}

fn save_copy(path: &Path, turns: u8, size: Vec2, change: &Change) -> Result<PathBuf, String> {
    let photo = image::full(path, turns, None).map_err(|e| tf!("снимок не прочитан: {}", e.message()))?;
    if photo.size != [size.x as usize, size.y as usize] {
        return Err(tr("файл снимка изменился, пока его правили").into());
    }
    sketch::write_photo(path, &change.render(photo), tr("правка"))
}

impl App {
    pub fn start_edit(&mut self, (f, p): (usize, usize), ctx: &Context) {
        let photo = &self.folders[f].photos[p];
        self.edit = Some(Edit::new(photo.path.clone(), photo.turns, ctx));
        (self.error, self.info) = (None, None);
        self.view(true);
        (self.shown, self.fade) = (None, None);
    }

    pub fn run_edit(&mut self, ctx: &Context) -> bool {
        let Some(mut edit) = self.edit.take() else { return false };
        if ctx.input(|i| i.viewport().close_requested()) && (edit.unsaved() || edit.saving.is_some()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            edit.quit = true;
            (edit.asking, edit.leaving) = (edit.saving.is_none(), true);
        }
        let mut leave = false;
        match edit.saving.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(Ok(saved))) => {
                self.show_saved(&edit.path, saved);
                leave = true;
            }
            Some(Ok(Err(e))) => {
                self.say(Err(tf!("Фото не сохранено: {}", e)));
                (edit.saving, edit.quit) = (None, false);
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => edit.saving = None,
            _ => {}
        }
        if edit.base.is_none() {
            match edit.loading.try_recv() {
                Ok(Ok((base, size))) => {
                    (edit.base, edit.size, edit.now) = (Some(Arc::new(base)), size, Change::new(size));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    self.say(Err(tr("Этот файл не открывается, править нечего").into()));
                    leave = true;
                }
            }
        }
        if !leave {
            edit.held &= ctx.input(|i| i.pointer.any_down());
            edit.refresh(ctx, &self.images.screen);
            leave = edit_keys(ctx, &mut edit);
            leave |= self.edit_bar(ctx, &mut edit);
            edit_panel(ctx, &mut edit);
            edit_area(ctx, &mut edit);
            leave |= self.edit_question(ctx, &mut edit);
            self.images.submit();
        }
        if leave {
            if edit.quit {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            self.view(true);
            ctx.request_repaint();
        } else {
            self.edit = Some(edit);
        }
        true
    }

    fn edit_bar(&mut self, ctx: &Context, edit: &mut Edit) -> bool {
        let mut leave = false;
        let bar = egui::Frame::NONE.fill(look::PAGE).inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 8 });
        TopBottomPanel::bottom("edit").frame(bar).show(ctx, |ui| {
            ui.add_enabled_ui(edit.saving.is_none() && !edit.asking, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(-8.0);
                    if look::icon_button(ui, icon::BACK, tr("Закончить"), "Esc").clicked() {
                        leave = leave_edit(edit);
                    }
                    ui.add_space(12.0);
                    for (back, glyph, name, hint) in [(true, icon::UNDO, tr("Отменить"), "Ctrl+Z"), (false, icon::REDO, tr("Вернуть"), "Ctrl+Y")] {
                        let ready = if back { !edit.undo.is_empty() } else { !edit.redo.is_empty() };
                        if ui.add_enabled_ui(ready, |ui| look::icon_button(ui, glyph, name, hint)).inner.clicked() {
                            edit.step(back);
                        }
                    }
                    ui.add_space(12.0);
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let main = Button::new(RichText::new(tr("Сохранить")).color(look::PAGE)).fill(look::TEXT);
                        if ui.add_enabled(edit.unsaved(), main).on_hover_text("Ctrl+S").clicked() {
                            (edit.asking, edit.leaving) = (true, false);
                        }
                        if edit.saving.is_some() {
                            ui.label(RichText::new(tr("Сохраняю…")).color(look::SECONDARY));
                            ui.spinner();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                            ui.label(crate::file_name(&edit.path));
                            if edit.base.is_some() {
                                let [w, h] = edit.now.output(edit.size);
                                ui.label(RichText::new(format!("{w} × {h}")).color(look::SECONDARY));
                            }
                            match &self.error {
                                Some(e) => ui.colored_label(look::DANGER, e),
                                None => ui.label(RichText::new(tr("Держите пробел, чтобы увидеть, как было")).color(look::MUTED)),
                            };
                        });
                    });
                });
            });
        });
        leave
    }

    fn edit_question(&mut self, ctx: &Context, edit: &mut Edit) -> bool {
        if !edit.asking {
            return false;
        }
        let mut leave = false;
        let frame = egui::Frame::NONE.fill(look::CARD).stroke(Stroke::new(1.0_f32, look::HAIRLINE)).corner_radius(16).inner_margin(24);
        let modal = Modal::new(Id::new("keep edit")).frame(frame).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(RichText::new(tr("Как сохранить фото?")).size(18.0));
            ui.add_space(12.0);
            if sketch::choice(ui, tr("Отдельной копией"), tr("Рядом появится новое фото, оригинал не изменится")).clicked() {
                edit.save(ctx, How::Copy);
            }
            if !ora::is_ora(&edit.path) {
                ui.add_space(8.0);
                if sketch::choice(ui, tr("Вместо оригинала"), tr(sketch::REPLACE)).clicked() {
                    edit.save(ctx, How::Replace(self.window));
                }
            }
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if edit.leaving && ui.button(tr("Не сохранять")).clicked() {
                    leave = true;
                }
                if ui.button(tr("Править дальше")).on_hover_text("Esc").clicked() {
                    (edit.asking, edit.quit) = (false, false);
                }
            });
        });
        if modal.should_close() {
            (edit.asking, edit.quit) = (false, false);
        }
        leave
    }
}

fn leave_edit(edit: &mut Edit) -> bool {
    (edit.asking, edit.leaving) = (edit.unsaved(), true);
    !edit.asking
}

fn edit_keys(ctx: &Context, edit: &mut Edit) -> bool {
    if edit.asking || edit.saving.is_some() || edit.held {
        return false;
    }
    let pressed = |k| ctx.input(|i| i.key_pressed(k));
    let (command, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
    if command && pressed(Key::S) {
        (edit.asking, edit.leaving) = (edit.unsaved(), false);
    } else if command && (pressed(Key::Z) || pressed(Key::Y)) {
        edit.step(pressed(Key::Z) && !shift);
    } else if pressed(Key::Escape) {
        return leave_edit(edit);
    }
    false
}

fn slider(ui: &mut Ui, name: &str, value: &mut f32, limit: f32, digits: usize, unit: &str) {
    let row = Layout::left_to_right(Align::Center);
    let title = ui.allocate_ui_with_layout(vec2(ui.available_width(), 20.0), row, |ui| {
        ui.spacing_mut().interact_size.y = 20.0;
        let title = ui.label(RichText::new(name).color(look::SECONDARY));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let text = if *value == 0.0 { RichText::new(format!("0{unit}")).color(look::MUTED) } else { RichText::new(format!("{value:+.digits$}{unit}")) };
            ui.spacing_mut().button_padding = vec2(4.0, 0.0);
            if ui.add(Button::new(text).frame_when_inactive(false)).on_hover_text(tr("Щёлкните, чтобы вернуть ноль")).clicked() {
                *value = 0.0;
            }
        });
        title
    });
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = ui.available_width();
        ui.spacing_mut().interact_size.y = 20.0;
        let step = 0.1_f64.powi(digits as i32);
        ui.add(Slider::new(value, -limit..=limit).step_by(step).show_value(false)).labelled_by(title.inner.id);
    });
}

fn edit_panel(ctx: &Context, edit: &mut Edit) {
    let frame = egui::Frame::NONE.fill(look::PAGE).inner_margin(Margin { left: 16, right: 16, top: 12, bottom: 12 });
    SidePanel::right("edit tools").frame(frame).resizable(false).exact_width(288.0).show(ctx, |ui| {
        if edit.asking || edit.saving.is_some() || edit.base.is_none() {
            ui.disable();
        }
        let mut next = edit.now;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
            let title = |ui: &mut Ui, name: &str| {
                ui.label(RichText::new(name).size(16.0));
                ui.add_space(4.0);
            };
            title(ui, tr("Кадр"));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().button_padding = vec2(8.0, 4.0);
                for (i, (name, ratio)) in SHAPES.into_iter().enumerate() {
                    let on = next.shape == i;
                    let text = RichText::new(tr(name)).color(if on { look::TEXT } else { look::SECONDARY });
                    let button = ui.add(Button::selectable(on, text).min_size(vec2(0.0, look::ROW)));
                    let button = if ratio.is_some_and(|r| r != 1.0) { button.on_hover_text(tr("Ещё один щелчок ставит рамку на бок")) } else { button };
                    if button.clicked() {
                        next.flipped = on && !next.flipped;
                        next.shape = i;
                        if let Some(r) = next.ratio(edit.size) {
                            let w = edit.size.x.min(edit.size.y * r);
                            next.crop = Rect::from_center_size(Pos2::ZERO, vec2(w, w / r));
                        }
                    }
                }
            });
            ui.add_space(8.0);
            slider(ui, tr("Горизонт"), &mut next.angle, 15.0, 1, "°");
            ui.add_space(16.0);
            title(ui, tr("Свет"));
            let auto = ui.add_sized(vec2(ui.available_width(), look::ROW), Button::new(tr("Улучшить")));
            if auto.on_hover_text(tr("Подобрать свет по снимку. Потом можно поправить ползунками")).clicked() {
                if let Some(base) = &edit.base {
                    next.tone = Tone { warmth: next.tone.warmth, tint: next.tone.tint, ..Tone::auto(base) };
                }
            }
            ui.add_space(4.0);
            let tone = &mut next.tone;
            for (name, value) in [(tr("Яркость"), &mut tone.exposure), (tr("Контраст"), &mut tone.contrast), (tr("Тени"), &mut tone.shadows), (tr("Светлые места"), &mut tone.lights)] {
                slider(ui, name, value, 100.0, 0, "");
            }
            ui.add_space(16.0);
            title(ui, tr("Цвет"));
            for (name, value) in [(tr("Теплота"), &mut tone.warmth), (tr("Оттенок"), &mut tone.tint), (tr("Насыщенность"), &mut tone.color)] {
                slider(ui, name, value, 100.0, 0, "");
            }
            ui.add_space(16.0);
            let reset = |ui: &mut Ui| ui.add_sized(vec2(ui.available_width(), look::ROW), Button::new(tr("Сбросить всё")));
            if ui.add_enabled_ui(edit.unsaved(), reset).inner.clicked() {
                next = Change::new(edit.size);
            }
        });
        edit.set(next);
    });
}

fn edit_area(ctx: &Context, edit: &mut Edit) {
    CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
        let Some(texture) = edit.toned.clone() else {
            ui.centered_and_justified(|ui| ui.label(RichText::new(tr("Загрузка…")).color(look::SECONDARY)));
            return;
        };
        let area = ui.max_rect();
        let response = ui.interact(area, ui.id().with("crop"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, tr("Рамка обрезки")));
        let turn = Rot2::from_angle(edit.now.angle.to_radians());
        let half = edit.size / 2.0;
        let bounds = (turn * half).abs().max((turn * vec2(half.x, -half.y)).abs()) * 2.0;
        let place = crate::fit(bounds, area.shrink(24.0), 1.0 / ui.ctx().pixels_per_point());
        let k = place.width() / bounds.x;
        let on_screen = |p: Pos2| place.center() + p.to_vec2() * k;
        let frame = edit.now.frame(edit.size);
        let shown = Rect::from_min_max(on_screen(frame.min), on_screen(frame.max));

        let grip_at = |p: Pos2| {
            let side = |v: f32, a: f32, b: f32| if (v - a).abs() < 12.0 && (v - a).abs() <= (v - b).abs() { -1.0 } else if (v - b).abs() < 12.0 { 1.0 } else { 0.0 };
            shown.expand(12.0).contains(p).then(|| (side(p.x, shown.left(), shown.right()), side(p.y, shown.top(), shown.bottom())))
        };
        let ready = !edit.asking && edit.saving.is_none();
        if response.drag_started_by(PointerButton::Primary) && ready {
            let from = ui.input(|i| i.pointer.press_origin());
            edit.grip = from.and_then(|p| Some((grip_at(p)?, frame, p)));
        }
        if let (Some((grip, start, from)), Some(mouse)) = (edit.grip, response.interact_pointer_pos()) {
            let crop = pull(start, grip, (mouse - from) / k, edit.now.ratio(edit.size), edit.size, edit.now.angle);
            if crop != start || edit.held {
                edit.set(Change { crop, ..edit.now });
            }
        }
        if !response.dragged() {
            edit.grip = None;
        }
        if let Some(grip) = edit.grip.map(|g| g.0).or_else(|| grip_at(response.hover_pos()?)).filter(|_| ready) {
            ui.ctx().set_cursor_icon(match grip {
                (0.0, 0.0) => CursorIcon::Move,
                (_, 0.0) => CursorIcon::ResizeHorizontal,
                (0.0, _) => CursorIcon::ResizeVertical,
                (x, y) if x == y => CursorIcon::ResizeNwSe,
                _ => CursorIcon::ResizeNeSw,
            });
        }

        let frame = edit.now.frame(edit.size);
        let shown = Rect::from_min_max(on_screen(frame.min), on_screen(frame.max));
        let before = ready && ui.input(|i| i.key_down(Key::Space));
        let texture = if before { edit.plain.clone().unwrap_or(texture) } else { texture };
        let mut mesh = Mesh::with_texture(texture.id());
        mesh.indices = vec![0, 1, 2, 0, 2, 3];
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let pos = on_screen((turn * (half * vec2(x, y))).to_pos2());
            mesh.vertices.push(epaint::Vertex { pos, uv: pos2((x + 1.0) / 2.0, (y + 1.0) / 2.0), color: Color32::WHITE });
        }
        let painter = ui.painter().with_clip_rect(area);
        painter.add(mesh);
        if before {
            return;
        }
        let dim = Color32::from_black_alpha(170);
        for r in [
            Rect::from_min_max(area.min, pos2(area.right(), shown.top())),
            Rect::from_min_max(pos2(area.left(), shown.bottom()), area.max),
            Rect::from_min_max(pos2(area.left(), shown.top()), shown.left_bottom()),
            Rect::from_min_max(shown.right_top(), pos2(area.right(), shown.bottom())),
        ] {
            painter.rect_filled(r, 0.0, dim);
        }
        let tilting = edit.held && edit.grip.is_none() && edit.undo.last().is_some_and(|u| u.angle != edit.now.angle);
        let cells = if tilting { 12 } else { 3 };
        let thin = Stroke::new(1.0_f32, Color32::from_white_alpha(70));
        for i in 1..cells {
            let t = i as f32 / cells as f32;
            painter.hline(shown.x_range(), lerp(shown.y_range().min..=shown.y_range().max, t), thin);
            painter.vline(lerp(shown.x_range().min..=shown.x_range().max, t), shown.y_range(), thin);
        }
        painter.rect_stroke(shown, 0.0, Stroke::new(1.0_f32, Color32::WHITE), StrokeKind::Middle);
        let thick = Stroke::new(3.0_f32, Color32::WHITE);
        let arm = 20.0_f32.min(shown.width() / 3.0).min(shown.height() / 3.0);
        for (corner, x, y) in [(shown.left_top(), 1.0, 1.0), (shown.right_top(), -1.0, 1.0), (shown.right_bottom(), -1.0, -1.0), (shown.left_bottom(), 1.0, -1.0)] {
            painter.line(vec![corner + vec2(x * arm, 0.0), corner, corner + vec2(0.0, y * arm)], thick);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: Vec2 = vec2(600.0, 400.0);

    #[test]
    fn frame_stays_inside() {
        let mut change = Change::new(SIZE);
        assert_eq!(change.frame(SIZE), change.crop);
        for angle in [-15.0, -3.3, 0.1, 8.0, 15.0] {
            change.angle = angle;
            let frame = change.frame(SIZE);
            assert!(fits(frame, SIZE, angle) && !fits(frame.scale_from_center(1.01), SIZE, angle), "{angle}: {frame}");
            assert!((frame.aspect_ratio() - 1.5).abs() < 0.001);
        }
        change.angle = 0.0;
        assert_eq!(change.frame(SIZE).size(), SIZE);
        change.crop = Rect::from_min_max(pos2(-300.0, -200.0), pos2(-250.0, -160.0));
        change.angle = 15.0;
        assert!(change.frame(SIZE).width() > 10.0 && fits(change.frame(SIZE), SIZE, 15.0));
    }

    #[test]
    fn pulling() {
        let start = Rect::from_center_size(Pos2::ZERO, vec2(200.0, 100.0));
        let near = |a: Rect, b: Rect| (a.min - b.min).length() < 0.1 && (a.max - b.max).length() < 0.1;
        let rect = |a: f32, b: f32, c: f32, d: f32| Rect::from_min_max(pos2(a, b), pos2(c, d));
        let got = pull(start, (1.0, 1.0), vec2(900.0, 30.0), None, SIZE, 0.0);
        assert!(near(got, rect(-100.0, -50.0, 300.0, 80.0)), "{got}");
        let got = pull(start, (-1.0, 0.0), vec2(500.0, 70.0), None, SIZE, 0.0);
        assert!(near(got, rect(84.0, -50.0, 100.0, 50.0)), "не меньше предела: {got}");
        let got = pull(start, (0.0, 0.0), vec2(-900.0, 20.0), None, SIZE, 0.0);
        assert!(near(got, rect(-300.0, -30.0, -100.0, 70.0)), "{got}");
        for angle in [0.0, 10.0, -15.0] {
            for grip in [(1.0, 1.0), (-1.0, 0.0), (0.0, 1.0), (0.0, 0.0), (1.0, -1.0)] {
                for by in [vec2(900.0, 900.0), vec2(-900.0, 40.0), vec2(-30.0, -30.0)] {
                    let got = pull(start, grip, by, Some(2.0), SIZE, angle);
                    assert!(fits(got, SIZE, angle) && (got.aspect_ratio() - 2.0).abs() < 0.01, "{angle} {grip:?} {by}: {got}");
                    assert!(fits(pull(start, grip, by, None, SIZE, angle), SIZE, angle));
                }
            }
        }
    }

    #[test]
    fn tone_is_sane() {
        let ramp = ColorImage::new([256, 1], (0..=255).map(Color32::from_gray).collect());
        let run = |tone: Tone| { let mut i = ramp.clone(); tone.apply(&mut i); i.pixels };
        assert_eq!(run(Tone::default()), ramp.pixels);
        for v in [-100.0, 100.0] {
            let d = Tone::default();
            for tone in [Tone { exposure: v, ..d }, Tone { contrast: v, ..d }, Tone { shadows: v, ..d }, Tone { lights: v, ..d }, Tone { warmth: v, ..d }, Tone { tint: v, ..d }, Tone { shadows: v, lights: -v, contrast: v, ..d }] {
                let out = run(tone);
                assert!(out.windows(2).all(|p| p[0].r() <= p[1].r() && p[0].g() <= p[1].g() && p[0].b() <= p[1].b()), "{tone:?}");
                assert!(out != ramp.pixels);
            }
        }
        let at = |tone: Tone, i: usize| run(tone)[i];
        let d = Tone::default();
        assert!(at(Tone { exposure: 50.0, ..d }, 100).r() > 125 && at(Tone { shadows: 80.0, ..d }, 50).r() > 80 && at(Tone { shadows: 80.0, ..d }, 240).r() < 243);
        assert!(at(Tone { lights: -80.0, ..d }, 200).r() < 180 && at(Tone { warmth: 50.0, ..d }, 128).r() > at(Tone { warmth: 50.0, ..d }, 128).b());
        let mut one = ColorImage::new([2, 1], vec![Color32::from_rgb(200, 60, 30), Color32::from_rgba_unmultiplied(200, 60, 30, 128)]);
        Tone { color: -100.0, ..d }.apply(&mut one);
        let [r, g, b, _] = one.pixels[0].to_array();
        assert!(r == g && g == b && one.pixels[1].a() == 128);
        let dark = ColorImage::new([256, 1], (0..=255).map(|i| Color32::from_gray(i / 3)).collect());
        assert!(Tone::auto(&dark).exposure > 40.0 && Tone::auto(&ramp).exposure < 5.0 && Tone::auto(&ramp).contrast < 5.0);
        let snow = ColorImage::new([256, 1], (0..=255).map(|i| Color32::from_gray(170 + i / 6)).collect());
        assert!(Tone::auto(&snow).exposure < 10.0, "светлое не пересвечивается");
        let _ = Tone::auto(&ColorImage::filled([4, 4], Color32::BLACK)).curves();
    }

    #[test]
    fn render_and_save() {
        let color = |x: f32, y: f32| [x / 3.0, y / 2.0, 90.0];
        let photo = ColorImage::new([600, 400], (0..240_000).map(|i| { let [r, g, b] = color((i % 600) as f32 + 0.5, (i / 600) as f32 + 0.5); Color32::from_rgb(r as u8, g as u8, b as u8) }).collect());
        let mut change = Change::new(SIZE);
        assert!(change.render(photo.clone()).pixels == photo.pixels);
        change.crop = Rect::from_min_max(pos2(-290.0, -190.0), pos2(-90.0, 10.0));
        let cut = change.render(photo.clone());
        assert!(cut.size == [200, 200] && cut[(0, 0)] == photo[(10, 10)] && cut[(199, 199)] == photo[(209, 209)]);
        change = Change { angle: 7.0, ..Change::new(SIZE) };
        let out = change.render(photo.clone());
        let frame = change.frame(SIZE);
        assert_eq!(out.size, change.output(SIZE));
        for (x, y) in [(0, 0), (out.size[0] - 1, 0), (out.size[0] / 2, out.size[1] / 2), (3, out.size[1] - 1)] {
            let at = Rot2::from_angle(-7.0_f32.to_radians()) * (frame.min.to_vec2() + vec2(x as f32 + 0.5, y as f32 + 0.5)) + SIZE / 2.0;
            let (want, got) = (color(at.x, at.y), out[(x, y)].to_array());
            assert!(want.iter().zip(got).all(|(w, g)| (w - 0.5 - g as f32).abs() < 2.0) && got[3] == 255, "{x} {y}: {want:?} {got:?}");
        }
        let dir = std::env::temp_dir().join(format!("viewer-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.jpg");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/shot.jpg"), &path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let size = vec2(64.0, 48.0);
        let change = Change { crop: Rect::from_min_max(pos2(-32.0, -24.0), pos2(0.0, 0.0)), ..Change::new(size) };
        let copy = save_copy(&path, 1, size, &change).unwrap();
        assert_eq!((crate::file_name(&copy).as_str(), image::full(&copy, 0, None).unwrap().size), ("shot (правка).jpg", [32, 24]));
        let decoder = image::Decoder::new().unwrap();
        assert_eq!(image::date(Some(&decoder), &copy), image::date(Some(&decoder), &path));
        assert!(save_copy(&path, 0, size, &change).is_err() && std::fs::read(&path).unwrap() == before);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
