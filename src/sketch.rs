use crate::lang::{tr, tf};
use crate::{fit, image, look, look::icon, ora, App, Size};
use eframe::egui::{self, *};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{mpsc, Arc},
    thread,
};

const TILE: usize = 256;
const MEMORY: f32 = 2000.0;

pub const REPLACE: &str = "Останется только изменённое фото, прежний файл уйдёт в корзину";

type Pixels = Arc<Vec<Color32>>;
type Spot = (usize, usize);

#[derive(Clone)]
struct Tile {
    pixels: Pixels,
    texture: Option<TextureHandle>,
}

impl Tile {
    fn empty() -> Self {
        Self { pixels: Arc::new(vec![Color32::TRANSPARENT; TILE * TILE]), texture: None }
    }
}

type Bounds = [usize; 4];

type Step = HashMap<Spot, Option<Pixels>>;

#[derive(Default)]
struct Mark {
    before: Step,
    mask: HashMap<Spot, Vec<u8>>,
}

enum Outline {
    Segment(Pos2, Pos2),
    Frame(Rect),
    Ellipse(Rect),
}

impl Outline {
    fn bounds(&self) -> Rect {
        match *self {
            Self::Segment(a, b) => Rect::from_two_pos(a, b),
            Self::Frame(r) | Self::Ellipse(r) => r,
        }
    }

    fn distance(&self, p: Pos2) -> f32 {
        match *self {
            Self::Segment(a, b) => {
                let (ap, ab) = (p - a, b - a);
                let t = if ab == Vec2::ZERO { 0.0 } else { (ap.dot(ab) / ab.length_sq()).clamp(0.0, 1.0) };
                (ap - ab * t).length()
            }
            Self::Frame(r) => {
                let d = (p - r.center()).abs() - r.size() / 2.0;
                d.x.max(d.y)
            }
            Self::Ellipse(r) => {
                let radii = (r.size() / 2.0).max(Vec2::splat(0.5));
                let q = p - r.center();
                let (k, slope) = ((q / radii).length(), (q / radii / radii).length());
                if slope == 0.0 { -radii.min_elem() } else { k * (k - 1.0) / slope }
            }
        }
    }

    fn misses(&self, tile: Rect, half: f32) -> bool {
        let half = half + 1.0;
        match *self {
            Self::Segment(..) => self.distance(tile.center()) > half + tile.size().length() / 2.0,
            Self::Frame(r) => r.shrink(half).contains_rect(tile),
            Self::Ellipse(r) => {
                let radii = r.size() / 2.0 - Vec2::splat(half);
                let inside = |p: Pos2| ((p - r.center()) / radii).length() < 1.0;
                radii.min_elem() > 0.0 && [tile.min, tile.max, tile.right_top(), tile.left_bottom()].into_iter().all(inside)
            }
        }
    }
}

#[derive(Clone)]
pub struct Canvas {
    size: [usize; 2],
    tiles: HashMap<Spot, Tile>,
}

fn over(top: Color32, below: Color32) -> Color32 {
    let rest = 255 - top.a() as u32;
    let mix = |t: u8, b: u8| (t as u32 + (b as u32 * rest + 127) / 255).min(255) as u8;
    Color32::from_rgba_premultiplied(mix(top.r(), below.r()), mix(top.g(), below.g()), mix(top.b(), below.b()), mix(top.a(), below.a()))
}

fn faded(c: Color32, keep: u8) -> Color32 {
    let part = |v: u8| ((v as u32 * keep as u32 + 127) / 255) as u8;
    Color32::from_rgba_premultiplied(part(c.r()), part(c.g()), part(c.b()), part(c.a()))
}

impl Canvas {
    fn new(size: [usize; 2]) -> Self {
        Self { size, tiles: HashMap::new() }
    }

    fn paint(&mut self, stroke: &mut Mark, area: Rect, color: Option<Color32>, misses: impl Fn(Rect) -> bool, cover: impl Fn(usize, usize) -> f32) {
        let clip = |v: f32, side: usize| v.clamp(0.0, side as f32) as usize;
        let (x0, x1) = (clip(area.left().floor(), self.size[0]), clip(area.right().ceil(), self.size[0]));
        let (y0, y1) = (clip(area.top().floor(), self.size[1]), clip(area.bottom().ceil(), self.size[1]));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        for ty in y0 / TILE..=(y1 - 1) / TILE {
            for tx in x0 / TILE..=(x1 - 1) / TILE {
                let key = (tx, ty);
                let place = Rect::from_min_size(pos2((tx * TILE) as f32, (ty * TILE) as f32), Vec2::splat(TILE as f32));
                if misses(place) || (color.is_none() && !self.tiles.contains_key(&key)) {
                    continue;
                }
                let mut tile = self.tiles.remove(&key);
                let before = stroke.before.get(&key).cloned().unwrap_or_else(|| tile.as_ref().map(|t| t.pixels.clone()));
                let mut mask = stroke.mask.remove(&key).unwrap_or_else(|| vec![0; TILE * TILE]);
                let mut touched = false;
                for y in y0.max(ty * TILE)..y1.min((ty + 1) * TILE) {
                    for x in x0.max(tx * TILE)..x1.min((tx + 1) * TILE) {
                        let alpha = (cover(x, y).clamp(0.0, 1.0) * 255.0).round() as u8;
                        if alpha == 0 {
                            continue;
                        }
                        let at = (y % TILE) * TILE + x % TILE;
                        if mask[at] >= alpha {
                            continue;
                        }
                        mask[at] = alpha;
                        let old = before.as_ref().map_or(Color32::TRANSPARENT, |b| b[at]);
                        touched = true;
                        Arc::make_mut(&mut tile.get_or_insert_with(Tile::empty).pixels)[at] = match color {
                            Some(color) => over(faded(color, alpha), old),
                            None => faded(old, 255 - alpha),
                        };
                    }
                }
                if touched {
                    tile.as_mut().unwrap().texture = None;
                    stroke.before.insert(key, before);
                }
                if touched || stroke.before.contains_key(&key) {
                    stroke.mask.insert(key, mask);
                }
                self.tiles.extend(tile.map(|t| (key, t)));
            }
        }
    }

    fn outline(&mut self, stroke: &mut Mark, outline: &Outline, solid: bool, width: f32, color: Option<Color32>) {
        let half = width / 2.0;
        let cover = |x: usize, y: usize| {
            let d = outline.distance(pos2(x as f32 + 0.5, y as f32 + 0.5));
            half + 0.5 - if solid { d } else { d.abs() }
        };
        self.paint(stroke, outline.bounds().expand(half + 1.0), color, |tile| !solid && outline.misses(tile, half), cover);
    }

    fn stamp(&mut self, [x0, y0, x1, y1]: Bounds, put: impl Fn(usize, usize, Color32) -> Option<Color32>) -> Step {
        let mut step = Step::new();
        for ty in y0 / TILE..y1.div_ceil(TILE) {
            for tx in x0 / TILE..x1.div_ceil(TILE) {
                let old = self.tiles.get(&(tx, ty)).map(|t| t.pixels.clone());
                let mut new: Option<Vec<Color32>> = None;
                for y in y0.max(ty * TILE)..y1.min((ty + 1) * TILE) {
                    for x in x0.max(tx * TILE)..x1.min((tx + 1) * TILE) {
                        let at = (y % TILE) * TILE + x % TILE;
                        if let Some(color) = put(x, y, old.as_ref().map_or(Color32::TRANSPARENT, |o| o[at])) {
                            new.get_or_insert_with(|| old.as_ref().map_or_else(|| vec![Color32::TRANSPARENT; TILE * TILE], |o| o.to_vec()))[at] = color;
                        }
                    }
                }
                if let Some(new) = new {
                    self.tiles.insert((tx, ty), Tile { pixels: Arc::new(new), texture: None });
                    step.insert((tx, ty), old);
                }
            }
        }
        step
    }

    fn from_image(image: &ColorImage, limit: [usize; 2]) -> Self {
        let size = [image.size[0].min(limit[0]), image.size[1].min(limit[1])];
        let mut canvas = Self::new(size);
        canvas.stamp([0, 0, size[0], size[1]], |x, y, _| Some(image[(x, y)]).filter(|c| c.a() > 0));
        canvas
    }

    fn pixel(&self, x: usize, y: usize) -> Color32 {
        self.tiles.get(&(x / TILE, y / TILE)).map_or(Color32::TRANSPARENT, |t| t.pixels[(y % TILE) * TILE + x % TILE])
    }

    fn cut(&self, [x0, y0, x1, y1]: Bounds) -> ColorImage {
        let mut out = ColorImage::filled([x1 - x0, y1 - y0], Color32::TRANSPARENT);
        compose(&mut out, [x0, y0], 255, self.tiles.iter().map(|(spot, tile)| (*spot, &tile.pixels)));
        out
    }

    fn area(&self, a: Pos2, b: Pos2) -> Option<Bounds> {
        let r = Rect::from_two_pos(a, b);
        let clip = |v: f32, side: usize| v.clamp(0.0, side as f32) as usize;
        let [w, h] = self.size;
        let area = [clip(r.left().floor(), w), clip(r.top().floor(), h), clip(r.right().ceil(), w), clip(r.bottom().ceil(), h)];
        (a != b && area[0] < area[2] && area[1] < area[3]).then_some(area)
    }

    fn swap(&mut self, step: Step) -> Step {
        let put = |(key, pixels): (Spot, Option<Pixels>)| {
            let old = match pixels {
                Some(pixels) => self.tiles.insert(key, Tile { pixels, texture: None }),
                None => self.tiles.remove(&key),
            };
            (key, old.map(|t| t.pixels))
        };
        step.into_iter().map(put).collect()
    }

    fn show(&mut self, painter: &Painter, rect: Rect, alpha: u8) {
        let scale = rect.width() / self.size[0] as f32;
        for (&(tx, ty), tile) in &mut self.tiles {
            let min = rect.min + vec2(tx as f32, ty as f32) * TILE as f32 * scale;
            let place = Rect::from_min_size(min, Vec2::splat(TILE as f32 * scale));
            if !place.intersects(painter.clip_rect()) {
                continue;
            }
            let texture = tile.texture.get_or_insert_with(|| {
                let options = TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear));
                painter.ctx().load_texture("sketch", ColorImage::new([TILE; 2], tile.pixels.to_vec()), options)
            });
            painter.image(texture.id(), place, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), faded(Color32::WHITE, alpha));
        }
    }
}

#[derive(Clone)]
struct Layer {
    name: String,
    canvas: Canvas,
    opacity: u8,
    visible: bool,
}

impl Layer {
    fn new(name: impl Into<String>, size: [usize; 2]) -> Self {
        Self { name: name.into(), canvas: Canvas::new(size), opacity: 100, visible: true }
    }

    fn alpha(&self) -> u8 {
        if self.visible { (self.opacity as u32 * 255 / 100) as u8 } else { 0 }
    }
}

fn now(layers: &mut [Layer], current: usize) -> Option<&mut Canvas> {
    layers.get_mut(current).map(|l| &mut l.canvas)
}

fn seen(layers: &[Layer], photo: &ColorImage, [x0, y0, x1, y1]: Bounds) -> ColorImage {
    let pixels = (y0..y1).flat_map(|y| &photo.pixels[y * photo.size[0]..][x0..x1]).copied().collect();
    let mut out = ColorImage::new([x1 - x0, y1 - y0], pixels);
    for layer in layers.iter().filter(|l| l.alpha() > 0) {
        compose(&mut out, [x0, y0], layer.alpha(), layer.canvas.tiles.iter().map(|(spot, tile)| (*spot, &tile.pixels)));
    }
    out
}

fn flatten(layers: &[Layer]) -> HashMap<Spot, Pixels> {
    let mut out: HashMap<Spot, Pixels> = HashMap::new();
    for layer in layers.iter().filter(|l| l.alpha() > 0) {
        let alpha = layer.alpha();
        for (spot, tile) in &layer.canvas.tiles {
            match out.get_mut(spot) {
                Some(below) => {
                    for (b, t) in Arc::make_mut(below).iter_mut().zip(tile.pixels.iter()) {
                        *b = over(faded(*t, alpha), *b);
                    }
                }
                None if alpha == 255 => drop(out.insert(*spot, tile.pixels.clone())),
                None => drop(out.insert(*spot, Arc::new(tile.pixels.iter().map(|t| faded(*t, alpha)).collect()))),
            }
        }
    }
    out
}

enum Change {
    Paint(usize, Step),
    Stack(Vec<Layer>, usize),
}

impl Change {
    fn weight(&self) -> f32 {
        let share = |p: &Pixels| 1.0 / Arc::strong_count(p) as f32;
        match self {
            Self::Paint(_, step) => step.values().flatten().map(share).sum(),
            Self::Stack(layers, _) => layers.iter().flat_map(|l| l.canvas.tiles.values()).map(|t| share(&t.pixels)).sum(),
        }
    }
}

fn compose<'a>(photo: &mut ColorImage, from: [usize; 2], alpha: u8, tiles: impl Iterator<Item = (Spot, &'a Pixels)>) {
    let [w, h] = photo.size;
    for ((tx, ty), pixels) in tiles {
        for y in from[1].max(ty * TILE)..(from[1] + h).min((ty + 1) * TILE) {
            for x in from[0].max(tx * TILE)..(from[0] + w).min((tx + 1) * TILE) {
                let below = &mut photo.pixels[(y - from[1]) * w + x - from[0]];
                *below = over(faded(pixels[(y % TILE) * TILE + x % TILE], alpha), *below);
            }
        }
    }
}

