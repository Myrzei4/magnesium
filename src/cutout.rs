use crate::{
    edit, graph, image,
    lang::{tf, tr},
    look::{self, icon},
    shell,
    sketch::{self, How},
    App,
};
use eframe::egui::{self, *};
use std::{
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
};

pub const WORK: u32 = 800;
const LINK: f32 = 30.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Frame(Rect),
    Stroke { keep: bool, radius: f32, points: Vec<Pos2> },
}

pub struct Cut {
    size: [usize; 2],
    soft: Vec<f32>,
    inner: Vec<[f32; 4]>,
    outer: Vec<[f32; 4]>,
}

fn hints(steps: &[Step], size: Vec2, [w, h]: [usize; 2]) -> Vec<Option<(bool, bool)>> {
    let k = w as f32 / size.x;
    let frame = steps.iter().rev().find_map(|s| if let Step::Frame(r) = s { Some(*r) } else { None });
    let inside = frame.map_or(Rect::from_min_max(pos2(1.0, 1.0), pos2(w as f32 - 1.0, h as f32 - 1.0)), |r| Rect::from_min_max(r.min * k, r.max * k));
    let mut out: Vec<_> = (0..w * h).map(|i| {
        let p = pos2((i % w) as f32 + 0.5, (i / w) as f32 + 0.5);
        (!inside.contains(p)).then_some((false, false))
    }).collect();
    for step in steps {
        let Step::Stroke { keep, radius, points } = step else { continue };
        let radius = (radius * k).max(0.75);
        for i in 0..points.len() {
            let (a, b) = (points[i.saturating_sub(1)] * k, points[i] * k);
            let area = Rect::from_two_pos(a, b).expand(radius);
            let span = |a: f32, b: f32, side: usize| (a.floor().max(0.0) as usize).min(side)..(b.ceil().max(0.0) as usize).min(side);
            for y in span(area.top(), area.bottom(), h) {
                for x in span(area.left(), area.right(), w) {
                    let p = pos2(x as f32 + 0.5, y as f32 + 0.5);
                    let way = b - a;
                    let t = if way.length_sq() > 0.0 { ((p - a).dot(way) / way.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
                    if (a + way * t - p).length() <= radius {
                        out[y * w + x] = Some((*keep, true));
                    }
                }
            }
        }
    }
    out
}

fn palette(cells: impl Iterator<Item = (usize, f32)>) -> Vec<f32> {
    let mut bins = vec![0.0_f32; 4096];
    cells.for_each(|(bin, weight)| bins[bin] += weight);
    for step in [1usize, 16, 256] {
        let old = bins.clone();
        for (i, v) in bins.iter_mut().enumerate() {
            let place = i / step % 16;
            let low = if place > 0 { old[i - step] } else { old[i] };
            let high = if place < 15 { old[i + step] } else { old[i] };
            *v = (low + 2.0 * old[i] + high) / 4.0;
        }
    }
    let total: f32 = bins.iter().sum::<f32>().max(1.0);
    bins.iter().map(|v| (v / total + 1e-6).ln()).collect()
}

fn tidy(mask: &mut [bool], fixed: &[Option<(bool, bool)>], w: usize) {
    let least = mask.len() / 1500;
    let mut seen = vec![false; mask.len()];
    for start in 0..mask.len() {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let (mut part, mut next) = (vec![start], 0);
        while next < part.len() {
            let i = part[next];
            next += 1;
            let around = [(i % w > 0).then(|| i - 1), (i % w + 1 < w).then_some(i + 1), i.checked_sub(w), (i + w < mask.len()).then_some(i + w)];
            for j in around.into_iter().flatten() {
                if mask[j] == mask[start] && !std::mem::replace(&mut seen[j], true) {
                    part.push(j);
                }
            }
        }
        if part.len() < least && !part.iter().any(|&i| fixed[i].is_some_and(|f| f.1)) {
            let to = !mask[start];
            part.into_iter().for_each(|i| mask[i] = to);
        }
    }
}

fn average(w: usize, h: usize, reach: usize, value: impl Fn(usize) -> [f32; 4]) -> Vec<[f32; 4]> {
    let mut sums = vec![[0.0_f64; 4]; (w + 1) * (h + 1)];
    for y in 0..h {
        let mut line = [0.0_f64; 4];
        for x in 0..w {
            let v = value(y * w + x);
            for c in 0..4 {
                line[c] += v[c] as f64;
                sums[(y + 1) * (w + 1) + x + 1][c] = sums[y * (w + 1) + x + 1][c] + line[c];
            }
        }
    }
    (0..w * h).map(|i| {
        let (x, y) = (i % w, i / w);
        let (l, r, t, b) = (x.saturating_sub(reach), (x + reach + 1).min(w), y.saturating_sub(reach), (y + reach + 1).min(h));
        let area = ((r - l) * (b - t)) as f64;
        std::array::from_fn(|c| ((sums[b * (w + 1) + r][c] - sums[t * (w + 1) + r][c] - sums[b * (w + 1) + l][c] + sums[t * (w + 1) + l][c]) / area) as f32)
    }).collect()
}

pub fn find(photo: &ColorImage, steps: &[Step], size: Vec2) -> Cut {
    let [w, h] = photo.size;
    let fixed = hints(steps, size, photo.size);
    let color = |i: usize| { let p = photo.pixels[i]; [p.r() as f32, p.g() as f32, p.b() as f32] };
    let apart = |i: usize, j: usize| { let (a, b) = (color(i), color(j)); (0..3).map(|c| (a[c] - b[c]).powi(2)).sum::<f32>() };
    let beside = |i: usize, (dx, dy): (i32, i32)| {
        let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
        (x >= 0 && x < w as i32 && y < h as i32).then(|| y as usize * w + x as usize)
    };
    let (mut sum, mut count) = (0.0_f64, 0.0_f64);
    for i in 0..w * h {
        for j in graph::STEPS.into_iter().filter_map(|s| beside(i, s)) {
            sum += apart(i, j) as f64;
            count += 1.0;
        }
    }
    let soft = 1.0 / (2.0 * (sum / count.max(1.0)).max(1.0)) as f32;
    let link: Vec<[i32; 4]> = (0..w * h).map(|i| std::array::from_fn(|d| {
        let far = if d < 2 { 1.0 } else { std::f32::consts::SQRT_2 };
        beside(i, graph::STEPS[d]).map_or(0, |j| (100.0 * LINK * (-soft * apart(i, j)).exp() / far) as i32 + 1)
    })).collect();
    let bin = |i: usize| { let p = photo.pixels[i]; (p.r() as usize >> 4) * 256 + (p.g() as usize >> 4) * 16 + (p.b() as usize >> 4) };

    let mut mask: Vec<bool> = fixed.iter().map(|f| f.is_none_or(|f| f.0)).collect();
    for _ in 0..5 {
        let side = |keep: bool| palette((0..w * h).filter(|&i| mask[i] == keep).map(|i| (bin(i), if fixed[i].is_some_and(|f| f.1) { 6.0 } else { 1.0 })));
        let (yes, no) = (side(true), side(false));
        let term: Vec<i32> = (0..w * h).map(|i| match fixed[i] {
            Some((keep, _)) => if keep { 1_000_000 } else { -1_000_000 },
            None => (100.0 * (yes[bin(i)] - no[bin(i)]).clamp(-12.0, 12.0)) as i32,
        }).collect();
        let next = graph::split(w, h, &term, &link);
        let same = next == mask;
        mask = next;
        if same {
            break;
        }
    }
    tidy(&mut mask, &fixed, w);
    let part = |v: bool| if v { 1.0 } else { 0.0 };
    let soft: Vec<f32> = average(w, h, 2, |i| [part(mask[i]), 0.0, 0.0, 0.0]).into_iter().map(|v| v[0]).collect();
    let near = |edge: f32| average(w, h, 6, |i| {
        if soft[i] != edge {
            return [0.0; 4];
        }
        let [r, g, b] = color(i);
        [r, g, b, 1.0]
    });
    let (inner, outer) = (near(1.0), near(0.0));
    Cut { size: photo.size, soft, inner, outer }
}

impl Cut {
    pub fn empty(&self) -> bool {
        self.soft.iter().all(|v| *v < 0.5)
    }

    pub fn alpha(&self, at: Vec2, pixel: Color32) -> (f32, Color32) {
        let [w, h] = self.size;
        let at = (at - Vec2::splat(0.5)).max(Vec2::ZERO);
        let (x, y) = ((at.x as usize).min(w - 1), (at.y as usize).min(h - 1));
        let (x1, y1) = ((x + 1).min(w - 1), (y + 1).min(h - 1));
        let (fx, fy) = ((at.x - x as f32).min(1.0), (at.y - y as f32).min(1.0));
        let v = |x: usize, y: usize| self.soft[y * w + x];
        let middle = lerp(lerp(v(x, y)..=v(x1, y), fx)..=lerp(v(x, y1)..=v(x1, y1), fx), fy);
        if middle <= 0.001 {
            return (0.0, pixel);
        }
        if middle >= 0.999 {
            return (1.0, pixel);
        }
        let plain = ((middle - 0.3) / 0.4).clamp(0.0, 1.0);
        let i = (if fy > 0.5 { y1 } else { y }) * w + if fx > 0.5 { x1 } else { x };
        let (a, b) = (self.inner[i], self.outer[i]);
        if a[3] == 0.0 || b[3] == 0.0 {
            return (plain, pixel);
        }
        let c = [pixel.r(), pixel.g(), pixel.b()].map(f32::from);
        let (a, b): ([f32; 3], [f32; 3]) = (std::array::from_fn(|n| a[n] / a[3]), std::array::from_fn(|n| b[n] / b[3]));
        let apart: f32 = (0..3).map(|n| (a[n] - b[n]).powi(2)).sum();
        let along = (0..3).map(|n| (c[n] - b[n]) * (a[n] - b[n])).sum::<f32>() / apart.max(1.0);
        let sure = ((apart.sqrt() - 25.0) / 45.0).clamp(0.0, 1.0);
        let along = ((along - 0.1) / 0.8).clamp(0.0, 1.0).clamp((2.0 * middle - 1.0).max(0.0), (2.0 * middle).min(1.0));
        let alpha = lerp(plain..=along, sure);
        if alpha <= 0.02 {
            return (0.0, pixel);
        }
        let own = |n: usize| lerp(c[n]..=lerp(a[n]..=((c[n] - (1.0 - alpha) * b[n]) / alpha).clamp(0.0, 255.0), alpha), sure).round() as u8;
        (alpha, Color32::from_rgb(own(0), own(1), own(2)))
    }

    pub fn apply(&self, photo: &mut ColorImage) {
        let [w, h] = photo.size;
        let k = vec2(self.size[0] as f32 / w as f32, self.size[1] as f32 / h as f32);
        crate::edit::rows(photo, |y, row| {
            for (x, p) in row.iter_mut().enumerate() {
                let (alpha, color) = self.alpha(vec2(x as f32 + 0.5, y as f32 + 0.5) * k, *p);
                if alpha < 1.0 {
                    let whole = p.a() as f32 / 255.0;
                    *p = if alpha == 0.0 { Color32::TRANSPARENT } else { Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (alpha * whole * 255.0).round() as u8) };
                }
            }
        });
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Frame,
    Keep,
    Drop,
}

struct Photo {
    small: ColorImage,
    shown: ColorImage,
    size: Vec2,
}

type Found = (Arc<Cut>, ColorImage, ColorImage);

struct Shown {
    steps: Vec<Step>,
    cut: Arc<Cut>,
    marked: TextureHandle,
    clean: TextureHandle,
}

pub struct Cutout {
    path: PathBuf,
    turns: u8,
    loading: mpsc::Receiver<Result<(Photo, ColorImage), String>>,
    photo: Option<Arc<Photo>>,
    plain: Option<TextureHandle>,
    steps: Vec<Step>,
    undone: Vec<Step>,
    job: Option<(Vec<Step>, mpsc::Receiver<Found>)>,
    done: Option<Shown>,
    tool: Tool,
    brush: f32,
    drawing: Option<Vec<Pos2>>,
    zoom: f32,
    pan: Vec2,
    result: bool,
    asking: bool,
    quit: bool,
    saving: Option<mpsc::Receiver<Result<PathBuf, String>>>,
}

fn texture(ctx: &Context, image: ColorImage) -> TextureHandle {
    ctx.load_texture("cutout", image, TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear)))
}