fn flood(image: &ColorImage, x: usize, y: usize, near: u8) -> Vec<bool> {
    let [w, h] = image.size;
    let seed = image[(x, y)].to_array();
    let like = |i: usize| std::iter::zip(image.pixels[i].to_array(), seed).all(|(a, b)| a.abs_diff(b) <= near);
    let mut done = vec![false; w * h];
    let mut todo = vec![(x, y)];
    while let Some((x, y)) = todo.pop() {
        let free = |done: &[bool], x: usize, y: usize| !done[y * w + x] && like(y * w + x);
        if !free(&done, x, y) {
            continue;
        }
        let (mut left, mut right) = (x, x + 1);
        while left > 0 && free(&done, left - 1, y) {
            left -= 1;
        }
        while right < w && free(&done, right, y) {
            right += 1;
        }
        done[y * w + left..y * w + right].fill(true);
        for y in [y.wrapping_sub(1), y + 1].into_iter().filter(|y| *y < h) {
            let mut run = false;
            for x in left..right {
                let open = free(&done, x, y);
                if open && !run {
                    todo.push((x, y));
                }
                run = open;
            }
        }
    }
    done
}

fn smear(image: &ColorImage, least: f32) -> ColorImage {
    let [w, h] = image.size;
    let cell = (w.min(h) as f32 / 4.0).max(least);
    let count = |side: usize| (side as f32 / cell).round().max(1.0) as usize;
    let (nx, ny) = (count(w), count(h));
    let mut sums = vec![[0.0_f32; 4]; nx * ny];
    for (i, c) in image.pixels.iter().enumerate() {
        let sum = &mut sums[i / w * ny / h * nx + i % w * nx / w];
        for (s, v) in sum.iter_mut().zip([c.r(), c.g(), c.b()]) {
            *s += v as f32 + 255.0 - c.a() as f32;
        }
        sum[3] += 1.0;
    }
    let place = |v: usize, side: usize, n: usize| {
        let p = ((v as f32 + 0.5) / side as f32 * n as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        (p as usize, (p as usize + 1).min(n - 1), p.fract())
    };
    let mean = |x: usize, y: usize| { let [r, g, b, n] = sums[y * nx + x]; [r / n, g / n, b / n] };
    let point = |i: usize| {
        let ((x0, x1, fx), (y0, y1, fy)) = (place(i % w, w, nx), place(i / w, h, ny));
        let [a, b, c, d] = [mean(x0, y0), mean(x1, y0), mean(x0, y1), mean(x1, y1)];
        let v = |k: usize| lerp(lerp(a[k]..=b[k], fx)..=lerp(c[k]..=d[k], fx), fy).round() as u8;
        Color32::from_rgb(v(0), v(1), v(2))
    };
    ColorImage::new([w, h], (0..w * h).map(point).collect())
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Select,
    Brush,
    Eraser,
    Fill,
    Pipette,
    Line,
    Arrow,
    Frame,
    Ellipse,
    Text,
    Blur,
}

impl Tool {
    fn reads_photo(self) -> bool {
        matches!(self, Self::Select | Self::Fill | Self::Pipette | Self::Blur)
    }
}

const TOOLS: [(Tool, Key, &str, &str); 11] = [
    (Tool::Select, Key::S, "Выделение", "S. Выделите и тяните: перенести, с Ctrl копировать. Ctrl+C, Ctrl+X, Ctrl+V, Delete"),
    (Tool::Brush, Key::B, "Кисть", "B"),
    (Tool::Eraser, Key::E, "Ластик", "E. Стирает нарисованное, фото не трогает"),
    (Tool::Fill, Key::G, "Заливка", "G. Закрашивает место одного цвета, ползунок решает, насколько похожего"),
    (Tool::Pipette, Key::I, "Пипетка", "I. Берёт цвет с фото"),
    (Tool::Line, Key::L, "Линия", "L. С Shift ровно под 45°"),
    (Tool::Arrow, Key::A, "Стрелка", "A. С Shift ровно под 45°"),
    (Tool::Frame, Key::R, "Прямоугольник", "R. С Shift квадрат"),
    (Tool::Ellipse, Key::O, "Овал", "O. С Shift круг"),
    (Tool::Text, Key::T, "Текст", "T. Щёлкните по фото и пишите"),
    (Tool::Blur, Key::U, "Размыть", "U. Обведите лицо или номер"),
];

const FIGURES: [Tool; 4] = [Tool::Line, Tool::Arrow, Tool::Frame, Tool::Ellipse];

const COLORS: [(&str, Color32); 9] = [
    ("Красный", Color32::from_rgb(229, 57, 53)),
    ("Оранжевый", Color32::from_rgb(251, 140, 0)),
    ("Жёлтый", Color32::from_rgb(253, 216, 53)),
    ("Зелёный", Color32::from_rgb(67, 160, 71)),
    ("Голубой", Color32::from_rgb(3, 169, 244)),
    ("Синий", Color32::from_rgb(30, 80, 200)),
    ("Фиолетовый", Color32::from_rgb(142, 60, 170)),
    ("Белый", Color32::WHITE),
    ("Чёрный", Color32::BLACK),
];

pub struct Pen {
    tool: Tool,
    color: Color32,
    size: f32,
    solid: bool,
    near: f32,
    pub advanced: bool,
    layers: bool,
    back: Tool,
    figure: Tool,
}

impl Default for Pen {
    fn default() -> Self {
        Self { tool: Tool::Brush, color: COLORS[0].1, size: 8.0, solid: false, near: 24.0, advanced: false, layers: true, back: Tool::Brush, figure: Tool::Arrow }
    }
}

pub enum How {
    Copy,
    Replace(isize),
    Layers,
}

struct Opened {
    photo: ColorImage,
    layers: Vec<Layer>,
    simplified: bool,
}

pub type Stamp = Option<(std::time::SystemTime, u64)>;

pub fn stamp(path: &Path) -> Stamp {
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

pub struct Saved {
    path: PathBuf,
    replaced: bool,
    trouble: Option<String>,
    updated: bool,
}

struct Picked {
    at: Pos2,
    size: [usize; 2],
    piece: Option<(Canvas, Step)>,
    grab: Option<Pos2>,
}

impl Picked {
    fn rect(&self) -> Rect {
        Rect::from_min_size(self.at, vec2(self.size[0] as f32, self.size[1] as f32))
    }
}

struct Active {
    stroke: Mark,
    from: Pos2,
    to: Pos2,
}

pub struct Sketch {
    path: PathBuf,
    turns: u8,
    layers: Vec<Layer>,
    current: usize,
    named: usize,
    tuning: bool,
    notice: Option<String>,
    active: Option<Active>,
    text: Option<(Pos2, String)>,
    picked: Option<Picked>,
    photo: Option<ColorImage>,
    base: Option<Canvas>,
    simplified: bool,
    stamp: Stamp,
    loading: Option<mpsc::Receiver<Result<Opened, String>>>,
    typed_v: bool,
    undo: Vec<Change>,
    redo: Vec<Change>,
    asking: bool,
    leaving: bool,
    quit: bool,
    saving: Option<mpsc::Receiver<Result<Saved, String>>>,
}

impl Sketch {
    fn new(path: PathBuf, turns: u8) -> Self {
        Self { stamp: stamp(&path), base: None, simplified: false, path, turns, layers: vec![], current: 0, named: 0, tuning: false, notice: None, active: None, text: None, picked: None, photo: None, loading: None, typed_v: false, undo: vec![], redo: vec![], asking: false, leaving: false, quit: false, saving: None }
    }

    fn unsaved(&self) -> bool {
        !self.undo.is_empty() || self.active.as_ref().is_some_and(|a| !a.stroke.before.is_empty()) || self.picked.as_ref().is_some_and(|p| p.piece.is_some()) || self.text.as_ref().is_some_and(|t| !t.1.trim().is_empty())
    }

    fn size(&self) -> Option<[usize; 2]> {
        Some(self.layers.first()?.canvas.size)
    }

    fn width(&self, pen: &Pen) -> f32 {
        let side = self.size().map_or(1500, |[w, h]| w.max(h));
        (pen.size * side as f32 / 1500.0).max(1.0)
    }

    fn letters(&self, pen: &Pen) -> f32 {
        self.width(pen) * 3.0 + self.width(&Pen { size: 12.0, ..*pen })
    }

    fn remember(&mut self, step: Step) {
        if step.is_empty() {
            return;
        }
        self.record(Change::Paint(self.current, step));
    }

    fn record(&mut self, change: Change) {
        self.undo.push(change);
        self.redo.clear();
        while self.undo.len() > 1 && self.undo.iter().map(Change::weight).sum::<f32>() > MEMORY {
            self.undo.remove(0);
        }
    }

    fn restack(&mut self, pen: &Pen, act: impl FnOnce(&mut Self)) {
        self.settle(pen);
        self.record(Change::Stack(self.layers.clone(), self.current));
        act(self);
    }

    fn settle(&mut self, pen: &Pen) {
        self.finish_text(pen);
        self.drop_piece();
    }

    fn add_layer(&mut self, pen: &Pen) {
        let Some(size) = self.size() else { return };
        self.restack(pen, |s| {
            s.named += 1;
            s.current += 1;
            s.layers.insert(s.current, Layer::new(tf!("Слой {}", s.named), size));
        });
    }

    fn copy_layer(&mut self, pen: &Pen) {
        self.restack(pen, |s| {
            let mut copy = s.layers[s.current].clone();
            if !copy.name.ends_with(tr(" копия")) {
                copy.name += tr(" копия");
            }
            s.current += 1;
            s.layers.insert(s.current, copy);
        });
    }

    fn delete_layer(&mut self, pen: &Pen) {
        self.restack(pen, |s| {
            s.layers.remove(s.current);
            s.current -= 1;
        });
    }

    fn move_layer(&mut self, pen: &Pen, from: usize, to: usize) {
        let to = to.clamp(1, self.layers.len().max(2) - 1);
        if from == 0 || from == to {
            return;
        }
        self.restack(pen, |s| {
            let layer = s.layers.remove(from);
            s.layers.insert(to, layer);
            s.current = to;
        });
    }

    fn merge_down(&mut self, pen: &Pen) {
        self.restack(pen, |s| {
            let tiles = flatten(&s.layers[s.current - 1..=s.current]);
            s.layers.remove(s.current);
            s.current -= 1;
            let below = &mut s.layers[s.current];
            below.opacity = 100;
            below.canvas.tiles = tiles.into_iter().map(|(spot, pixels)| (spot, Tile { pixels, texture: None })).collect();
        });
    }

    fn undo(&mut self, back: bool) {
        if self.picked.as_ref().is_some_and(|p| p.piece.is_some()) && !back || self.cancel_piece() {
            return;
        }
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some(change) = from.pop() else { return };
        to.push(match change {
            Change::Paint(i, step) => {
                self.current = i;
                Change::Paint(i, self.layers[i].canvas.swap(step))
            }
            Change::Stack(layers, current) => {
                Change::Stack(std::mem::replace(&mut self.layers, layers), std::mem::replace(&mut self.current, current))
            }
        });
    }

    fn choose(&mut self, pen: &mut Pen, tool: Tool) {
        self.settle(pen);
        if pen.tool != Tool::Pipette {
            pen.back = pen.tool;
        }
        pen.tool = tool;
    }

    fn cancel_piece(&mut self) -> bool {
        let Some((_, hole)) = self.picked.take().and_then(|p| p.piece) else { return false };
        now(&mut self.layers, self.current).map(|c| c.swap(hole));
        true
    }

    fn drop_piece(&mut self) {
        let (Some(picked), Some(canvas)) = (self.picked.take(), now(&mut self.layers, self.current)) else { return };
        let (rect, Some((piece, hole))) = (picked.rect(), picked.piece) else { return };
        let mut step = Step::new();
        if let Some(area) = canvas.area(rect.min, rect.max) {
            let (left, top) = (rect.min.x as i64, rect.min.y as i64);
            step = canvas.stamp(area, |x, y, old| {
                let c = piece.pixel((x as i64 - left) as usize, (y as i64 - top) as usize);
                (c.a() > 0).then(|| over(c, old))
            });
        }
        step.extend(hole);
        self.remember(step);
    }

    fn lift(&mut self, copy: bool) {
        if self.picked.as_ref().is_none_or(|p| p.piece.is_some()) {
            return;
        }
        let Some(image) = self.selected() else { return };
        let photo = self.current == 0;
        if !photo && image.pixels.iter().all(|c| c.a() == 0) {
            self.notice = Some(tr("На этом слое здесь пусто. Чтобы взять кусок фото, выберите слой «Фото»").into());
            return;
        }
        let (Some(picked), Some(canvas)) = (&mut self.picked, now(&mut self.layers, self.current)) else { return };
        let Some(area) = canvas.area(picked.rect().min, picked.rect().max) else { return };
        let empty = |old: Color32| if photo { Some(Color32::WHITE) } else { (old.a() > 0).then_some(Color32::TRANSPARENT) };
        let hole = if copy { Step::new() } else { canvas.stamp(area, |_, _, old| empty(old)) };
        picked.piece = Some((Canvas::from_image(&image, canvas.size), hole));
    }

    fn selected(&self) -> Option<ColorImage> {
        let (picked, canvas) = (self.picked.as_ref()?, &self.layers.get(self.current)?.canvas);
        let [w, h] = picked.size;
        match &picked.piece {
            Some((piece, _)) => Some(ColorImage::new([w, h], (0..w * h).map(|i| piece.pixel(i % w, i / w)).collect())),
            None => {
                let area = canvas.area(picked.rect().min, picked.rect().max)?;
                Some(if self.current == 0 { seen(&self.layers[..1], self.photo.as_ref()?, area) } else { canvas.cut(area) })
            }
        }
    }

    fn delete(&mut self) {
        self.lift(false);
        if let Some((_, hole)) = self.picked.take().and_then(|p| p.piece) {
            self.remember(hole);
        }
    }

    fn paste(&mut self, pen: &mut Pen, image: &ColorImage, middle: Pos2) {
        self.choose(pen, Tool::Select);
        if self.hidden() {
            return;
        }
        let Some(canvas) = now(&mut self.layers, self.current) else { return };
        // ponytail: больше фото не вставить, лишнее отрезается; понадобится размер, добавить ручки по углам.
        let piece = Canvas::from_image(image, canvas.size);
        let size = piece.size;
        let room = vec2((canvas.size[0] - size[0]) as f32, (canvas.size[1] - size[1]) as f32);
        let at = (middle.to_vec2() - vec2(size[0] as f32, size[1] as f32) / 2.0).clamp(Vec2::ZERO, room).floor().to_pos2();
        self.picked = Some(Picked { at, size, piece: Some((piece, Step::new())), grab: None });
    }

    fn load_photo(&mut self, pen: &mut Pen, ctx: &Context, screen: &crate::Screen) -> Result<(), String> {
        if let Some(rx) = &self.loading {
            let result = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Ok(result) => result,
                Err(_) => Err(tr("ошибка в программе").into()),
            };
            self.loading = None;
            if ora::is_ora(&self.path) {
                let opened = result?;
                if opened.simplified {
                    self.notice = Some(tr("Группы и режимы наложения этого файла упрощены. Сохранится новый файл, этот не изменится").into());
                }
                self.named = opened.layers.len() - 1;
                self.base = Some(Canvas::from_image(&opened.photo, opened.photo.size));
                (self.photo, self.layers, self.simplified) = (Some(opened.photo), opened.layers, opened.simplified);
                return Ok(());
            }
            let size = self.size();
            let result = result.and_then(|o| if Some(o.photo.size) == size { Ok(o.photo) } else { Err(tr("файл изменился").into()) });
            return match result {
                Ok(photo) => Ok(self.photo = Some(photo)),
                Err(e) => {
                    pen.tool = Tool::Brush;
                    Err(tf!("Инструмент недоступен, фото не прочитано целиком: {}", e))
                }
            };
        }
        if self.photo.is_none() && (ora::is_ora(&self.path) || pen.tool.reads_photo() && !self.layers.is_empty()) {
            let (tx, rx) = mpsc::channel();
            self.loading = Some(rx);
            let (path, turns, screen, ctx) = (self.path.clone(), self.turns, screen.clone(), ctx.clone());
            thread::spawn(move || {
                let load = || {
                    let screen = screen.as_deref().map(|s| &s[..]);
                    if ora::is_ora(&path) {
                        return open_layers(&path, turns, screen);
                    }
                    Ok(Opened { photo: image::full(&path, turns, screen).map_err(|e| e.message())?, layers: vec![], simplified: false })
                };
                let _ = tx.send(load());
                ctx.request_repaint();
            });
        }
        Ok(())
    }

    fn color_at(&self, p: Pos2) -> Option<Color32> {
        let photo = self.photo.as_ref()?;
        let (x, y) = (p.x.floor(), p.y.floor());
        if x < 0.0 || y < 0.0 || x >= photo.size[0] as f32 || y >= photo.size[1] as f32 {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        let below = over(photo[(x, y)], Color32::WHITE);
        Some(self.layers.iter().fold(below, |c, l| over(faded(l.canvas.pixel(x, y), l.alpha()), c)))
    }

    fn hidden(&mut self) -> bool {
        let hidden = self.layers.get(self.current).is_some_and(|l| !l.visible);
        if hidden {
            self.notice = Some(tr("Этот слой скрыт. Включите его или выберите другой").into());
        }
        hidden
    }

    fn fill(&mut self, pen: &Pen, at: Pos2) {
        if self.color_at(at).is_none() {
            return;
        }
        let (Some(canvas), Some(photo)) = (now(&mut self.layers, self.current), &self.photo) else { return };
        let [w, h] = canvas.size;
        let all = [0, 0, w, h];
        let mask = flood(&seen(&self.layers, photo, all), at.x as usize, at.y as usize, pen.near as u8);
        let step = self.layers[self.current].canvas.stamp(all, |x, y, _| mask[y * w + x].then_some(pen.color));
        self.remember(step);
    }

    fn begin(&mut self, pen: &mut Pen, at: Pos2, copy: bool) {
        if self.finish_text(pen) {
            return;
        }
        if pen.tool != Tool::Pipette && self.hidden() {
            return;
        }
        if pen.tool == Tool::Select && self.picked.as_ref().is_some_and(|p| p.rect().contains(at)) {
            self.lift(copy);
            if let Some(picked) = self.picked.as_mut().filter(|p| p.piece.is_some()) {
                picked.grab = Some(picked.at);
                self.active = Some(Active { stroke: Mark::default(), from: at, to: at });
            }
            return;
        }
        self.drop_piece();
        if pen.tool.reads_photo() && self.photo.is_none() {
            return;
        }
        match pen.tool {
            Tool::Text => self.text = Some((at - vec2(0.0, self.letters(pen) * 0.7), String::new())),
            Tool::Fill => self.fill(pen, at),
            Tool::Pipette => {
                if let Some(color) = self.color_at(at) {
                    (pen.color, pen.tool) = (color, pen.back);
                }
            }
            _ => {
                self.active = Some(Active { stroke: Mark::default(), from: at, to: at });
                self.extend(pen, at);
            }
        }
    }

    fn extend(&mut self, pen: &Pen, at: Pos2) {
        let width = self.width(pen);
        let (Some(active), Some(canvas)) = (&mut self.active, now(&mut self.layers, self.current)) else { return };
        if let Some(color) = free_hand(pen) {
            canvas.outline(&mut active.stroke, &Outline::Segment(active.to, at), false, width, color);
        }
        if let Some((picked, start)) = self.picked.as_mut().and_then(|p| Some((p.grab?, p))).map(|(start, p)| (p, start)) {
            picked.at = start + (at - active.from).round();
        }
        active.to = at;
    }

    fn finish(&mut self, pen: &Pen, even: bool) {
        let width = self.width(pen);
        let (Some(mut active), Some(canvas)) = (self.active.take(), now(&mut self.layers, self.current)) else { return };
        if let Some(picked) = self.picked.as_mut().filter(|p| p.grab.is_some()) {
            picked.grab = None;
            return;
        }
        if matches!(pen.tool, Tool::Select | Tool::Blur) {
            let Some(area) = canvas.area(active.from, active.to) else { return };
            let [x0, y0, x1, y1] = area;
            if pen.tool == Tool::Select {
                self.picked = Some(Picked { at: pos2(x0 as f32, y0 as f32), size: [x1 - x0, y1 - y0], piece: None, grab: None });
            } else {
                if self.layers[self.current].opacity < 100 {
                    self.add_layer(pen);
                }
                let Some(photo) = &self.photo else { return };
                let least = photo.size[0].max(photo.size[1]) as f32 / 200.0;
                let soft = smear(&seen(&self.layers[..=self.current], photo, area), least);
                let step = self.layers[self.current].canvas.stamp(area, |x, y, _| Some(soft[(x - x0, y - y0)]));
                self.remember(step);
            }
            return;
        }
        if free_hand(pen).is_none() && active.from != active.to {
            for outline in figure(pen.tool, active.from, active.to, width, even) {
                canvas.outline(&mut active.stroke, &outline, pen.solid, width, Some(pen.color));
            }
        }
        self.remember(active.stroke.before);
    }

    fn finish_text(&mut self, pen: &Pen) -> bool {
        let Some((at, text)) = self.text.take() else { return false };
        let letters = self.letters(pen);
        let Some(canvas) = now(&mut self.layers, self.current) else { return true };
        if let Some((w, h, mask)) = image::text_mask(&text, letters).filter(|_| !text.trim().is_empty()) {
            let (left, top) = (at.x.round() as i64, at.y.round() as i64);
            let area = Rect::from_min_size(pos2(left as f32, top as f32), vec2(w as f32, h as f32));
            let mut stroke = Mark::default();
            canvas.paint(&mut stroke, area, Some(pen.color), |_| false, |x, y| {
                let (x, y) = (x as i64 - left, y as i64 - top);
                if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 { 0.0 } else { mask[y as usize * w + x as usize] as f32 / 255.0 }
            });
            self.remember(stroke.before);
        }
        true
    }

    fn ready(&self) -> bool {
        self.unsaved() || ora::is_ora(&self.path) && !self.layers.is_empty()
    }

    fn save(&mut self, pen: &Pen, ctx: &Context, how: How, screen: crate::Screen) {
        self.finish(pen, false);
        self.settle(pen);
        self.asking = false;
        let Some(size) = self.size().filter(|_| self.saving.is_none() && self.ready()) else { return };
        let layers = self.layers.clone();
        let (path, turns, ctx) = (self.path.clone(), self.turns, ctx.clone());
        let known = self.stamp.filter(|_| !self.simplified);
        let (tx, rx) = mpsc::channel();
        self.saving = Some(rx);
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let screen = screen.as_deref().map(|s| &s[..]);
                if let How::Layers = how {
                    return save_layers(&path, turns, size, &layers, screen, known);
                }
                let tiles: Vec<_> = flatten(&layers).into_iter().collect();
                let copy = save_copy(&path, turns, size, &tiles, screen)?;
                Ok(deliver(&path, copy, &how))
            }));
            let _ = tx.send(result.unwrap_or_else(|_| Err(tr("ошибка в программе").into())));
            ctx.request_repaint();
        });
    }
}