impl Cutout {
    fn new(path: PathBuf, turns: u8, screen: crate::Screen, ctx: &Context) -> Self {
        let (tx, loading) = mpsc::channel();
        let (file, ctx) = (path.clone(), ctx.clone());
        thread::spawn(move || {
            let load = || {
                let decoder = image::Decoder::new()?;
                let shown = decoder.load(&file, 2048)?;
                let size = if turns % 2 == 1 { shown.source_size.yx() } else { shown.source_size };
                let shown = image::turn(shown, turns);
                let plain = image::for_screen(shown.clone(), screen.as_deref().map(|s| &s[..]));
                Ok((Photo { small: image::turn(decoder.load(&file, WORK)?, turns), shown, size }, plain))
            };
            let _ = tx.send(load().map_err(|e: windows::core::Error| e.message()));
            ctx.request_repaint();
        });
        Self {
            path, turns, loading, photo: None, plain: None, steps: vec![], undone: vec![], job: None, done: None, tool: Tool::Frame, brush: 14.0,
            drawing: None, zoom: 1.0, pan: Vec2::ZERO, result: false, asking: false, quit: false, saving: None,
        }
    }

    pub fn ready(&self) -> bool {
        !self.steps.is_empty() && self.job.is_none() && self.saving.is_none() && self.done.as_ref().is_some_and(|d| d.steps == self.steps && !d.cut.empty())
    }

    fn add(&mut self, step: Step) {
        self.steps.push(step);
        self.undone.clear();
    }

    fn step(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.steps, &mut self.undone) } else { (&mut self.undone, &mut self.steps) };
        to.extend(from.pop());
        if self.steps.is_empty() {
            self.tool = Tool::Frame;
        }
    }

    fn refresh(&mut self, ctx: &Context, screen: &crate::Screen) {
        let put = |image| texture(ctx, image);
        let Some(photo) = self.photo.clone() else { return };
        if let Some((steps, rx)) = &self.job {
            match rx.try_recv() {
                Ok((cut, marked, clean)) => {
                    self.done = Some(Shown { steps: steps.clone(), cut, marked: put(marked), clean: put(clean) });
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.job = None;
                    self.steps.pop();
                }
            }
        }
        if self.steps.is_empty() || self.done.as_ref().is_some_and(|d| d.steps == self.steps) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.job = Some((self.steps.clone(), rx));
        let (steps, screen, ctx) = (self.steps.clone(), screen.clone(), ctx.clone());
        thread::spawn(move || {
            let cut = find(&photo.small, &steps, photo.size);
            let show = |image| image::for_screen(image, screen.as_deref().map(|s| &s[..]));
            let mut clean = photo.shown.clone();
            cut.apply(&mut clean);
            let mut marked = photo.shown.clone();
            for (p, kept) in marked.pixels.iter_mut().zip(&clean.pixels) {
                let part = 0.22 + 0.78 * kept.a() as f32 / 255.0;
                let [r, g, b] = [p.r(), p.g(), p.b()].map(|v| (v as f32 * part).round() as u8);
                *p = Color32::from_rgb(r, g, b);
            }
            let _ = tx.send((Arc::new(cut), show(marked), show(clean)));
            ctx.request_repaint();
        });
    }

    fn save(&mut self, ctx: &Context) {
        self.asking = false;
        let (true, Some(done), Some(photo)) = (self.ready(), &self.done, &self.photo) else { return };
        let (tx, rx) = mpsc::channel();
        let (path, turns, size, cut, ctx) = (self.path.clone(), self.turns, photo.size, done.cut.clone(), ctx.clone());
        self.saving = Some(rx);
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| save_copy(&path, turns, size, &cut)));
            let _ = tx.send(result.unwrap_or_else(|_| Err(tr("ошибка в программе").into())));
            ctx.request_repaint();
        });
    }
}