fn free_hand(pen: &Pen) -> Option<Option<Color32>> {
    match pen.tool {
        Tool::Brush => Some(Some(pen.color)),
        Tool::Eraser => Some(None),
        _ => None,
    }
}

fn figure(tool: Tool, a: Pos2, mut b: Pos2, width: f32, even: bool) -> Vec<Outline> {
    let d = b - a;
    if even {
        b = a + match tool {
            Tool::Line | Tool::Arrow => {
                let step = std::f32::consts::FRAC_PI_4;
                let along = Vec2::angled((d.angle() / step).round() * step);
                along * d.dot(along)
            }
            _ => Vec2::splat(d.abs().max_elem()) * vec2(1.0_f32.copysign(d.x), 1.0_f32.copysign(d.y)),
        };
    }
    match tool {
        Tool::Line => vec![Outline::Segment(a, b)],
        Tool::Arrow => {
            let back = (a - b).normalized() * (width * 4.0).min((a - b).length());
            let wing = |angle| Outline::Segment(b, b + emath::Rot2::from_angle(angle) * back);
            vec![Outline::Segment(a, b), wing(0.5), wing(-0.5)]
        }
        Tool::Frame => vec![Outline::Frame(Rect::from_two_pos(a, b))],
        Tool::Ellipse => vec![Outline::Ellipse(Rect::from_two_pos(a, b))],
        _ => vec![],
    }
}

fn bare(path: &Path, turns: u8, size: [usize; 2]) -> Result<ColorImage, String> {
    let photo = if ora::is_ora(path) {
        open_layers(path, turns, None)?.photo
    } else {
        image::full(path, turns, None).map_err(|e| tf!("снимок не прочитан: {}", e.message()))?
    };
    if photo.size != size {
        return Err(tr("файл снимка изменился, пока вы рисовали").into());
    }
    Ok(photo)
}

fn to_srgb(image: ColorImage, screen: Option<&[u8]>) -> ColorImage {
    screen.and_then(|icc| image::from_screen(&image, icc).ok()).unwrap_or(image)
}

fn draw_on(photo: &mut ColorImage, tiles: &[(Spot, Pixels)], screen: Option<&[u8]>) {
    for (spot, pixels) in tiles {
        let pixels = to_srgb(ColorImage::new([TILE; 2], pixels.to_vec()), screen).pixels;
        compose(photo, [0, 0], 255, [(*spot, &Arc::new(pixels))].into_iter());
    }
}

fn save_copy(path: &Path, turns: u8, size: [usize; 2], tiles: &[(Spot, Pixels)], screen: Option<&[u8]>) -> Result<PathBuf, String> {
    let mut photo = bare(path, turns, size)?;
    draw_on(&mut photo, tiles, screen);
    write_photo(path, &photo, tr("рисунок"))
}

pub fn deliver(path: &Path, copy: PathBuf, how: &How) -> Saved {
    match *how {
        How::Replace(window) => put_in_place(path, copy, |p| {
            // Свой поток: корзине нужен другой режим COM, чем чтению снимков.
            let bin = thread::scope(|s| s.spawn(|| crate::files::recycle(&[p.to_path_buf()], window)).join());
            bin.unwrap_or_else(|_| Err(tr("ошибка в программе").into()))
        }),
        _ => Saved { path: copy, replaced: false, trouble: None, updated: false },
    }
}