fn save_copy(path: &Path, turns: u8, size: Vec2, cut: &Cut) -> Result<PathBuf, String> {
    let mut photo = image::full(path, turns, None).map_err(|e| tf!("снимок не прочитан: {}", e.message()))?;
    if photo.size != [size.x as usize, size.y as usize] {
        return Err(tr("файл снимка изменился, пока его правили").into());
    }
    cut.apply(&mut photo);
    let bytes = image::encode(&photo, false, path).map_err(|e| tf!("не удалось сжать: {}", e.message()))?;
    crate::write_copy(path, tr("без фона"), "png", &bytes)
}

impl App {
    pub fn start_cutout(&mut self, (f, p): (usize, usize), ctx: &Context) {
        let photo = &self.folders[f].photos[p];
        self.cutout = Some(Cutout::new(photo.path.clone(), photo.turns, self.images.screen.clone(), ctx));
        (self.error, self.info) = (None, None);
        self.view(true);
        (self.shown, self.fade) = (None, None);
    }

    pub fn run_cutout(&mut self, ctx: &Context) -> bool {
        let Some(mut job) = self.cutout.take() else { return false };
        if ctx.input(|i| i.viewport().close_requested()) && (!job.steps.is_empty() || job.saving.is_some()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            (job.quit, job.asking) = (true, job.saving.is_none());
        }
        let mut leave = false;
        match job.saving.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(Ok(path))) => {
                self.show_saved(&job.path, sketch::deliver(&job.path, path, &How::Copy));
                leave = true;
            }
            Some(Ok(Err(e))) => {
                self.say(Err(tf!("Фото не сохранено: {}", e)));
                (job.saving, job.quit) = (None, false);
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => job.saving = None,
            _ => {}
        }
        if job.photo.is_none() && !leave {
            match job.loading.try_recv() {
                Ok(Ok((photo, plain))) => (job.photo, job.plain) = (Some(Arc::new(photo)), Some(texture(ctx, plain))),
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    self.say(Err(tr("Этот файл не открывается, править нечего").into()));
                    leave = true;
                }
            }
        }
        if !leave {
            job.refresh(ctx, &self.images.screen);
            leave = keys(ctx, &mut job);
            leave |= bar(ctx, &mut job);
            let area = canvas(ctx, &mut job);
            tools(ctx, &mut job, area);
            self.toast(ctx, area, true);
            leave |= question(ctx, &mut job);
            self.images.submit();
        }
        if leave {
            if job.quit {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            self.view(true);
            ctx.request_repaint();
        } else {
            self.cutout = Some(job);
        }
        true
    }
}

fn leave_cutout(job: &mut Cutout) -> bool {
    job.asking = !job.steps.is_empty();
    !job.asking
}

fn keys(ctx: &Context, job: &mut Cutout) -> bool {
    if job.asking || job.saving.is_some() || job.drawing.is_some() {
        return false;
    }
    let pressed = |k| ctx.input(|i| i.key_pressed(k));
    let (command, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
    if command && pressed(Key::S) {
        job.save(ctx);
    } else if command && (pressed(Key::Z) || pressed(Key::Y)) {
        job.step(pressed(Key::Z) && !shift);
    } else if pressed(Key::Escape) {
        return leave_cutout(job);
    }
    false
}

fn bar(ctx: &Context, job: &mut Cutout) -> bool {
    let mut leave = false;
    let enabled = job.saving.is_none() && !job.asking;
    let job = std::cell::RefCell::new(job);
    shell::work_bar(ctx, "cutout", enabled, |ui| {
        let mut job = job.borrow_mut();
        if look::primary(ui, job.ready(), tr("Сохранить")).on_hover_text(tr("Новый файл PNG с прозрачным фоном, оригинал не изменится")).clicked() {
            job.save(ui.ctx());
        }
        ui.add_space(8.0);
        for (back, glyph, name, hint) in [(false, icon::REDO, tr("Вернуть"), "Ctrl+Y"), (true, icon::UNDO, tr("Отменить"), "Ctrl+Z")] {
            let ready = if back { !job.steps.is_empty() } else { !job.undone.is_empty() };
            if ui.add_enabled_ui(ready, |ui| look::icon_button(ui, glyph, name, hint)).inner.clicked() {
                job.step(back);
            }
        }
        let result = ui.add_enabled_ui(job.done.is_some(), |ui| look::icon_button(ui, icon::SHOWN, tr("Результат"), tr("держите кнопку или пробел"))).inner;
        job.result = result.is_pointer_button_down_on();
        let busy = if job.saving.is_some() { tr("Сохраняю…") } else if job.job.is_some() { tr("Ищу границу…") } else { "" };
        if !busy.is_empty() {
            ui.label(RichText::new(busy).color(look::secondary()));
            ui.spinner();
        }
    }, |ui| {
        let mut job = job.borrow_mut();
        if look::icon_button(ui, icon::BACK, tr("Закончить"), "Esc").clicked() {
            leave = leave_cutout(&mut job);
        }
        ui.label(RichText::new(tr("Убрать фон")).font(look::strong(14.0)));
        ui.label(RichText::new(crate::file_name(&job.path)).color(look::secondary()));
    });
    leave
}

fn tools(ctx: &Context, job: &mut Cutout, area: Rect) {
    if job.photo.is_none() || job.asking || job.saving.is_some() {
        return;
    }
    shell::bottom_pill(ctx, "cutout tools", area, |ui| {
        ui.add_space(8.0);
        let hint = match (job.tool, job.steps.is_empty(), job.done.as_ref().is_some_and(|d| d.cut.empty())) {
            (_, true, _) => tr("Обведите предмет рамкой"),
            (_, _, true) => tr("Ничего не нашлось. Закрасьте предмет кистью «Оставить»"),
            (Tool::Frame, ..) => tr("Новая рамка заменит прежнюю"),
            (Tool::Keep, ..) => tr("Проведите по тому, что пропало"),
            (Tool::Drop, ..) => tr("Проведите по лишнему"),
        };
        ui.label(RichText::new(hint).color(look::secondary()));
        look::divider(ui);
        for (tool, name) in [(Tool::Frame, tr("Рамка")), (Tool::Keep, tr("Оставить")), (Tool::Drop, tr("Убрать"))] {
            let on = job.tool == tool;
            let text = RichText::new(name).color(if on { look::ink() } else { look::secondary() });
            let button = Button::selectable(on, text).fill(if on { look::raised() } else { Color32::TRANSPARENT }).min_size(vec2(0.0, look::ROW));
            if ui.add_enabled(tool == Tool::Frame || !job.steps.is_empty(), button).clicked() {
                job.tool = tool;
            }
        }
        if job.tool != Tool::Frame {
            ui.add_space(8.0);
            let size = ui.add(Slider::new(&mut job.brush, 3.0..=60.0).show_value(false)).on_hover_text(tr("Размер кисти"));
            size.widget_info(|| WidgetInfo::slider(true, job.brush as f64, tr("Размер кисти")));
        }
        ui.add_space(8.0);
    });
}

fn chess(painter: &Painter, area: Rect) {
    painter.rect_filled(area, 0.0, Color32::from_gray(200));
    let painter = painter.with_clip_rect(area.intersect(painter.clip_rect()));
    let seen = painter.clip_rect();
    let side = 12.0;
    let first = ((seen.min - area.min) / side).floor();
    let count = (seen.size() / side).ceil() + Vec2::splat(1.0);
    let mut mesh = Mesh::default();
    for y in first.y as i32..(first.y + count.y) as i32 {
        for x in (first.x as i32..(first.x + count.x) as i32).filter(|x| (x + y) % 2 == 0) {
            mesh.add_colored_rect(Rect::from_min_size(area.min + vec2(x as f32, y as f32) * side, Vec2::splat(side)), Color32::from_gray(160));
        }
    }
    painter.add(mesh);
}

fn canvas(ctx: &Context, job: &mut Cutout) -> Rect {
    CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
        let (Some(photo), Some(plain)) = (job.photo.clone(), job.plain.clone()) else {
            ui.centered_and_justified(|ui| ui.label(RichText::new(tr("Загрузка…")).color(look::secondary())));
            return;
        };
        let area = ui.max_rect();
        let response = ui.interact(area, ui.id().with("cutout"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, tr("Фото без фона")));
        let side = response.dragged_by(PointerButton::Secondary) || response.dragged_by(PointerButton::Middle);
        let base = crate::fit(photo.size, shell::above_pill(area), 1.0 / ui.ctx().pixels_per_point());
        let place = edit::magnify(ui, (&mut job.zoom, &mut job.pan), &response, area, base, if side { response.drag_delta() } else { Vec2::ZERO });
        let k = place.width() / photo.size.x;
        let all = Rect::from_min_size(Pos2::ZERO, photo.size);
        let spot = |p: Pos2| ((p - place.min) / k).to_pos2();
        let on_screen = |p: Pos2| place.min + p.to_vec2() * k;
        let ready = !job.asking && job.saving.is_none();
        let clean = ready && (job.result || ui.input(|i| i.key_down(Key::Space)));

        if ready && response.drag_started_by(PointerButton::Primary) || response.clicked() && ready && job.tool != Tool::Frame {
            job.drawing = ui.input(|i| i.pointer.press_origin()).or(response.interact_pointer_pos()).map(|p| vec![spot(p)]);
        }
        if let (Some(points), Some(mouse)) = (&mut job.drawing, response.interact_pointer_pos()) {
            let p = spot(mouse);
            if points.last().is_none_or(|last| (*last - p).length() * k >= 1.5) {
                points.push(p);
            }
        }
        let frame = |points: &[Pos2]| Rect::from_two_pos(points[0], points[points.len() - 1]).intersect(all);
        if job.drawing.is_some() && !ui.input(|i| i.pointer.primary_down()) {
            let points = job.drawing.take().unwrap_or_default();
            if job.tool != Tool::Frame {
                job.add(Step::Stroke { keep: job.tool == Tool::Keep, radius: job.brush / k, points });
            } else if frame(&points).is_positive() && frame(&points).size().min_elem() * k > 12.0 {
                job.add(Step::Frame(frame(&points)));
                job.tool = Tool::Drop;
            }
        }

        let done = job.done.as_ref().filter(|_| !job.steps.is_empty());
        let texture = done.map_or(&plain, |d| if clean { &d.clean } else { &d.marked });
        let painter = ui.painter().with_clip_rect(area);
        if clean && done.is_some() {
            chess(&painter, place);
        }
        painter.image(texture.id(), place, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        if clean {
            return;
        }
        let color = if job.tool == Tool::Drop { look::danger() } else { look::accent() };
        let fresh = |steps: &[Step]| done.map_or(0, |d| d.steps.iter().zip(steps).take_while(|(a, b)| a == b).count());
        let drawn = job.steps[fresh(&job.steps).min(job.steps.len())..].iter().filter_map(|s| if let Step::Stroke { keep, radius, points } = s { Some((*keep, *radius, points)) } else { None });
        let current = job.drawing.as_ref().filter(|_| job.tool != Tool::Frame).map(|points| (job.tool == Tool::Keep, job.brush / k, points));
        for (keep, radius, points) in drawn.chain(current) {
            let color = if keep { look::accent() } else { look::danger() }.gamma_multiply(0.6);
            let line: Vec<_> = points.iter().map(|p| on_screen(*p)).collect();
            if line.len() > 1 {
                painter.line(line, Stroke::new(radius * k * 2.0, color));
            } else {
                painter.circle_filled(line[0], radius * k, color);
            }
        }
        let framed = match (&job.drawing, job.tool) {
            (Some(points), Tool::Frame) => Some(frame(points)),
            (None, Tool::Frame) => job.steps.iter().rev().find_map(|s| if let Step::Frame(r) = s { Some(*r) } else { None }),
            _ => None,
        };
        if let Some(r) = framed.filter(|r| r.is_positive()) {
            crate::sketch::marquee(&painter, Rect::from_min_max(on_screen(r.min), on_screen(r.max)));
        }
        if let Some(mouse) = response.hover_pos().filter(|_| ready) {
            if job.tool == Tool::Frame {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            } else {
                painter.circle_stroke(mouse, job.brush + 1.0, Stroke::new(1.0_f32, Color32::BLACK));
                painter.circle_stroke(mouse, job.brush, Stroke::new(1.5_f32, color));
            }
        }
    }).response.rect
}