pub fn write_photo(path: &Path, photo: &ColorImage, word: &str) -> Result<PathBuf, String> {
    let source = ora::is_ora(path).then(|| ora::open(path).ok()?.1.source).flatten();
    let source = source.as_deref().and_then(|s| Path::new(s).file_name()).map_or(path.to_owned(), |s| path.with_file_name(s));
    let lossless = path.extension().is_some_and(|e| ["png", "bmp", "gif", "webp", "svg", "svgz", "ai", "psd", "psb", "ico", "tga"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    let bytes = image::encode(photo, !lossless, &source).map_err(|e| tf!("не удалось сжать: {}", e.message()))?;
    crate::write_copy(path, word, if lossless { "png" } else { "jpg" }, &bytes)
}

fn open_layers(path: &Path, turns: u8, screen: Option<&[u8]>) -> Result<Opened, String> {
    let (mut zip, book) = ora::open(path)?;
    let mut decoder = image::Decoder::new().map_err(|e| e.message())?;
    decoder.set_screen(screen);
    let [w, h] = book.size;
    let mut simplified = book.simplified;
    let mut photo = None;
    let mut layers: Vec<Layer> = vec![];
    for (i, piece) in book.layers.iter().enumerate() {
        let image = decoder.read(&zip.read(&piece.src)?, u32::MAX).map_err(|e| tf!("слой «{}» не прочитан: {}", piece.name, e.message()))?;
        let whole = piece.at == (0, 0) && image.size == book.size;
        let image = if whole { image } else {
            let mut full = ColorImage::filled(book.size, Color32::TRANSPARENT);
            for (n, c) in image.pixels.iter().enumerate().filter(|(_, c)| c.a() > 0) {
                let (x, y) = (piece.at.0 + (n % image.size[0]) as i64, piece.at.1 + (n / image.size[0]) as i64);
                if x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
                    full[(x as usize, y as usize)] = *c;
                } else {
                    simplified = true;
                }
            }
            full
        };
        let image = image::turn(image, turns);
        let base = i == 0 && whole && piece.visible && piece.opacity == 100;
        if i == 0 {
            layers.push(Layer::new(if base && !piece.name.is_empty() { &piece.name } else { tr("Фото") }, image.size));
            photo = Some(ColorImage::filled(image.size, Color32::TRANSPARENT));
        }
        if base {
            photo = Some(image);
        } else if i == 1 && piece.on_photo {
            layers[0].canvas = Canvas::from_image(&image, image.size);
        } else {
            let name = if piece.name.is_empty() { tf!("Слой {}", layers.len()) } else { piece.name.clone() };
            layers.push(Layer { name, canvas: Canvas::from_image(&image, image.size), opacity: piece.opacity, visible: piece.visible });
        }
    }
    Ok(Opened { photo: photo.ok_or(tr("в файле .ora нет слоёв"))?, layers, simplified })
}

fn save_layers(path: &Path, turns: u8, size: [usize; 2], layers: &[Layer], screen: Option<&[u8]>, known: Stamp) -> Result<Saved, String> {
    let png = |image: &ColorImage| image::encode(image, false, path).map_err(|e| tf!("не удалось сжать: {}", e.message()));
    let mut photo = bare(path, turns, size)?;
    let piece = |name: &str, src: &str| ora::Piece { name: name.into(), src: src.into(), opacity: 100, visible: true, ..Default::default() };
    let mut book = ora::Book { size, layers: vec![piece(&layers[0].name, "data/photo.png")], ..Default::default() };
    book.source = if ora::is_ora(path) { ora::open(path)?.1.source } else { Some(crate::file_name(path)) };
    let (base, drawn) = thread::scope(|s| {
        let base = s.spawn(|| png(&photo));
        let mut drawn = vec![];
        for (i, layer) in layers.iter().enumerate().filter(|(i, l)| *i > 0 || !l.canvas.tiles.is_empty()) {
            let spots = || layer.canvas.tiles.keys();
            let from = |v: Option<usize>| v.unwrap_or(0) * TILE;
            let to = |v: Option<usize>, side: usize| v.map_or(1, |v| ((v + 1) * TILE).min(side));
            let area = [from(spots().map(|k| k.0).min()), from(spots().map(|k| k.1).min()), to(spots().map(|k| k.0).max(), size[0]), to(spots().map(|k| k.1).max(), size[1])];
            let name = if i == 0 { tr("Рисунок на фото") } else { &layer.name };
            let mut piece = piece(name, &format!("data/layer{i}.png"));
            (piece.at, piece.on_photo) = ((area[0] as i64, area[1] as i64), i == 0);
            (piece.opacity, piece.visible) = (layer.opacity, layer.visible);
            drawn.push((piece.src.clone(), png(&to_srgb(layer.canvas.cut(area), screen))));
            book.layers.push(piece);
        }
        (base.join().unwrap_or_else(|_| Err(tr("ошибка в программе").into())), drawn)
    });
    let tiles: Vec<_> = flatten(layers).into_iter().collect();
    draw_on(&mut photo, &tiles, screen);
    let merged = png(&photo)?;
    drop(photo);
    let small = image::Decoder::new().and_then(|d| d.read(&merged, 256)).map_err(|e| e.message())?;
    let mut files = vec![
        ("mimetype".to_owned(), b"image/openraster".to_vec()),
        ("stack.xml".to_owned(), book.write().into_bytes()),
        ("data/photo.png".to_owned(), base?),
    ];
    for (name, bytes) in drawn {
        files.push((name, bytes?));
    }
    files.push(("Thumbnails/thumbnail.png".to_owned(), png(&small)?));
    files.push(("mergedimage.png".to_owned(), merged));
    let bytes = ora::pack(&files)?;
    if ora::is_ora(path) && known.is_some() && stamp(path) == known {
        // Сначала целиком рядом, потом на место: сбой посреди записи не испортит прежний файл.
        let fresh = crate::write_copy(path, "запись", "tmp", &bytes)?;
        if let Err(e) = std::fs::rename(&fresh, path) {
            let _ = std::fs::remove_file(&fresh);
            return Err(tf!("файл не обновлён: {}", e));
        }
        return Ok(Saved { path: path.to_owned(), replaced: true, trouble: None, updated: true });
    }
    let word = if ora::is_ora(path) { tr("копия") } else { tr("слои") };
    Ok(Saved { path: crate::write_copy(path, word, "ora", &bytes)?, replaced: false, trouble: None, updated: false })
}

fn put_in_place(path: &Path, copy: PathBuf, recycle: impl FnOnce(&Path) -> Result<bool, String>) -> Saved {
    let trouble = |copy, why: String| Saved { path: copy, replaced: false, trouble: Some(why), updated: false };
    match recycle(path) {
        Ok(true) => {}
        Ok(false) => return trouble(copy, tr("Windows не убрала его в корзину").into()),
        Err(e) => return trouble(copy, e),
    }
    let place = path.with_extension(copy.extension().unwrap_or_default());
    let place = if place.extension().is_some_and(|e| path.extension().is_some_and(|p| p.eq_ignore_ascii_case(e))) { path.to_owned() } else { place };
    let path = if !place.exists() && std::fs::rename(&copy, &place).is_ok() { place } else { copy };
    Saved { path, replaced: true, trouble: None, updated: false }
}

impl App {
    pub fn show_replaced(&mut self, old: &Path, new: PathBuf) {
        self.images.cache.retain(|k, _| k.0 != old && k.0 != new);
        self.details = None;
        let place = self.folders.iter().enumerate().find_map(|(f, folder)| Some((f, folder.photos.iter().position(|x| x.path == old)?)));
        let Some((f, p)) = place else { return };
        let photo = &mut self.folders[f].photos[p];
        let mut kept = Ok(());
        if new != old {
            kept = crate::library::carry(&[(old.to_owned(), new.clone())]);
        }
        if photo.turns != 0 {
            kept = kept.and(crate::library::set_turns(&new, 0));
        }
        photo.turns = 0;
        photo.path = new;
        photo.index();
        photo.stamp = (0, 0);
        if let Err(e) = kept {
            self.error = Some(tf!("Пометка не обновлена: {}", e));
        }
    }

    pub fn show_saved(&mut self, path: &Path, saved: Saved) {
        let name = crate::file_name(&saved.path);
        self.say(match saved.trouble {
            None if saved.replaced && !saved.updated => Ok(tf!("Сохранено: {}. Прежний файл в корзине", name)),
            None => Ok(tf!("Сохранено: {}", name)),
            Some(e) => Err(tf!("Оригинал не заменён: {}. Изменённое фото сохранено отдельно: {}", e, name)),
        });
        if saved.replaced {
            self.show_replaced(path, saved.path);
        } else {
            self.show_copy(path, saved.path, true, true);
        }
    }

    pub fn start_sketch(&mut self, (f, p): (usize, usize)) {
        if self.no_video(&[(f, p)]) {
            return;
        }
        let photo = &self.folders[f].photos[p];
        self.sketch = Some(Sketch::new(photo.path.clone(), photo.turns));
        (self.error, self.info) = (None, None);
        self.view(true);
        (self.shown, self.fade) = (None, None);
    }

    pub fn run_sketch(&mut self, ctx: &Context) -> bool {
        let Some(mut sketch) = self.sketch.take() else { return false };
        if ctx.input(|i| i.viewport().close_requested()) && (sketch.unsaved() || sketch.saving.is_some()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            sketch.quit = true;
            (sketch.asking, sketch.leaving) = (sketch.saving.is_none(), true);
        }
        let mut leave = false;
        match sketch.saving.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(Ok(saved))) => {
                self.show_saved(&sketch.path, saved);
                leave = true;
            }
            Some(Ok(Err(e))) => {
                self.say(Err(tf!("Рисунок не сохранён: {}", e)));
                (sketch.saving, sketch.quit) = (None, false);
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => sketch.saving = None,
            _ => {}
        }
        if !leave {
            let menu = Popup::is_any_open(ctx);
            leave = !menu && self.sketch_keys(ctx, &mut sketch);
            leave |= self.sketch_bar(ctx, &mut sketch);
            self.sketch_layers(ctx, &mut sketch);
            leave |= self.sketch_area(ctx, &mut sketch, menu);
            leave |= self.sketch_question(ctx, &mut sketch);
            self.images.submit();
        }
        if leave {
            if sketch.quit {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            self.view(true);
            ctx.request_repaint();
        } else {
            self.sketch = Some(sketch);
        }
        true
    }

    fn sketch_keys(&mut self, ctx: &Context, sketch: &mut Sketch) -> bool {
        if sketch.asking || sketch.saving.is_some() {
            return false;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        sketch.typed_v |= pressed(Key::V);
        let (command, shift) = ctx.input(|i| (i.modifiers.command, i.modifiers.shift));
        if command && pressed(Key::S) {
            (sketch.asking, sketch.leaving) = (sketch.ready(), false);
            return false;
        }
        if sketch.text.is_some() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                sketch.text = None;
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                sketch.finish_text(&self.pen);
            }
            return false;
        }
        if sketch.active.is_some() {
            return false;
        }
        if command && (pressed(Key::Z) || pressed(Key::Y)) {
            sketch.undo(pressed(Key::Z) && !shift);
        }
        if ctx.input(|i| i.modifiers.is_none()) {
            for (tool, key, ..) in TOOLS {
                if pressed(key) {
                    sketch.choose(&mut self.pen, tool);
                }
            }
            for (key, by) in [(Key::OpenBracket, 0.8), (Key::CloseBracket, 1.25)] {
                if pressed(key) {
                    match self.pen.tool {
                        Tool::Fill => self.pen.near = (self.pen.near * by).clamp(1.0, 128.0),
                        _ => self.pen.size = (self.pen.size * by).clamp(1.0, 100.0),
                    }
                }
            }
            if pressed(Key::F7) && self.layered(sketch) {
                self.pen.layers = !self.pen.layers;
            }
            if pressed(Key::F) {
                self.pen.solid = !self.pen.solid;
            }
            if pressed(Key::Delete) {
                sketch.delete();
            }
            if pressed(Key::Escape) && sketch.picked.is_some() {
                sketch.cancel_piece();
                return false;
            }
        }
        pressed(Key::Escape) && self.leave_sketch(sketch)
    }

    fn leave_sketch(&mut self, sketch: &mut Sketch) -> bool {
        (sketch.asking, sketch.leaving) = (sketch.unsaved(), true);
        !sketch.asking
    }

    fn sketch_bar(&mut self, ctx: &Context, sketch: &mut Sketch) -> bool {
        let mut leave = false;
        let sketch = std::cell::RefCell::new(sketch);
        let enabled = { let s = sketch.borrow(); s.saving.is_none() && !s.asking };
        let layered = self.layered(&sketch.borrow());
        crate::shell::work_bar(ctx, "sketch", enabled, |ui| {
            let mut sketch = sketch.borrow_mut();
            if look::primary(ui, sketch.ready(), tr("Сохранить")).on_hover_text("Ctrl+S").clicked() {
                (sketch.asking, sketch.leaving) = (true, false);
            }
            ui.add_space(8.0);
            if layered && look::toggle(ui, icon::LAYERS, tr("Слои"), "F7", self.pen.layers).clicked() {
                self.pen.layers = !self.pen.layers;
            }
            for (back, glyph, name, hint) in [(false, icon::REDO, tr("Вернуть"), "Ctrl+Y"), (true, icon::UNDO, tr("Отменить"), "Ctrl+Z")] {
                let steps = if back { &sketch.undo } else { &sketch.redo };
                let lifted = back && sketch.picked.as_ref().is_some_and(|p| p.piece.is_some());
                let ready = (!steps.is_empty() || lifted) && sketch.text.is_none();
                if ui.add_enabled_ui(ready, |ui| look::icon_button(ui, glyph, name, hint)).inner.clicked() {
                    sketch.undo(back);
                }
            }
            if sketch.saving.is_some() {
                ui.label(RichText::new(tr("Сохраняю…")).color(look::secondary()));
                ui.spinner();
            }
        }, |ui| {
            let mut sketch = sketch.borrow_mut();
            if look::icon_button(ui, icon::BACK, tr("Закончить"), "Esc").clicked() {
                (sketch.asking, sketch.leaving) = (sketch.unsaved(), true);
                leave = !sketch.asking;
            }
            ui.label(RichText::new(crate::file_name(&sketch.path)).font(look::strong(14.0)));
            let hint = if sketch.unsaved() { tr("Рисунок ещё не сохранён") } else { tr("Рисуйте прямо на фото") };
            ui.label(RichText::new(hint).color(look::secondary()));
        });
        leave
    }

    fn sketch_tools(&mut self, ctx: &Context, area: Rect, sketch: &mut Sketch) {
        if sketch.saving.is_some() {
            return;
        }
        crate::shell::bottom_pill(ctx, "sketch tools", area, |ui| {
            if sketch.asking {
                ui.disable();
            }
            let about = |tool: Tool| TOOLS.into_iter().find(|t| t.0 == tool).map_or(("", ""), |t| (tr(t.2), tr(t.3)));
            let mut pick = None;
            let mut tool = |ui: &mut Ui, tool: Tool, on: bool| {
                let (name, hint) = about(tool);
                if tool_button(ui, tool, name, hint, on).clicked() {
                    pick = Some(tool);
                    return true;
                }
                false
            };
            let now = self.pen.tool;
            for one in [Tool::Select, Tool::Brush, Tool::Eraser, Tool::Fill] {
                tool(ui, one, now == one);
            }
            if FIGURES.contains(&now) {
                self.pen.figure = now;
            }
            let figures = tool_button(ui, self.pen.figure, tr("Фигуры"), tr("линия, стрелка, прямоугольник, овал"), FIGURES.contains(&now));
            let corner = figures.rect.right_bottom() - Vec2::splat(4.0);
            ui.painter().add(Shape::convex_polygon(vec![corner, corner - vec2(4.0, 0.0), corner - vec2(0.0, 4.0)], look::muted(), Stroke::NONE));
            Popup::menu(&figures).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_width(220.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for one in FIGURES {
                        if tool(ui, one, now == one) {
                            ui.close();
                        }
                    }
                });
                let solid = look::row(ui, if self.pen.solid { icon::CHECK } else { "" }, tr("Закрашивать фигуры"), "F", 0.0, false);
                if solid.on_hover_text(tr("Прямоугольник и овал целиком, а не контуром")).clicked() {
                    self.pen.solid = !self.pen.solid;
                }
            });
            for one in [Tool::Text, Tool::Blur] {
                tool(ui, one, now == one);
            }
            look::divider(ui);
            let color = swatch(ui, tr("Цвет"), self.pen.color, false);
            Popup::menu(&color).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.set_width(COLORS.len() as f32 * 26.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (name, color) in COLORS {
                        if swatch(ui, tr(name), color, self.pen.color == color).clicked() {
                            self.pen.color = color;
                            ui.close();
                        }
                    }
                });
                ui.spacing_mut().slider_width = ui.available_width();
                let mut any = self.pen.color;
                if color_picker::color_picker_color32(ui, &mut any, color_picker::Alpha::Opaque) {
                    self.pen.color = any.to_opaque();
                }
                let (name, hint) = about(Tool::Pipette);
                if look::row(ui, icon::PIPETTE, name, "I", 0.0, now == Tool::Pipette).on_hover_text(hint).clicked() {
                    pick = Some(Tool::Pipette);
                    ui.close();
                }
            });
            ui.add_space(8.0);
            ui.spacing_mut().interact_size.y = 20.0;
            let (value, range, name, hint) = match now {
                Tool::Fill => (&mut self.pen.near, 1.0..=128.0, tr("Похожесть цвета"), tr("Насколько похожие цвета заливать, клавиши [ и ]")),
                _ => (&mut self.pen.size, 1.0..=100.0, tr("Толщина"), tr("Толщина линии и размер букв, клавиши [ и ]")),
            };
            let shown = *value as f64;
            let slider = ui.add(Slider::new(value, range).logarithmic(true).show_value(false)).on_hover_text(hint);
            slider.widget_info(|| WidgetInfo::slider(true, shown, name));
            ui.add_space(8.0);
            if let Some(tool) = pick {
                sketch.choose(&mut self.pen, tool);
            }
        });
    }

    fn sketch_area(&mut self, ctx: &Context, sketch: &mut Sketch, menu: bool) -> bool {
        let Some(screen) = self.images.get(&sketch.path, Size::Screen) else {
            CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
                ui.centered_and_justified(|ui| ui.label(RichText::new(tr("Загрузка…")).color(look::secondary())));
            });
            return false;
        };
        let Some(photo) = screen else {
            self.say(Err(tr("Этот файл не открывается, рисовать не на чем").into()));
            return true;
        };
        let size = photo.turned(sketch.turns);
        let canvas_size = [size.x as usize, size.y as usize];
        let layered = ora::is_ora(&sketch.path);
        if sketch.layers.is_empty() && !layered {
            sketch.layers.push(Layer::new(tr("Фото"), canvas_size));
        }
        if let Err(e) = sketch.load_photo(&mut self.pen, ctx, &self.images.screen) {
            self.say(Err(e));
            if layered {
                return true;
            }
        }
        if sketch.layers.is_empty() {
            CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
                ui.centered_and_justified(|ui| ui.label(RichText::new(tr("Открываю слои…")).color(look::secondary())));
            });
            return false;
        }
        CentralPanel::default().frame(egui::Frame::NONE.fill(crate::SHADE)).show(ctx, |ui| {
            let area = ui.max_rect();
            let response = ui.interact(area, ui.id().with("canvas"), Sense::click_and_drag());
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, tr("Холст")));
            let ready = !sketch.asking && sketch.saving.is_none();
            let space = sketch.text.is_none() && ui.input(|i| i.key_down(Key::Space));
            let hand = space || response.dragged_by(PointerButton::Middle) || response.dragged_by(PointerButton::Secondary);
            let room = crate::shell::above_pill(area);
            let base = fit(size, room, 1.0 / ui.ctx().pixels_per_point());
            let rect = self.pan_zoom(ui, &response, room, base, None, if hand { response.drag_delta() } else { Vec2::ZERO });
            let (photo, _) = self.sharpest(&sketch.path, photo, rect.size() * ui.ctx().pixels_per_point());
            let scale = rect.width() / size.x;
            let on_photo = |p: Pos2| ((p - rect.min) / scale).to_pos2();
            let on_screen = |p: Pos2| rect.min + p.to_vec2() * scale;

            let (events, even) = ui.input(|i| (i.events.clone(), i.modifiers.shift));
            for event in events {
                match event {
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers } if ready && !menu && !space && response.contains_pointer() => {
                        self.error = None;
                        sketch.begin(&mut self.pen, on_photo(pos), modifiers.command);
                    }
                    Event::Copy | Event::Cut if ready && sketch.text.is_none() && sketch.active.is_none() => {
                        if let Some(image) = sketch.selected() {
                            ui.ctx().copy_image(image);
                            if matches!(event, Event::Cut) {
                                sketch.delete();
                            }
                        }
                    }
                    Event::Key { key: Key::V, pressed: false, .. } => {
                        let typed = std::mem::take(&mut sketch.typed_v);
                        if !typed && ready && sketch.text.is_none() && sketch.active.is_none() {
                            match arboard::Clipboard::new().and_then(|mut c| c.get_image()) {
                                Ok(i) => {
                                    let image = ColorImage::from_rgba_unmultiplied([i.width, i.height], &i.bytes);
                                    sketch.paste(&mut self.pen, &image, on_photo(rect.intersect(area).center()));
                                    self.error = None;
                                }
                                Err(_) => self.say(Err(tr("В буфере обмена нет картинки").into())),
                            }
                        }
                    }
                    Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, .. } if sketch.active.is_some() => {
                        sketch.extend(&self.pen, on_photo(pos));
                        sketch.finish(&self.pen, even);
                    }
                    Event::PointerMoved(pos) => sketch.extend(&self.pen, on_photo(pos)),
                    _ => {}
                }
            }
            if sketch.active.is_some() && !ui.input(|i| i.pointer.primary_down()) {
                sketch.finish(&self.pen, even);
            }

            if let Some(notice) = sketch.notice.take() {
                self.say(Err(notice));
            }
            let painter = ui.painter().with_clip_rect(rect.intersect(area));
            match &mut sketch.base {
                Some(base) => base.show(&painter, rect, 255),
                None => crate::draw(&painter, &photo.texture, rect, sketch.turns, 1.0),
            }
            for layer in sketch.layers.iter_mut().take(sketch.current + 1) {
                layer.canvas.show(&painter, rect, layer.alpha());
            }
            let alpha = sketch.layers[sketch.current].alpha();
            let width = sketch.width(&self.pen);
            let place = |p: &Picked| Rect::from_min_max(on_screen(p.rect().min), on_screen(p.rect().max));
            if let Some(picked) = &mut sketch.picked {
                let place = place(picked);
                if let Some((piece, _)) = &mut picked.piece {
                    piece.show(&painter, place, alpha);
                }
            }
            if let Some(active) = sketch.active.as_ref().filter(|_| free_hand(&self.pen).is_none()) {
                let line = Stroke::new(width * scale, faded(self.pen.color, alpha));
                for outline in figure(self.pen.tool, active.from, active.to, width, even) {
                    match outline {
                        Outline::Segment(a, b) => {
                            painter.line_segment([on_screen(a), on_screen(b)], line);
                            for end in [a, b] {
                                painter.circle_filled(on_screen(end), line.width / 2.0, line.color);
                            }
                        }
                        Outline::Frame(r) if self.pen.solid => {
                            let r = Rect::from_min_max(on_screen(r.min), on_screen(r.max));
                            painter.rect_filled(r.expand(line.width / 2.0), 0.0, line.color);
                        }
                        Outline::Ellipse(r) if self.pen.solid => {
                            let radii = r.size() / 2.0 * scale + Vec2::splat(line.width / 2.0);
                            painter.add(epaint::EllipseShape::filled(on_screen(r.center()), radii, line.color));
                        }
                        Outline::Frame(r) => {
                            painter.rect_stroke(Rect::from_min_max(on_screen(r.min), on_screen(r.max)), 0.0, line, StrokeKind::Middle);
                        }
                        Outline::Ellipse(r) => {
                            painter.add(epaint::EllipseShape::stroke(on_screen(r.center()), r.size() / 2.0 * scale, line));
                        }
                    }
                }
            }
            for layer in sketch.layers.iter_mut().skip(sketch.current + 1) {
                layer.canvas.show(&painter, rect, layer.alpha());
            }
            if let Some(picked) = &sketch.picked {
                marquee(&painter, place(picked));
            } else if let Some(active) = sketch.active.as_ref().filter(|_| matches!(self.pen.tool, Tool::Select | Tool::Blur)) {
                marquee(&painter, Rect::from_two_pos(on_screen(active.from), on_screen(active.to)).intersect(rect));
            }
            self.sketch_text(ui, area, sketch, &on_screen, scale);
            if let Some(mouse) = response.hover_pos().filter(|_| ready) {
                let radius = width * scale / 2.0;
                let round = free_hand(&self.pen).is_some() && radius >= 3.0 && !hand;
                ui.ctx().set_cursor_icon(match self.pen.tool {
                    _ if hand => CursorIcon::Grab,
                    tool if tool.reads_photo() && sketch.photo.is_none() => CursorIcon::Progress,
                    Tool::Select if sketch.picked.as_ref().is_some_and(|p| p.rect().contains(on_photo(mouse))) => CursorIcon::Move,
                    Tool::Text => CursorIcon::Text,
                    _ if round => CursorIcon::None,
                    _ => CursorIcon::Crosshair,
                });
                if let Some(color) = sketch.color_at(on_photo(mouse)).filter(|_| self.pen.tool == Tool::Pipette && !hand) {
                    let ring = Stroke::new(2.0_f32, Color32::WHITE);
                    ui.painter().circle(mouse + vec2(20.0, -20.0), 12.0, color, ring);
                    ui.painter().circle_stroke(mouse + vec2(20.0, -20.0), 13.5, Stroke::new(1.0_f32, Color32::BLACK));
                }
                if round {
                    ui.painter().circle_stroke(mouse, radius + 1.0, Stroke::new(1.0_f32, Color32::BLACK));
                    ui.painter().circle_stroke(mouse, radius, Stroke::new(1.0_f32, Color32::WHITE));
                }
            }
            self.sketch_tools(ctx, area, sketch);
            self.toast(ctx, area, true);
        });
        false
    }

    fn layered(&self, sketch: &Sketch) -> bool {
        self.pen.advanced || ora::is_ora(&sketch.path)
    }

    fn sketch_layers(&mut self, ctx: &Context, sketch: &mut Sketch) {
        if !self.pen.layers || !self.layered(sketch) || sketch.layers.is_empty() {
            return;
        }
        let photo = self.images.get(&sketch.path, Size::Screen).flatten();
        let frame = egui::Frame::NONE.fill(look::sidebar()).inner_margin(12);
        SidePanel::right("layers").frame(frame).resizable(false).exact_width(240.0).show(ctx, |ui| {
            if sketch.asking || sketch.saving.is_some() {
                ui.disable();
            }
            let (i, count) = (sketch.current, sketch.layers.len());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let mergeable = i > 0 && sketch.layers[i].visible && sketch.layers[i - 1].visible;
                let act = |ui: &mut Ui, on: bool, glyph, name, hint| ui.add_enabled_ui(on, |ui| look::icon_button(ui, glyph, name, hint)).inner.clicked();
                if act(ui, true, icon::ADD, tr("Новый слой"), "") {
                    sketch.add_layer(&self.pen);
                }
                if act(ui, i > 0, icon::COPY, tr("Копия слоя"), "") {
                    sketch.copy_layer(&self.pen);
                }
                if act(ui, i > 0 && i + 1 < count, icon::UP, tr("Поднять слой"), tr("или перетащите строку")) {
                    sketch.move_layer(&self.pen, i, i + 1);
                }
                if act(ui, i > 1, icon::DOWN, tr("Опустить слой"), tr("или перетащите строку")) {
                    sketch.move_layer(&self.pen, i, i - 1);
                }
                if act(ui, mergeable, icon::MERGE, tr("Объединить с нижним"), "") {
                    sketch.merge_down(&self.pen);
                }
                if act(ui, i > 0, icon::DELETE, tr("Удалить слой"), "") {
                    sketch.delete_layer(&self.pen);
                }
            });
            let i = sketch.current;
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Непрозрачность")).color(look::secondary()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(format!("{} %", sketch.layers[i].opacity)));
            });
            let mut opacity = sketch.layers[i].opacity;
            let slider = ui.add_enabled_ui(i > 0, |ui| {
                ui.spacing_mut().slider_width = ui.available_width();
                ui.spacing_mut().interact_size.y = 20.0;
                ui.add(Slider::new(&mut opacity, 0..=100).show_value(false))
            });
            if slider.inner.changed() {
                if !sketch.tuning {
                    sketch.restack(&self.pen, |_| {});
                }
                sketch.tuning = true;
                sketch.layers[i].opacity = opacity;
            }
            sketch.tuning &= slider.inner.dragged();
            ui.add_space(8.0);
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                self.layer_rows(ui, sketch, photo);
            });
        });
    }

    fn layer_rows(&mut self, ui: &mut Ui, sketch: &mut Sketch, photo: Option<crate::Loaded>) {
        const HIGH: f32 = 52.0;
        let (count, top) = (sketch.layers.len(), ui.cursor().top());
        let (mut chosen, mut switched, mut moved) = (None, None, None);
        for i in (0..count).rev() {
            let layer = &mut sketch.layers[i];
            let on = i == sketch.current;
            let (rect, row) = ui.allocate_exact_size(vec2(ui.available_width(), HIGH), Sense::click_and_drag());
            row.widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), on, &layer.name));
            let fill = if on { look::raised() } else if row.hovered() { look::card() } else { Color32::TRANSPARENT };
            let line = if row.has_focus() { look::secondary() } else if on { look::hairline() } else { Color32::TRANSPARENT };
            ui.painter().rect(rect, 8.0, fill, Stroke::new(1.0_f32, line), StrokeKind::Inside);
            let [w, h] = layer.canvas.size.map(|v| v as f32);
            let slot = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(48.0, 36.0));
            let small = Rect::from_center_size(slot.center(), vec2(w, h) * (slot.width() / w).min(slot.height() / h));
            let painter = ui.painter().with_clip_rect(small.intersect(ui.clip_rect()));
            painter.rect_filled(small, 0.0, Color32::from_gray(190));
            if let Some(base) = sketch.base.as_mut().filter(|_| i == 0) {
                base.show(&painter, small, 255);
            } else if let Some(photo) = photo.as_ref().filter(|_| i == 0) {
                crate::draw(&painter, &photo.texture, small, sketch.turns, 1.0);
            }
            layer.canvas.show(&painter, small, 255);
            let ink = if !layer.visible { look::muted() } else if on { look::ink() } else { look::secondary() };
            let text = WidgetText::from(RichText::new(&layer.name).color(ink)).into_galley(ui, Some(TextWrapMode::Truncate), 104.0, TextStyle::Body);
            ui.painter().galley(pos2(slot.right() + 12.0, rect.center().y - text.size().y / 2.0), text, ink);
            if i > 0 {
                let eye = Rect::from_center_size(pos2(rect.right() - 24.0, rect.center().y), Vec2::splat(look::ROW));
                let (glyph, name) = if layer.visible { (icon::SHOWN, tr("Скрыть слой")) } else { (icon::HIDDEN, tr("Показать слой")) };
                let mut corner = ui.new_child(UiBuilder::new().id_salt(i).max_rect(eye));
                if look::icon_button(&mut corner, glyph, name, "").clicked() {
                    switched = Some(i);
                }
            }
            if row.clicked() {
                chosen = Some(i);
            }
            if let Some(mouse) = row.interact_pointer_pos().filter(|_| i > 0 && (row.dragged() || row.drag_stopped())) {
                let over = ((mouse.y - top) / (HIGH + 4.0)).max(0.0) as usize;
                let to = (count - 1).saturating_sub(over).max(1);
                if row.drag_stopped() {
                    moved = Some((i, to));
                } else if to != i {
                    let edge = (count - 1 - to) as f32 + if to < i { 1.0 } else { 0.0 };
                    let y = top + edge * (HIGH + 4.0) - 2.0;
                    ui.painter().hline(rect.x_range(), y, Stroke::new(2.0_f32, look::accent()));
                }
            }
        }
        if let Some(i) = chosen.filter(|i| *i != sketch.current) {
            sketch.settle(&self.pen);
            sketch.picked = None;
            sketch.current = i;
        }
        if let Some(i) = switched {
            sketch.restack(&self.pen, |s| s.layers[i].visible ^= true);
        }
        if let Some((from, to)) = moved {
            sketch.move_layer(&self.pen, from, to);
        }
    }

    fn sketch_text(&mut self, ui: &Ui, visible: Rect, sketch: &mut Sketch, on_screen: &dyn Fn(Pos2) -> Pos2, scale: f32) {
        let letters = sketch.letters(&self.pen) * scale;
        let (color, enabled) = (self.pen.color, !sketch.asking && sketch.saving.is_none());
        let Some((at, text)) = &mut sketch.text else { return };
        let font = FontId::proportional(letters);
        let wide = ui.painter().layout_no_wrap(text.clone(), font.clone(), color).size().x + letters;
        let id = Id::new("caption");
        let area = Area::new(id).order(egui::Order::Middle).fixed_pos(on_screen(*at)).constrain(false).enabled(enabled);
        area.show(ui.ctx(), |ui| {
            ui.set_clip_rect(visible);
            ui.set_max_width(wide);
            let field = TextEdit::multiline(text).id(id.with("field")).frame(false).margin(Margin::ZERO);
            let field = field.desired_rows(1).desired_width(wide).font(font).text_color(color);
            let field = ui.add(field);
            field.request_focus();
            ui.painter().rect_stroke(field.rect.expand(4.0), 4.0, Stroke::new(1.0_f32, look::accent()), StrokeKind::Outside);
        });
    }

    fn sketch_question(&mut self, ctx: &Context, sketch: &mut Sketch) -> bool {
        if !sketch.asking {
            return false;
        }
        let mut leave = false;
        let frame = egui::Frame::NONE.fill(look::card()).stroke(Stroke::new(1.0_f32, look::hairline())).corner_radius(16).inner_margin(24);
        let modal = Modal::new(Id::new("keep sketch")).frame(frame).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.label(RichText::new(tr("Как сохранить рисунок?")).size(18.0));
            ui.add_space(12.0);
            let layered = ora::is_ora(&sketch.path);
            let same = layered && !sketch.simplified;
            let choices = [
                (layered, tr("Готовым фото"), tr("Рядом появится JPEG, слои сведены в один"), How::Copy),
                (!layered, tr("Отдельной копией"), tr("Рядом появится новое фото, оригинал не изменится"), How::Copy),
                (!layered && !crate::formats::keeps_original(&sketch.path), tr("Вместо оригинала"), tr(REPLACE), How::Replace(self.window)),
                (self.layered(sketch), tr("Со слоями"), if same { tr("Обновить этот файл .ora") } else { tr("Файл .ora рядом: продолжить позже или открыть в Krita. Внутри и фото без рисунка") }, How::Layers),
            ];
            for (fits, name, hint, how) in choices {
                if fits && choice(ui, name, hint).clicked() {
                    sketch.save(&self.pen, ctx, how, self.images.screen.clone());
                }
                ui.add_space(if fits { 8.0 } else { 0.0 });
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if sketch.leaving && ui.button(tr("Не сохранять")).clicked() {
                    leave = true;
                }
                if ui.button(tr("Рисовать дальше")).on_hover_text("Esc").clicked() {
                    (sketch.asking, sketch.quit) = (false, false);
                }
            });
        });
        if modal.should_close() {
            (sketch.asking, sketch.quit) = (false, false);
        }
        leave
    }
}

pub fn choice(ui: &mut Ui, name: &str, hint: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 60.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), name));
    let line = if response.has_focus() { look::secondary() } else { look::hairline() };
    let fill = if response.hovered() { look::raised() } else { Color32::TRANSPARENT };
    ui.painter().rect(rect, 8.0, fill, Stroke::new(1.0_f32, line), StrokeKind::Inside);
    ui.painter().text(rect.min + vec2(16.0, 10.0), Align2::LEFT_TOP, name, FontId::proportional(14.0), look::ink());
    ui.painter().text(rect.min + vec2(16.0, 32.0), Align2::LEFT_TOP, hint, FontId::proportional(12.0), look::secondary());
    response
}

pub fn marquee(painter: &Painter, r: Rect) {
    painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, Color32::BLACK), StrokeKind::Middle);
    let around = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    painter.extend(Shape::dashed_line(&around, Stroke::new(1.0_f32, Color32::WHITE), 5.0, 5.0));
}

fn tool_button(ui: &mut Ui, tool: Tool, name: &str, hint: &str, on: bool) -> Response {
    let glyph = match tool {
        Tool::Brush => icon::BRUSH,
        Tool::Eraser => icon::ERASER,
        Tool::Text => icon::TEXT,
        Tool::Pipette => icon::PIPETTE,
        _ => "",
    };
    let response = look::toggle(ui, glyph, name, hint, on);
    let line = Stroke::new(1.3_f32, if on || response.hovered() { look::ink() } else { look::secondary() });
    let r = Rect::from_center_size(response.rect.center(), Vec2::splat(14.0));
    let painter = ui.painter();
    match tool {
        Tool::Line | Tool::Arrow => {
            painter.line_segment([r.left_bottom(), r.right_top()], line);
            if tool == Tool::Arrow {
                painter.line_segment([r.right_top(), r.right_top() - vec2(7.0, 0.0)], line);
                painter.line_segment([r.right_top(), r.right_top() + vec2(0.0, 7.0)], line);
            }
        }
        Tool::Frame => {
            painter.rect_stroke(r.shrink2(vec2(0.0, 1.5)), 1.0, line, StrokeKind::Middle);
        }
        Tool::Ellipse => {
            painter.circle_stroke(r.center(), 7.0, line);
        }
        Tool::Select => {
            let around = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            painter.extend(Shape::dashed_line(&around, line, 3.0, 2.5));
        }
        Tool::Fill => {
            let at = |x: f32, y: f32| r.min + vec2(x, y);
            painter.add(Shape::closed_line(vec![at(5.5, 1.5), at(11.5, 7.5), at(6.0, 13.0), at(0.0, 7.0)], line));
            painter.line_segment([at(0.5, 7.5), at(11.0, 7.5)], line);
            painter.circle_filled(at(13.5, 11.5), 1.7, line.color);
        }
        Tool::Blur => {
            for i in 0..9 {
                let cell = Rect::from_min_size(r.min + vec2((i % 3) as f32, (i / 3) as f32) * 5.0, Vec2::splat(4.0));
                painter.rect_filled(cell, 0.0, line.color.gamma_multiply(if i % 2 == 0 { 1.0 } else { 0.4 }));
            }
        }
        _ => {}
    }
    response
}