fn question(ctx: &Context, job: &mut Cutout) -> bool {
    if !job.asking {
        return false;
    }
    let mut leave = false;
    let ready = job.ready();
    let modal = Modal::new(Id::new("keep cutout")).frame(look::dialog()).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.label(RichText::new(tr("Сохранить фото без фона?")).font(look::strong(18.0)));
        ui.label(RichText::new(tr("Новый файл PNG с прозрачным фоном, оригинал не изменится")).color(look::secondary()));
        ui.add_space(16.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if look::primary(ui, ready, tr("Сохранить")).clicked() {
                job.save(ctx);
            }
            leave = ui.button(tr("Не сохранять")).clicked();
            if ui.button(tr("Править дальше")).on_hover_text("Esc").clicked() {
                (job.asking, job.quit) = (false, false);
            }
        });
    });
    if modal.should_close() {
        (job.asking, job.quit) = (false, false);
    }
    leave
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(k: usize) -> (ColorImage, impl Fn(f32, f32) -> bool) {
        let round = |x: f32, y: f32, cx: f32, cy: f32, r: f32| (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
        let inside = move |x: f32, y: f32| round(x, y, 200.0, 150.0, 80.0) || Rect::from_min_max(pos2(190.0, 200.0), pos2(215.0, 280.0)).contains(pos2(x, y));
        let [w, h] = [400 * k, 300 * k];
        let pixels = (0..w * h).map(|i| {
            let mut sum = [0.0_f32; 3];
            for s in 0..16 {
                let (x, y) = (((i % w) as f32 + (s % 4) as f32 / 4.0 + 0.125) / k as f32, ((i / w) as f32 + (s / 4) as f32 / 4.0 + 0.125) / k as f32);
                let c = if inside(x, y) {
                    [200.0 - y * 0.2, 90.0, 40.0]
                } else if round(x, y, 330.0, 70.0, 20.0) {
                    [190.0, 90.0, 40.0]
                } else {
                    [60.0 + x * 0.2, 120.0 + y * 0.2, 170.0]
                };
                (0..3).for_each(|n| sum[n] += c[n] / 16.0);
            }
            let noise = (i * 7919 % 11) as f32 - 5.0;
            let [r, g, b] = sum.map(|v| (v + noise).clamp(0.0, 255.0) as u8);
            Color32::from_rgb(r, g, b)
        }).collect();
        (ColorImage::new([w, h], pixels), inside)
    }

    #[test]
    fn frame_and_strokes() {
        let (small, inside) = scene(1);
        let size = vec2(1200.0, 900.0);
        let mut steps = vec![Step::Frame(Rect::from_min_max(pos2(300.0, 150.0), pos2(1100.0, 870.0)))];
        let wrong = |cut: &Cut| (0..small.pixels.len()).filter(|i| {
            let (x, y) = ((i % 400) as f32 + 0.5, (i / 400) as f32 + 0.5);
            (cut.alpha(vec2(x, y), small.pixels[*i]).0 > 0.5) != inside(x, y)
        }).count();
        let extra = wrong(&find(&small, &steps, size));
        assert!((1000..1400).contains(&extra), "лишний кружок остаётся: {extra}");
        steps.push(Step::Stroke { keep: false, radius: 20.0, points: vec![pos2(980.0, 210.0), pos2(1000.0, 210.0)] });
        let cut = find(&small, &steps, size);
        assert!(wrong(&cut) < 60, "{}", wrong(&cut));
        steps.push(Step::Stroke { keep: false, radius: 90.0, points: vec![pos2(600.0, 450.0)] });
        assert!(wrong(&find(&small, &steps, size)) > 2000);

        let (large, _) = scene(3);
        let mut out = large.clone();
        cut.apply(&mut out);
        let (mut bad, mut partial) = (0, 0);
        for (i, p) in out.pixels.iter().enumerate() {
            let (x, y) = (((i % 1200) as f32 + 0.5) / 3.0, ((i / 1200) as f32 + 0.5) / 3.0);
            let near = [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)].iter().any(|(dx, dy)| inside(x + dx, y + dy) != inside(x, y));
            partial += (1..255).contains(&p.a()) as usize;
            if !near && (p.a() > 127) != inside(x, y) {
                bad += 1;
            }
            if p.a() == 255 && !near {
                assert_eq!(*p, large.pixels[i]);
            }
            if (20..250).contains(&p.a()) {
                let [r, _, b, _] = p.to_srgba_unmultiplied();
                assert!(r > b, "по краю нет каймы от фона: {x} {y} {p:?}");
            }
        }
        assert!(bad < 200 && partial > 300 && partial < 12_000, "{bad} {partial}");
        assert!(!find(&small, &[Step::Stroke { keep: true, radius: 60.0, points: vec![pos2(600.0, 450.0)] }], size).empty());
    }
}