fn swatch(ui: &mut Ui, name: &str, color: Color32, on: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, look::ROW), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), on, name));
    let painter = ui.painter();
    painter.circle(rect.center(), 8.0, color, Stroke::new(1.0_f32, look::muted()));
    if on || response.has_focus() || response.hovered() {
        let ring = if on { look::ink() } else { look::muted() };
        painter.circle_stroke(rect.center(), 11.0, Stroke::new(1.5_f32, ring));
    }
    response.on_hover_text(name)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const RED: Color32 = Color32::from_rgb(200, 0, 0);

    fn at(canvas: &Canvas, x: usize, y: usize) -> Color32 {
        canvas.tiles.get(&(x / TILE, y / TILE)).map_or(Color32::TRANSPARENT, |t| t.pixels[(y % TILE) * TILE + x % TILE])
    }

    #[test]
    fn strokes_erase_and_undo() {
        let mut sketch = Sketch::new("x.jpg".into(), 0);
        sketch.layers = vec![Layer::new("Фото", [1500, 600])];
        let mut pen = Pen { tool: Tool::Brush, color: RED, size: 10.0, ..Pen::default() };
        let look = |s: &Sketch, x, y| at(&s.layers[0].canvas, x, y);
        sketch.begin(&mut pen, pos2(200.0, 100.0), false);
        sketch.extend(&pen, pos2(300.0, 100.0));
        sketch.extend(&pen, pos2(400.0, 100.0));
        sketch.finish(&pen, false);
        assert_eq!([200, 255, 256, 300, 400].map(|x| look(&sketch, x, 100)), [RED; 5]);
        assert_eq!((look(&sketch, 300, 104), look(&sketch, 300, 106)), (RED, Color32::TRANSPARENT));
        assert_eq!(sketch.undo.len(), 1, "мазок отменяется целиком");
        pen.tool = Tool::Eraser;
        sketch.begin(&mut pen, pos2(300.0, 100.0), false);
        sketch.finish(&pen, false);
        sketch.begin(&mut pen, pos2(1400.0, 500.0), false);
        sketch.finish(&pen, false);
        assert_eq!((look(&sketch, 300, 100), look(&sketch, 330, 100)), (Color32::TRANSPARENT, RED));
        assert_eq!((sketch.undo.len(), sketch.layers[0].canvas.tiles.len()), (2, 2));
        sketch.undo(true);
        assert_eq!(look(&sketch, 300, 100), RED);
        sketch.undo(true);
        assert!(sketch.layers[0].canvas.tiles.is_empty() && !sketch.unsaved());
        sketch.undo(true);
        sketch.undo(false);
        sketch.undo(false);
        assert_eq!((look(&sketch, 300, 100), look(&sketch, 330, 100)), (Color32::TRANSPARENT, RED));
        sketch.undo(true);
        pen.tool = Tool::Arrow;
        sketch.begin(&mut pen, pos2(1490.0, 590.0), false);
        sketch.extend(&pen, pos2(5000.0, -9000.0));
        sketch.finish(&pen, false);
        assert!(sketch.redo.is_empty());
        assert_eq!(look(&sketch, 1492, 584), RED);
    }

    fn opened(tool: Tool) -> (Sketch, Pen) {
        let mut photo = ColorImage::filled([600, 400], Color32::from_gray(100));
        for (i, p) in photo.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 600, i / 600);
            if (250..270).contains(&x) && (100..120).contains(&y) {
                *p = Color32::WHITE;
            } else if x >= 300 {
                *p = Color32::from_gray(20);
            }
        }
        let mut sketch = Sketch::new("x.jpg".into(), 0);
        (sketch.layers, sketch.photo) = (vec![Layer::new("Фото", [600, 400])], Some(photo));
        (sketch, Pen { tool, color: RED, size: 10.0, ..Pen::default() })
    }

    fn seen(s: &Sketch, x: usize, y: usize) -> Color32 {
        s.color_at(pos2(x as f32 + 0.5, y as f32 + 0.5)).unwrap()
    }

    fn drag(s: &mut Sketch, pen: &mut Pen, a: Pos2, b: Pos2, copy: bool) {
        s.begin(pen, a, copy);
        s.extend(pen, b);
        s.finish(pen, false);
    }

    #[test]
    fn fills_and_picks_color() {
        let (mut sketch, mut pen) = opened(Tool::Fill);
        let gray = Color32::from_gray(100);
        sketch.begin(&mut pen, pos2(5.0, 5.0), false);
        assert_eq!([(0, 0), (299, 399), (249, 110), (280, 110)].map(|(x, y)| seen(&sketch, x, y)), [RED; 4]);
        assert_eq!([(260, 110), (300, 0)].map(|(x, y)| seen(&sketch, x, y)), [Color32::WHITE, Color32::from_gray(20)]);
        sketch.undo(true);
        assert_eq!(seen(&sketch, 0, 0), gray);
        pen.tool = Tool::Line;
        drag(&mut sketch, &mut pen, pos2(-20.0, 200.0), pos2(620.0, 200.0), false);
        (pen.tool, pen.near, pen.color) = (Tool::Fill, 90.0, Color32::BLUE);
        sketch.begin(&mut pen, pos2(5.0, 300.0), false);
        assert_eq!([(5, 390), (590, 390), (5, 200), (5, 5)].map(|(x, y)| seen(&sketch, x, y)), [Color32::BLUE, Color32::BLUE, RED, gray]);
        sketch.begin(&mut pen, pos2(-5.0, 700.0), false);
        assert_eq!(sketch.undo.len(), 2);
        pen.tool = Tool::Line;
        for (y, color) in [(200.0, RED), (5.0, gray)] {
            sketch.choose(&mut pen, Tool::Pipette);
            sketch.choose(&mut pen, Tool::Pipette);
            sketch.begin(&mut pen, pos2(5.0, y), false);
            assert!(pen.color == color && pen.tool == Tool::Line);
        }
    }

    #[test]
    fn moves_copies_and_pastes() {
        let (mut sketch, mut pen) = opened(Tool::Select);
        let (gray, dark) = (Color32::from_gray(100), Color32::from_gray(20));
        let look = |s: &Sketch, spots: [(usize, usize); 3]| spots.map(|(x, y)| seen(s, x, y));
        drag(&mut sketch, &mut pen, pos2(10.0, 10.0), pos2(60.0, 40.0), false);
        assert!(!sketch.unsaved(), "одно выделение ничего не меняет");
        drag(&mut sketch, &mut pen, pos2(20.0, 20.0), pos2(420.0, 220.0), false);
        assert!(sketch.unsaved());
        drag(&mut sketch, &mut pen, pos2(420.0, 220.0), pos2(430.0, 220.0), false);
        sketch.drop_piece();
        assert_eq!(look(&sketch, [(10, 10), (420, 210), (469, 239)]), [Color32::WHITE, gray, gray]);
        assert_eq!(look(&sketch, [(419, 210), (470, 239), (60, 40)]), [dark, dark, gray]);
        assert_eq!(sketch.undo.len(), 1);
        sketch.undo(true);
        assert_eq!(look(&sketch, [(10, 10), (420, 210), (469, 239)]), [gray, dark, dark]);
        drag(&mut sketch, &mut pen, pos2(10.0, 10.0), pos2(60.0, 40.0), false);
        drag(&mut sketch, &mut pen, pos2(20.0, 20.0), pos2(600.0, -5.0), true);
        sketch.drop_piece();
        assert_eq!(look(&sketch, [(10, 10), (595, 3), (580, 3)]), [gray, gray, dark]);
        drag(&mut sketch, &mut pen, pos2(10.0, 10.0), pos2(60.0, 40.0), false);
        drag(&mut sketch, &mut pen, pos2(20.0, 20.0), pos2(300.0, 300.0), false);
        sketch.undo(true);
        assert_eq!((seen(&sketch, 10, 10), sketch.undo.len()), (gray, 1));
        drag(&mut sketch, &mut pen, pos2(10.0, 10.0), pos2(60.0, 40.0), false);
        assert_eq!(sketch.selected().unwrap().size, [50, 30]);
        sketch.delete();
        assert_eq!((seen(&sketch, 10, 10), sketch.undo.len()), (Color32::WHITE, 2));
        sketch.paste(&mut pen, &ColorImage::filled([30, 20], RED), pos2(0.0, 0.0));
        sketch.paste(&mut pen, &ColorImage::filled([700, 10], Color32::BLUE), pos2(300.0, 390.0));
        sketch.drop_piece();
        assert_eq!(look(&sketch, [(0, 0), (29, 19), (599, 390)]), [RED, RED, Color32::BLUE]);
    }

    #[test]
    fn blur_leaves_no_details() {
        let (mut sketch, mut pen) = opened(Tool::Blur);
        let photo = sketch.photo.as_mut().unwrap();
        for (i, p) in photo.pixels.iter_mut().enumerate() {
            *p = if i % 600 / 3 % 2 == 0 { Color32::TRANSPARENT } else { Color32::BLACK };
        }
        drag(&mut sketch, &mut pen, pos2(200.0, 100.0), pos2(320.0, 140.0), false);
        let row: Vec<_> = (200..320).map(|x| seen(&sketch, x, 120).r()).collect();
        assert!(row.iter().all(|v| (100..156).contains(v)), "столбики видны: {row:?}");
        let raw = |x, y| at(&sketch.layers[0].canvas, x, y).a();
        assert_eq!([raw(200, 100), raw(319, 139), raw(199, 120), raw(320, 120)], [255, 255, 0, 0], "просвечивает или вылезло");
        sketch.undo(true);
        assert!(!sketch.unsaved());
    }

    #[test]
    fn layers_stack_and_undo() {
        let (mut sketch, mut pen) = opened(Tool::Frame);
        let (gray, near) = (Color32::from_gray(100), |a: Color32, b: Color32| a.to_array().iter().zip(b.to_array()).all(|(a, b)| a.abs_diff(b) <= 2));
        pen.solid = true;
        let names = |s: &Sketch| s.layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>().join(", ");
        let saved = |s: &Sketch, x: usize, y: usize| {
            let mut out = s.photo.clone().unwrap();
            let tiles = flatten(&s.layers);
            compose(&mut out, [0, 0], 255, tiles.iter().map(|(k, p)| (*k, p)));
            out[(x, y)]
        };
        sketch.add_layer(&pen);
        drag(&mut sketch, &mut pen, pos2(20.0, 20.0), pos2(120.0, 120.0), false);
        sketch.add_layer(&pen);
        pen.color = Color32::BLUE;
        drag(&mut sketch, &mut pen, pos2(60.0, 60.0), pos2(200.0, 200.0), false);
        assert_eq!((names(&sketch), sketch.current), ("Фото, Слой 1, Слой 2".into(), 2));
        assert_eq!([(30, 30), (100, 100), (150, 150)].map(|(x, y)| seen(&sketch, x, y)), [RED, Color32::BLUE, Color32::BLUE]);
        sketch.restack(&pen, |s| s.layers[2].opacity = 50);
        assert!(near(seen(&sketch, 100, 100), Color32::from_rgb(100, 0, 127)) && near(seen(&sketch, 150, 150), Color32::from_rgb(50, 50, 177)));
        for (x, y) in [(100, 100), (150, 150), (30, 30), (5, 5)] {
            assert!(near(saved(&sketch, x, y), seen(&sketch, x, y)), "{x} {y}");
        }
        sketch.move_layer(&pen, 2, 0);
        assert_eq!((names(&sketch), sketch.current, seen(&sketch, 100, 100)), ("Фото, Слой 2, Слой 1".into(), 1, RED));
        let steps = sketch.undo.len();
        sketch.move_layer(&pen, 0, 2);
        sketch.move_layer(&pen, 1, 1);
        assert_eq!(sketch.undo.len(), steps);
        sketch.undo(true);
        let before = [(30, 30), (100, 100), (150, 150), (5, 5)].map(|(x, y)| seen(&sketch, x, y));
        sketch.merge_down(&pen);
        let after = [(30, 30), (100, 100), (150, 150), (5, 5)].map(|(x, y)| seen(&sketch, x, y));
        assert!(before.iter().zip(after).all(|(a, b)| near(*a, b)) && sketch.layers.len() == 2, "{before:?} {after:?}");
        sketch.restack(&pen, |s| s.layers[1].visible = false);
        let steps = sketch.undo.len();
        drag(&mut sketch, &mut pen, pos2(300.0, 300.0), pos2(350.0, 350.0), false);
        assert!(sketch.undo.len() == steps && sketch.notice.take().is_some());
        assert_eq!((saved(&sketch, 30, 30), seen(&sketch, 30, 30)), (gray, gray));
        while !sketch.undo.is_empty() {
            sketch.undo(true);
        }
        assert_eq!((names(&sketch), sketch.current, seen(&sketch, 30, 30)), ("Фото".into(), 0, gray));
        while !sketch.redo.is_empty() {
            sketch.undo(false);
        }
        assert!(sketch.layers.len() == 2 && !sketch.layers[1].visible);
    }

    #[test]
    fn selection_and_blur_respect_layers() {
        let (mut sketch, mut pen) = opened(Tool::Frame);
        let gray = Color32::from_gray(100);
        pen.solid = true;
        sketch.add_layer(&pen);
        drag(&mut sketch, &mut pen, pos2(20.0, 20.0), pos2(60.0, 60.0), false);
        pen.tool = Tool::Select;
        drag(&mut sketch, &mut pen, pos2(5.0, 5.0), pos2(80.0, 80.0), false);
        drag(&mut sketch, &mut pen, pos2(40.0, 40.0), pos2(40.0, 240.0), false);
        sketch.drop_piece();
        assert_eq!([(40, 40), (40, 240), (8, 208)].map(|(x, y)| seen(&sketch, x, y)), [gray, RED, gray]);
        assert_eq!(at(&sketch.layers[1].canvas, 8, 208), Color32::TRANSPARENT);
        drag(&mut sketch, &mut pen, pos2(100.0, 100.0), pos2(150.0, 150.0), false);
        drag(&mut sketch, &mut pen, pos2(120.0, 120.0), pos2(200.0, 200.0), false);
        assert!(sketch.notice.take().is_some() && sketch.picked.as_ref().unwrap().piece.is_none());
        sketch.restack(&pen, |s| s.layers[1].opacity = 40);
        sketch.choose(&mut pen, Tool::Blur);
        drag(&mut sketch, &mut pen, pos2(240.0, 90.0), pos2(280.0, 130.0), false);
        assert_eq!((sketch.layers.len(), sketch.current, sketch.layers[2].opacity), (3, 2, 100));
        assert_eq!(at(&sketch.layers[2].canvas, 260, 110).a(), 255);
        let edge = seen(&sketch, 250, 110).r();
        assert!((110..245).contains(&edge), "край квадрата не размыт: {edge}");
    }

    #[test]
    fn figures() {
        let mut canvas = Canvas::new([1200, 900]);
        let r = Rect::from_min_max(pos2(100.0, 100.0), pos2(1100.0, 800.0));
        let mut stroke = Mark::default();
        canvas.outline(&mut stroke, &Outline::Frame(r), false, 6.0, Some(RED));
        assert_eq!([(100, 100), (98, 98), (600, 101), (1099, 500)].map(|(x, y)| at(&canvas, x, y)), [RED; 4]);
        assert_eq!((at(&canvas, 600, 400), at(&canvas, 90, 90)), (Color32::TRANSPARENT, Color32::TRANSPARENT));
        assert!(!canvas.tiles.contains_key(&(2, 1)), "середина рамки не тратит память");
        let mut canvas = Canvas::new([1200, 900]);
        canvas.outline(&mut Mark::default(), &Outline::Ellipse(r), false, 6.0, Some(RED));
        for i in 0..720 {
            let p = r.center() + Vec2::angled(i as f32 / 720.0 * std::f32::consts::TAU) * r.size() / 2.0;
            assert_eq!(at(&canvas, p.x as usize, p.y as usize), RED, "{p}");
        }
        for (outline, corner) in [(Outline::Frame(r), RED), (Outline::Ellipse(r), Color32::TRANSPARENT)] {
            let mut canvas = Canvas::new([1200, 900]);
            canvas.outline(&mut Mark::default(), &outline, true, 6.0, Some(RED));
            assert_eq!([(600, 450), (300, 400), (102, 450)].map(|(x, y)| at(&canvas, x, y)), [RED; 3]);
            assert_eq!((at(&canvas, 101, 101), at(&canvas, 90, 450)), (corner, Color32::TRANSPARENT));
        }
        let [Outline::Frame(square)] = figure(Tool::Frame, pos2(50.0, 50.0), pos2(20.0, 40.0), 1.0, true)[..] else { panic!() };
        assert_eq!(square, Rect::from_min_max(pos2(20.0, 20.0), pos2(50.0, 50.0)));
        let [Outline::Segment(_, end)] = figure(Tool::Line, pos2(0.0, 0.0), pos2(100.0, 8.0), 1.0, true)[..] else { panic!() };
        assert!((end - pos2(100.0, 0.0)).length() < 0.01, "{end}");
    }

    #[test]
    fn copy_keeps_photo_and_details() {
        let dir = std::env::temp_dir().join(format!("viewer-sketch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        for name in ["shot.jpg", "white-alpha.png", "adobe.jpg"] {
            std::fs::copy(data.join(name), dir.join(name)).unwrap();
        }
        let tile = |x: usize, y: usize| {
            let mut pixels = vec![Color32::TRANSPARENT; TILE * TILE];
            for dy in 0..16 {
                for dx in 0..16 {
                    pixels[(y + dy) * TILE + x + dx] = RED;
                }
            }
            vec![((0, 0), Arc::new(pixels))]
        };
        let shot = dir.join("shot.jpg");
        let copy = save_copy(&shot, 1, [64, 48], &tile(0, 0), None).unwrap();
        assert_eq!(crate::file_name(&copy), "shot (рисунок).jpg");
        let saved = image::full(&copy, 0, None).unwrap();
        let near = |a: Color32, b: Color32| a.to_array().iter().zip(b.to_array()).all(|(a, b)| a.abs_diff(b) < 12);
        assert_eq!(saved.size, [64, 48]);
        assert!(near(saved[(6, 6)], RED) && near(saved[(50, 40)], Color32::from_rgb(90, 120, 60)), "{:?} {:?}", saved[(6, 6)], saved[(50, 40)]);
        let mut was = image::details(&shot);
        let mut now = image::details(&copy);
        was.retain(|r| !["Размер", "Файл"].contains(&r.0));
        now.retain(|r| !["Размер", "Файл"].contains(&r.0));
        assert_eq!((was.len(), &now), (4, &was));
        let decoder = image::Decoder::new().unwrap();
        assert_eq!(image::date(Some(&decoder), &copy).to_string(), "снято 03.02.2019 04:05");
        assert_eq!(crate::file_name(&save_copy(&shot, 1, [64, 48], &tile(0, 0), None).unwrap()), "shot (рисунок 2).jpg");
        assert_eq!(std::fs::read(&shot).unwrap(), std::fs::read(data.join("shot.jpg")).unwrap());
        assert!(save_copy(&shot, 0, [64, 48], &tile(0, 0), None).is_err(), "размер не сошёлся");
        for name in ["white-alpha.png", "adobe.jpg"] {
            let was = image::full(&dir.join(name), 0, None).unwrap();
            let now = image::full(&save_copy(&dir.join(name), 0, was.size, &[], None).unwrap(), 0, None).unwrap();
            assert!(was.pixels.iter().zip(&now.pixels).all(|(a, b)| near(*a, *b)), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paint_looks_the_same_after_saving() {
        let icc = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/p3.icc")).unwrap();
        let dir = std::env::temp_dir().join(format!("viewer-tint-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("1.png");
        let photo = ColorImage::filled([256, 256], Color32::from_rgb(90, 120, 60));
        std::fs::write(&path, image::encode(&photo, false, &path).unwrap()).unwrap();
        let paint = Color32::from_rgb(180, 90, 70);
        let tiles = vec![((0, 0), Arc::new(vec![paint; TILE * TILE]))];
        let copy = save_copy(&path, 0, [256, 256], &tiles, Some(&icc)).unwrap();
        let mut decoder = image::Decoder::new().unwrap();
        let plain = decoder.load(&copy, 256).unwrap().pixels[0];
        decoder.set_screen(Some(&icc));
        let seen = decoder.load(&copy, 256).unwrap().pixels[0];
        let far = |a: Color32| a.to_array().iter().zip(paint.to_array()).map(|(a, b)| a.abs_diff(b)).max().unwrap();
        assert!(far(seen) <= 2 && far(plain) > 5, "{seen:?} {plain:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn layered_file_both_ways() {
        const PAINT: Color32 = Color32::from_rgb(180, 90, 70);
        let dir = std::env::temp_dir().join(format!("viewer-ora-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let icc = std::fs::read(data.join("p3.icc")).unwrap();
        let path = dir.join("Фото & 1.png");
        let photo = ColorImage::new([600, 400], (0..240_000).map(|i| Color32::from_rgb((i % 600 / 3) as u8, (i / 600 / 2) as u8, 60)).collect());
        std::fs::write(&path, image::encode(&photo, false, &path).unwrap()).unwrap();
        let near = |a: Color32, b: Color32, by: u8| a.to_array().iter().zip(b.to_array()).all(|(a, b)| a.abs_diff(b) <= by);
        for screen in [None, Some(&icc[..])] {
            let mut layers = vec![Layer::new("Фото", [600, 400]), Layer::new("Слой <1>", [600, 400]), Layer::new("Пустой", [600, 400])];
            layers[0].canvas.stamp([10, 10, 30, 30], |_, _, _| Some(PAINT));
            layers[1].canvas.stamp([250, 300, 300, 320], |_, _, _| Some(Color32::from_rgb(90, 140, 100)));
            (layers[1].opacity, layers[2].visible) = (40, false);
            let saved = save_layers(&path, 0, [600, 400], &layers, screen, stamp(&path)).unwrap();
            assert!(!saved.replaced && crate::file_name(&saved.path).starts_with("Фото & 1 (слои"));
            let ora = saved.path;
            let mut names: Vec<_> = ora::open(&ora).unwrap().1.layers.iter().map(|l| l.src.clone()).collect();
            names.extend(["mimetype", "mergedimage.png", "Thumbnails/thumbnail.png"].map(String::from));
            assert!(names.iter().all(|n| ora::Zip::open(&ora).unwrap().read(n).is_ok()), "{names:?}");
            let opened = open_layers(&ora, 0, screen).unwrap();
            assert!(!opened.simplified && opened.layers.len() == 3);
            assert_eq!(opened.layers.iter().map(|l| (&l.name[..], l.opacity, l.visible)).collect::<Vec<_>>(), [("Фото", 100, true), ("Слой <1>", 40, true), ("Пустой", 100, false)]);
            for (layer, was) in opened.layers.iter().zip(&layers) {
                for (x, y) in [(10, 10), (29, 29), (30, 30), (250, 300), (256, 310), (299, 319), (300, 320)] {
                    assert!(near(layer.canvas.pixel(x, y), was.canvas.pixel(x, y), 3), "{} {x} {y}", layer.name);
                }
            }
            assert!(bare(&ora, 0, [600, 400]).unwrap().pixels == photo.pixels, "фото внутри изменилось");
            let mut decoder = image::Decoder::new().unwrap();
            decoder.set_screen(screen);
            let merged = decoder.load(&ora, u32::MAX).unwrap();
            let all = super::seen(&opened.layers, &opened.photo, [0, 0, 600, 400]);
            assert!(merged.pixels.iter().zip(&all.pixels).all(|(a, b)| near(*a, *b, 4)));
            assert_eq!(decoder.thumbnail(&ora, 256).unwrap().size[0], 256);
            let before = std::fs::read_dir(&dir).unwrap().count();
            let known = stamp(&ora);
            let again = save_layers(&ora, 0, [600, 400], &opened.layers[..2], screen, known).unwrap();
            assert!(again.updated && again.path == ora && std::fs::read_dir(&dir).unwrap().count() == before);
            assert!(bare(&ora, 0, [600, 400]).unwrap().pixels == photo.pixels);
            assert_eq!(ora::open(&ora).unwrap().1.source.as_deref(), Some("Фото & 1.png"));
            let other = save_layers(&ora, 1, [400, 600], &open_layers(&ora, 1, screen).unwrap().layers, screen, None).unwrap();
            assert!(!other.updated && other.path != ora);
            let turned = open_layers(&other.path, 0, None).unwrap();
            assert!(turned.photo.size == [400, 600] && turned.photo[(399, 0)] == photo[(0, 0)]);
            assert!(near(turned.layers[0].canvas.pixel(399 - 10, 10), if screen.is_none() { PAINT } else { turned.layers[0].canvas.pixel(399 - 20, 20) }, 3));
        }
        let png = |w, h, c| image::encode(&ColorImage::filled([w, h], c), false, &path).unwrap();
        let xml = "<image w='50' h='40'><stack><layer name='b' src='b.png' x='-5' y='30'/><layer name='a' src='a.png' x='10' y='10' opacity='0.5'/></stack></image>";
        let foreign = dir.join("krita.ora");
        std::fs::write(&foreign, ora::pack(&[("stack.xml".into(), xml.into()), ("a.png".into(), png(20, 20, PAINT)), ("b.png".into(), png(20, 20, Color32::BLUE))]).unwrap()).unwrap();
        let opened = open_layers(&foreign, 0, None).unwrap();
        assert!(opened.simplified && opened.photo.size == [50, 40] && opened.photo[(15, 15)].a() == 0);
        assert_eq!(opened.layers.iter().map(|l| &l.name[..]).collect::<Vec<_>>(), ["Фото", "a", "b"]);
        assert_eq!((opened.layers[1].canvas.pixel(10, 10), opened.layers[1].opacity, opened.layers[2].canvas.pixel(14, 39)), (PAINT, 50, Color32::BLUE));
        assert_eq!((opened.layers[2].canvas.pixel(15, 39), opened.layers[1].canvas.pixel(9, 10)), (Color32::TRANSPARENT, Color32::TRANSPARENT));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replaces_original() {
        let dir = std::env::temp_dir().join(format!("viewer-place-{}", std::process::id()));
        let bin = dir.join("корзина");
        std::fs::create_dir_all(&bin).unwrap();
        let put = |name: &str, text: &str| { std::fs::write(dir.join(name), text).unwrap(); dir.join(name) };
        let throw = |p: &Path| std::fs::rename(p, bin.join(p.file_name().unwrap())).map(|_| true).map_err(|e| e.to_string());
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        let (old, copy) = (put("1.JPG", "старое"), put("1 (рисунок).jpg", "новое"));
        let saved = put_in_place(&old, copy.clone(), throw);
        assert!(saved.replaced && saved.path == old && !copy.exists());
        assert_eq!((read(&old), read(&bin.join("1.JPG"))), ("новое".into(), "старое".into()));
        let (old, copy, other) = (put("2.heic", "старое"), put("2 (рисунок).jpg", "новое"), put("2.jpg", "чужое"));
        let saved = put_in_place(&old, copy.clone(), throw);
        assert!(saved.replaced && saved.path == copy && !old.exists());
        assert_eq!((read(&copy), read(&other)), ("новое".into(), "чужое".into()));
        for answer in [Ok(false), Err("нет корзины".to_owned())] {
            let (old, copy) = (put("3.jpg", "старое"), put("3 (рисунок).jpg", "новое"));
            let saved = put_in_place(&old, copy.clone(), |_| answer);
            assert!(!saved.replaced && saved.trouble.is_some() && saved.path == copy);
            assert_eq!((read(&old), read(&copy)), ("старое".into(), "новое".into()));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn captions() {
        let (w, h, mask) = image::text_mask("Ёж & Co\nвторая", 40.0).unwrap();
        assert!((100..300).contains(&w) && (90..130).contains(&h), "{w}x{h}");
        let ink = |rows: std::ops::Range<usize>| mask[rows.start * w..rows.end * w].iter().filter(|m| **m > 200).count();
        assert!(ink(0..h / 2) > 100 && ink(h / 2..h) > 100);
        assert!(image::text_mask("", 40.0).is_none());
    }
}
