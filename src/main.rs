#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod edit;
mod files;
mod group;
mod image;
mod lang;
mod look;
mod ora;
mod library;
mod repair;
mod sketch;
mod timeline;
mod twins;
mod watch;

use crate::lang::{tr, tf};
use eframe::egui::{self, *};
use look::{button, icon, icon_button, row};
use library::{file_name, Date, Folder, Order};
use repair::Failure;
use timeline::Shelf;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc, Arc, Condvar, Mutex,
    },
    thread,
};

const THUMB_SIDE: u32 = 256;
const SCREEN_SIDE: u32 = 4096;
const HEAD: f32 = 48.0;
const SCALE: f32 = 64.0;
const MAX_THUMBS: usize = 1500;
const SHADE: Color32 = Color32::from_black_alpha(165);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Size {
    Thumb,
    Screen,
    Original,
}

type Job = (PathBuf, Size);
type Screen = Option<Arc<Vec<u8>>>;

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    in_flight: HashSet<Job>,
    screen: Screen,
}

#[derive(Clone)]
struct Loaded {
    texture: TextureHandle,
    original: Vec2,
}

impl Loaded {
    fn turned(&self, turns: u8) -> Vec2 {
        if turns % 2 == 1 { vec2(self.original.y, self.original.x) } else { self.original }
    }
}

struct Cached {
    texture: Option<Loaded>,
    used: u64,
}

struct Images {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    done: mpsc::Receiver<(Job, Screen, Option<ColorImage>)>,
    screen: Screen,
    cache: HashMap<Job, Cached>,
    wanted: Vec<Job>,
    frame: u64,
}

impl Images {
    fn new(ctx: &Context) -> Self {
        let queue = Arc::new((Mutex::new(Queue::default()), Condvar::new()));
        let (tx, done) = mpsc::channel();
        for _ in 0..thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8) {
            let (queue, tx, ctx) = (queue.clone(), tx.clone(), ctx.clone());
            thread::spawn(move || {
                let mut decoder = image::Decoder::new().expect("WIC недоступен");
                let mut screen: Screen = None;
                loop {
                    let (key, wanted) = {
                        let mut q = queue.0.lock().unwrap();
                        loop {
                            if let Some(key) = q.jobs.pop() {
                                q.in_flight.insert(key.clone());
                                break (key, q.screen.clone());
                            }
                            q = queue.1.wait(q).unwrap();
                        }
                    };
                    if screen != wanted {
                        decoder.set_screen(wanted.as_ref().map(|s| s.as_slice()));
                        screen = wanted;
                    }
                    let limit = || ctx.input(|i| i.max_texture_side) as u32;
                    let image = match key.1 {
                        Size::Thumb => decoder.thumbnail(&key.0, THUMB_SIDE),
                        Size::Screen => decoder.load(&key.0, SCREEN_SIDE.min(limit())),
                        Size::Original => decoder.load(&key.0, limit()),
                    };
                    if tx.send((key, screen.clone(), image.ok())).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        }
        Self { queue, done, screen: None, cache: HashMap::new(), wanted: vec![], frame: 0 }
    }

    fn receive(&mut self, ctx: &Context) {
        self.frame += 1;
        while let Ok((key, screen, image)) = self.done.try_recv() {
            self.queue.0.lock().unwrap().in_flight.remove(&key);
            if screen != self.screen {
                continue;
            }
            let texture = image.map(|i| Loaded {
                original: i.source_size,
                texture: ctx.load_texture("photo", i, TextureOptions::LINEAR),
            });
            self.cache.insert(key, Cached { texture, used: self.frame });
        }
    }

    fn set_screen(&mut self, screen: Screen) {
        if screen != self.screen {
            self.screen = screen.clone();
            self.queue.0.lock().unwrap().screen = screen;
            self.cache.clear();
        }
    }

    fn get(&mut self, path: &Path, size: Size) -> Option<Option<Loaded>> {
        let key = (path.to_owned(), size);
        if let Some(c) = self.cache.get_mut(&key) {
            c.used = self.frame;
            return Some(c.texture.clone());
        }
        self.wanted.push(key);
        None
    }

    fn submit(&mut self) {
        let mut q = self.queue.0.lock().unwrap();
        let mut jobs = std::mem::take(&mut self.wanted);
        jobs.retain(|k| !q.in_flight.contains(k));
        jobs.reverse();
        q.jobs = jobs;
        drop(q);
        self.queue.1.notify_all();

        let frame = self.frame;
        self.cache.retain(|k, c| k.1 == Size::Thumb || c.used + 1 >= frame);
        if self.cache.len() > MAX_THUMBS {
            let mut ages: Vec<u64> = self.cache.values().map(|c| c.used).collect();
            ages.sort_unstable();
            let cutoff = ages[ages.len() / 4];
            self.cache.retain(|_, c| c.used > cutoff || c.used == frame);
        }
    }
}

struct Repair {
    rx: mpsc::Receiver<(PathBuf, Result<(PathBuf, String), Failure>)>,
    stop: Arc<AtomicBool>,
    whole: bool,
    total: usize,
    done: usize,
    saved: Vec<String>,
    lost: Vec<String>,
}

type Rows = Vec<(&'static str, String)>;

#[derive(Clone, Copy, PartialEq, Hash)]
enum Place {
    Folder(usize),
    Starred,
    Timeline,
    Twins,
}

struct App {
    root: PathBuf,
    folders: Vec<Folder>,
    scan: Option<mpsc::Receiver<Folder>>,
    picker: Option<mpsc::Receiver<PathBuf>>,
    bring: Option<(Vec<PathBuf>, bool)>,
    transfer: Option<group::Transfer>,
    watching: bool,
    watch: Option<watch::Watch>,
    picked: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    band: Option<(Vec2, HashSet<PathBuf>)>,
    images: Images,
    monitor: Option<isize>,
    place: Place,
    timeline: Vec<(usize, usize)>,
    months: Vec<(usize, String)>,
    twins: twins::Twins,
    stale: bool,
    stacked: f64,
    jump: Option<f32>,
    known: timeline::Known,
    store: Option<PathBuf>,
    unsaved: bool,
    details_open: bool,
    details: Option<(PathBuf, Rows)>,
    details_rx: Option<mpsc::Receiver<(PathBuf, Rows)>>,
    selected: usize,
    pending: Option<PathBuf>,
    viewing: bool,
    zoom: f32,
    pan: Vec2,
    tile: f32,
    reveal: bool,
    grid: (f32, f32),
    error: Option<String>,
    info: Option<String>,
    report: String,
    repair: Option<Repair>,
    damage: HashMap<PathBuf, bool>,
    check: Option<mpsc::Receiver<(PathBuf, bool)>>,
    asking: Option<Vec<PathBuf>>,
    deleted: (mpsc::Sender<Deleted>, mpsc::Receiver<Deleted>),
    order: Order,
    dates: Option<Dates>,
    query: String,
    find: bool,
    show: Option<Show>,
    sketch: Option<sketch::Sketch>,
    edit: Option<edit::Edit>,
    pen: sketch::Pen,
    shown: Option<Shown>,
    fade: Option<(Shown, f64)>,
    interval: f32,
    window: isize,
    settings: bool,
}

struct Dates {
    list: (Place, String),
    rx: mpsc::Receiver<((usize, usize), PathBuf, Date)>,
}

const ORDERS: [(Order, &str); 3] = [(Order::Name, "по имени"), (Order::OldFirst, "сначала старые"), (Order::NewFirst, "сначала новые")];

struct Shown {
    path: PathBuf,
    texture: TextureHandle,
    rect: Rect,
    turns: u8,
}

struct Show {
    since: Option<f64>,
    paused: bool,
    hint: f64,
    was_full: bool,
    was_viewing: bool,
}

type Deleted = (Vec<PathBuf>, Result<bool, String>);

impl App {
    fn from_args(cc: &eframe::CreationContext) -> Self {
        let load = |key| cc.storage.and_then(|s| s.get_string(key));
        let arg = std::env::args_os().nth(1).map(PathBuf::from).and_then(|p| std::path::absolute(p).ok());
        let pending = arg.clone().filter(|p| p.is_file());
        let root = match &pending {
            Some(file) => file.parent().map(Path::to_owned),
            None => arg.or_else(|| load("root").map(PathBuf::from)),
        };
        let root = root.filter(|p| p.is_dir()).or_else(image::pictures_dir).unwrap_or_default();
        let tile = load("tile").and_then(|t| t.parse().ok()).unwrap_or(160.0_f32);
        let mut app = Self::new(&cc.egui_ctx, root, pending, tile.clamp(96.0, 256.0));
        app.watching = true;
        app.watch(&cc.egui_ctx);
        app.order = load("order").and_then(|t| ORDERS.get(t.parse::<usize>().ok()?)).map_or(Order::Name, |o| o.0);
        app.interval = load("interval").and_then(|t| t.parse().ok()).unwrap_or(4.0_f32).clamp(1.0, 60.0);
        app.pen.advanced = load("advanced").is_some_and(|t| t == "true");
        lang::set(load("lang").and_then(|t| lang::LANGS.iter().position(|l| l.0 == t)).unwrap_or(0));
        app.details_open = load("details").is_some_and(|t| t == "true");
        app.store = eframe::storage_dir("Viewer").map(|d| d.join("dates.tsv"));
        app.known = app.store.as_deref().map(timeline::load).unwrap_or_default();
        app
    }

    fn new(ctx: &Context, root: PathBuf, pending: Option<PathBuf>, tile: f32) -> Self {
        look::apply(ctx);
        let mut app = Self {
            root,
            folders: vec![],
            scan: None,
            picker: None,
            bring: None,
            transfer: None,
            watching: false,
            watch: None,
            picked: HashSet::new(),
            anchor: None,
            band: None,
            images: Images::new(ctx),
            monitor: None,
            place: Place::Folder(0),
            timeline: vec![],
            months: vec![],
            twins: Default::default(),
            stale: false,
            stacked: 0.0,
            jump: None,
            known: Default::default(),
            store: None,
            unsaved: false,
            details_open: false,
            details: None,
            details_rx: None,
            selected: 0,
            pending,
            viewing: false,
            zoom: 1.0,
            pan: Vec2::ZERO,
            tile,
            reveal: false,
            grid: (0.0, 0.0),
            error: None,
            info: None,
            report: String::new(),
            repair: None,
            damage: HashMap::new(),
            check: None,
            asking: None,
            settings: false,
            deleted: mpsc::channel(),
            order: Order::Name,
            dates: None,
            query: String::new(),
            find: false,
            show: None,
            sketch: None,
            edit: None,
            pen: Default::default(),
            shown: None,
            fade: None,
            interval: 4.0,
            window: 0,
        };
        app.rescan(ctx);
        app
    }

    fn rescan(&mut self, ctx: &Context) {
        // Раньше обхода: изменения во время него не потеряются.
        self.watch(ctx);
        self.remember();
        self.drop_group();
        self.folders.clear();
        (self.timeline, self.months) = (vec![], vec![]);
        self.details = None;
        (self.damage, self.check) = (HashMap::new(), None);
        self.dates = None;
        self.images.cache.clear();
        self.monitor = None;
        if !matches!(self.place, Place::Timeline | Place::Twins) {
            self.place = Place::Folder(0);
        }
        self.forget_twins();
        self.selected = 0;
        self.viewing = false;
        self.error = None;
        self.info = None;
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        let (root, ctx) = (self.root.clone(), ctx.clone());
        thread::spawn(move || {
            library::scan(&root, &mut |f| {
                ctx.request_repaint();
                tx.send(f).is_ok()
            });
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn receive_folders(&mut self) {
        let Some(rx) = self.scan.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(mut folder) => {
                    for photo in folder.photos.iter_mut().filter(|p| p.stamp != (0, 0)) {
                        photo.date = self.known.get(&photo.path).filter(|k| k.0 == photo.stamp).map(|k| k.1.clone());
                    }
                    if self.order != Order::Name && folder.photos.iter().all(|p| p.date.is_some()) {
                        folder.arrange(self.order);
                    }
                    self.stale = true;
                    let hit = self.pending.as_ref().and_then(|p| folder.photos.iter().position(|x| x.path == *p));
                    self.folders.push(folder);
                    if let Some(i) = hit {
                        self.pending = None;
                        self.place = Place::Folder(self.folders.len() - 1);
                        self.selected = i;
                        self.view(true);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.scan = Some(rx);
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }

    fn start_repair(&mut self, f: usize, one: Option<usize>, ctx: &Context) {
        let photos = &self.folders[f].photos;
        let paths: Vec<PathBuf> = photos.iter().map(|p| p.path.clone()).filter(|p| is_jpeg(p)).collect();
        let jobs: Vec<usize> = match one {
            Some(p) => paths.iter().position(|x| *x == photos[p].path).into_iter().collect(),
            None => (0..paths.len()).filter(|&i| !file_name(&paths[i]).contains(" (починено") && !file_name(&paths[i]).contains(" (repaired")).collect(),
        };
        let whole = one.is_none();
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.repair = Some(Repair { rx, stop: stop.clone(), whole, total: jobs.len(), done: 0, saved: vec![], lost: vec![] });
        (self.error, self.info) = (None, None);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            let workers = if whole { thread::available_parallelism().map_or(1, |n| n.get().min(4)) } else { 1 };
            let work = || {
                while let Some(&i) = jobs.get(next.fetch_add(1, Relaxed)).filter(|_| !stop.load(Relaxed)) {
                    let job = || if whole { repair_if_new(&paths, i) } else { repair_copy(&paths[i], &donors(&paths, i)) };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    let result = result.unwrap_or_else(|_| Err(Failure::Lost(tr("починка прервалась из-за ошибки в программе").into())));
                    if tx.send((paths[i].clone(), result)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            };
            thread::scope(|s| (0..workers).for_each(|_| drop(s.spawn(work))));
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn check_damage(&mut self, ctx: &Context, list: &[(usize, usize)]) {
        if let Some(rx) = self.check.take() {
            match rx.try_recv() {
                Ok((path, damaged)) => drop(self.damage.insert(path, damaged)),
                Err(mpsc::TryRecvError::Empty) => return self.check = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let Some(&(f, p)) = list.get(self.selected) else { return };
        let path = self.folders[f].photos[p].path.clone();
        if !is_jpeg(&path) || self.damage.contains_key(&path) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.check = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let test = || !files::in_cloud(&path) && std::fs::read(&path).is_ok_and(|data| repair::damaged(&data));
            let damaged = std::panic::catch_unwind(test).unwrap_or(false);
            let _ = tx.send((path, damaged));
            ctx.request_repaint();
        });
    }

    fn receive_repair(&mut self) {
        let Some(mut job) = self.repair.take() else { return };
        loop {
            match job.rx.try_recv() {
                Ok((path, result)) => {
                    job.done += 1;
                    match result {
                        Ok((copy, text)) => {
                            self.show_copy(&path, copy, !job.whole, false);
                            job.saved.push(text);
                        }
                        Err(Failure::Healthy(_)) if job.whole => {}
                        Err(e) => job.lost.push(format!("{}: {e}", file_name(&path))),
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return self.repair = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => break,
            }
        }
        if !job.whole {
            (self.info, self.error, self.report) = (job.saved.pop(), job.lost.pop(), String::new());
            return;
        }
        let mut text = tf!("Проверено JPEG: {}", job.done);
        if job.done < job.total {
            text += &tf!(" из {}, остановлено", job.total);
        }
        text += &match (job.saved.len(), job.lost.len()) {
            (0, 0) => tr(", новых повреждений не найдено").to_owned(),
            (saved, 0) => tf!(", исправлено: {}", saved),
            (saved, lost) => tf!(", исправлено: {}, не удалось: {}", saved, lost),
        };
        let lines: Vec<_> = job.lost.into_iter().chain(job.saved).collect();
        self.report = lines[..lines.len().min(30)].join("\n");
        if lines.len() > 30 {
            self.report += &tf!("\n…и ещё {}", lines.len() - 30);
        }
        (self.info, self.error) = (Some(text), None);
    }

    fn show_copy(&mut self, path: &Path, copy: PathBuf, open: bool, upright: bool) {
        let place = self.folders.iter().enumerate().find_map(|(f, folder)| Some((f, folder.photos.iter().position(|x| x.path == path)?)));
        let Some((f, p)) = place else { return };
        let was = open && self.list().get(self.selected) == Some(&(f, p));
        let date = self.folders[f].photos[p].date.clone();
        let turns = self.folders[f].photos[p].turns;
        let turns = if !upright && library::set_turns(&copy, turns).is_ok() { turns } else { 0 };
        if self.folders[f].photos.iter().any(|x| x.path == copy) {
            return;
        }
        let keep = if was { Some(copy.clone()) } else { self.selected_path() };
        let key = file_name(&copy).to_lowercase();
        self.folders[f].photos.insert(p + 1, library::Photo { path: copy, key, starred: false, turns, date, stamp: (0, 0) });
        self.restack();
        self.select(keep);
        if was {
            self.view(self.viewing);
        }
    }

    fn list(&self) -> Vec<(usize, usize)> {
        let all = |f: usize| (0..self.folders[f].photos.len()).map(move |p| (f, p));
        let terms = library::terms(&self.query);
        let mut list: Vec<_> = match self.place {
            _ if !terms.is_empty() => (0..self.folders.len())
                .flat_map(|f| {
                    let folder = &self.folders[f];
                    let place = folder.path.strip_prefix(self.root.parent().unwrap_or(&self.root)).unwrap_or(&folder.path);
                    let place = place.to_string_lossy().to_lowercase();
                    let rest: Vec<_> = terms.iter().filter(|t| !place.contains(&t.text)).collect();
                    all(f).filter(move |&(_, p)| rest.iter().all(|t| t.fits(&folder.photos[p])))
                })
                .collect(),
            Place::Folder(f) if f < self.folders.len() => return all(f).collect(),
            Place::Folder(_) => return vec![],
            Place::Timeline | Place::Twins => return self.timeline.clone(),
            Place::Starred => (0..self.folders.len()).flat_map(all).filter(|&(f, p)| self.folders[f].photos[p].starred).collect(),
        };
        if self.order != Order::Name {
            list.sort_by(|a, b| self.order.compare(&self.folders[a.0].photos[a.1], &self.folders[b.0].photos[b.1]));
        }
        list
    }

    fn searching_dates(&self) -> bool {
        library::terms(&self.query).iter().any(|t| t.when.is_some())
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn restack(&mut self) {
        self.stale = false;
        if self.place == Place::Twins {
            let (list, starts) = self.twin_sections();
            let name = |same| if same { "=" } else { "~" };
            (self.timeline, self.months) = (list, starts.into_iter().map(|(i, same)| (i, name(same).to_owned())).collect());
        }
        if self.place != Place::Timeline {
            return;
        }
        let photo = |&(f, p): &(usize, usize)| &self.folders[f].photos[p];
        let mut all: Vec<_> = (0..self.folders.len()).flat_map(|f| (0..self.folders[f].photos.len()).map(move |p| (f, p))).collect();
        let order = self.timeline_order();
        all.sort_by(|a, b| order.compare(photo(a), photo(b)));
        let mut months: Vec<(usize, String)> = vec![];
        for (i, at) in all.iter().enumerate() {
            let month = photo(at).date.as_ref().map_or("?", |d| d.text.get(..7).unwrap_or(""));
            if months.last().is_none_or(|m| m.1 != month) {
                months.push((i, month.to_owned()));
            }
        }
        (self.timeline, self.months) = (all, months);
    }

    fn timeline_order(&self) -> Order {
        if self.order == Order::Name { Order::NewFirst } else { self.order }
    }

    fn on_timeline(&self) -> bool {
        self.place == Place::Timeline && !self.searching()
    }

    fn refresh_timeline(&mut self, ctx: &Context) {
        if !self.stale || self.place != Place::Timeline {
            return;
        }
        let now = ctx.input(|i| i.time);
        if (self.scan.is_some() || self.dates.is_some()) && now - self.stacked < 0.5 {
            return ctx.request_repaint_after_secs(0.5);
        }
        let keep = self.selected_path();
        self.stacked = now;
        self.restack();
        self.follow(keep);
    }

    fn remember(&mut self) {
        let photos = self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.stamp != (0, 0));
        self.known.extend(photos.filter_map(|p| Some((p.path.clone(), (p.stamp, p.date.clone()?)))));
    }

    fn save_dates(&mut self) {
        let Some(store) = self.store.clone().filter(|_| self.unsaved && !self.folders.is_empty()) else { return };
        if self.scan.is_none() {
            let root = &self.root;
            self.known.retain(|path, _| !path.starts_with(root));
        }
        self.remember();
        self.unsaved = timeline::save(&store, &self.known).is_err();
    }

    fn show_place(&mut self, place: Place) {
        self.place = place;
        if place == Place::Twins {
            self.want_twins();
        }
        self.drop_group();
        self.restack();
        self.query.clear();
        self.selected = 0;
        self.reveal = true;
        self.view(false);
    }

    fn view(&mut self, on: bool) {
        self.viewing = on;
        if on {
            self.drop_group();
        }
        if !on {
            (self.shown, self.fade) = (None, None);
        }
        self.reveal = true;
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn read_dates(&mut self, ctx: &Context, list: &[(usize, usize)]) {
        let everything = self.searching_dates();
        let shown = (self.place, if everything { "\n".to_owned() } else { self.query.clone() });
        if self.dates.as_ref().is_some_and(|d| d.list == shown) {
            return;
        }
        let library: Vec<_>;
        let list = if everything {
            library = self.folders.iter().enumerate().flat_map(|(f, x)| (0..x.photos.len()).map(move |p| (f, p))).collect();
            &library[..]
        } else if self.searching() && self.order == Order::Name { list.get(self.selected..=self.selected).unwrap_or(&[]) } else { list };
        let unread = list.iter().map(|&(f, p)| ((f, p), &self.folders[f].photos[p])).filter(|x| x.1.date.is_none());
        let jobs: Vec<_> = unread.map(|(at, photo)| (at, photo.path.clone())).collect();
        if jobs.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.dates = Some(Dates { list: shown, rx });
        let ctx = ctx.clone();
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            let work = || {
                let decoder = image::Decoder::new().ok();
                while let Some((at, path)) = jobs.get(next.fetch_add(1, Relaxed)) {
                    if tx.send((*at, path.clone(), image::date(decoder.as_ref(), path))).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            };
            thread::scope(|s| (0..4).for_each(|_| drop(s.spawn(work))));
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn receive_dates(&mut self) {
        let Some(dates) = self.dates.take() else { return };
        let keep = if self.on_timeline() { None } else { self.selected_path() };
        let done = loop {
            match dates.rx.try_recv() {
                Ok(((f, p), path, date)) => {
                    let photos = &mut self.folders[f].photos;
                    let p = if photos.get(p).is_some_and(|x| x.path == path) { Some(p) } else { photos.iter().position(|x| x.path == path) };
                    if let Some(p) = p {
                        photos[p].date = Some(date);
                        (self.stale, self.unsaved) = (true, true);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break false,
                Err(mpsc::TryRecvError::Disconnected) => break true,
            }
        };
        if !done {
            self.dates = Some(dates);
        } else if self.order != Order::Name {
            let keep = self.selected_path();
            self.arrange();
            self.follow(keep);
        }
        if keep.is_some() {
            self.follow(keep);
        }
    }

    fn set_order(&mut self, order: Order) {
        let keep = self.selected_path();
        self.order = order;
        self.arrange();
        self.follow(keep);
    }

    fn arrange(&mut self) {
        for folder in &mut self.folders {
            if self.order == Order::Name || folder.photos.iter().all(|p| p.date.is_some()) {
                folder.arrange(self.order);
            }
        }
        self.restack();
    }

    fn selected_path(&self) -> Option<PathBuf> {
        self.list().get(self.selected).map(|&(f, p)| self.folders[f].photos[p].path.clone())
    }

    fn follow(&mut self, path: Option<PathBuf>) {
        if self.viewing || self.selected != 0 {
            self.select(path);
        }
    }

    fn select(&mut self, path: Option<PathBuf>) {
        let place = self.list().iter().position(|&(f, p)| Some(&self.folders[f].photos[p].path) == path.as_ref());
        if let Some(i) = place.filter(|i| *i != self.selected) {
            self.selected = i;
            self.reveal = true;
        }
    }

    fn start_show(&mut self, ctx: &Context) {
        let was_full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let hint = ctx.input(|i| i.time) + 4.0;
        self.show = Some(Show { since: None, paused: false, hint, was_full, was_viewing: self.viewing });
        self.view(true);
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        files::keep_awake(true);
    }

    fn run_show(&mut self, ctx: &Context) -> bool {
        let Some(mut show) = self.show.take() else { return false };
        let count = self.list().len();
        let stop = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape) || i.pointer.primary_clicked());
        if stop || count == 0 {
            if !show.was_full {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            }
            files::keep_awake(false);
            self.view(show.was_viewing);
            return false;
        }
        self.selected = self.selected.min(count - 1);
        let (pressed, now) = (|k| ctx.input(|i| i.key_pressed(k)), ctx.input(|i| i.time));
        if pressed(Key::Space) {
            show.paused = !show.paused;
            show.since = None;
        }
        if show.since.is_none() && self.selected_path().is_some_and(|p| self.images.cache.contains_key(&(p, Size::Screen))) {
            show.since = Some(now);
        }
        let left = show.since.filter(|_| !show.paused).map(|t| t + self.interval as f64 - now);
        let step = if pressed(Key::ArrowLeft) || pressed(Key::PageUp) {
            count - 1
        } else if pressed(Key::ArrowRight) || pressed(Key::PageDown) || left.is_some_and(|t| t <= 0.0) {
            1
        } else {
            0
        };
        if step > 0 {
            self.selected = (self.selected + step) % count;
            show.since = None;
            self.view(true);
            ctx.request_repaint();
        } else if let Some(t) = left {
            ctx.request_repaint_after_secs(t as f32);
        }
        if now < show.hint {
            ctx.request_repaint_after_secs((show.hint - now) as f32);
        }
        let text = match (show.paused, now < show.hint) {
            (true, _) => tr("Пауза. Пробел: дальше, Esc: выход"),
            (_, true) => tr("Пробел: пауза, стрелки: листать, Esc или щелчок: выход"),
            _ => "",
        };
        self.show = Some(show);
        let list = self.list();
        CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ctx, |ui| {
            self.photo(ui, &list);
            let at = ui.max_rect().center_bottom() - vec2(0.0, 32.0);
            let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(16.0), Color32::WHITE);
            let rect = Align2::CENTER_BOTTOM.anchor_size(at, galley.size());
            if !text.is_empty() {
                ui.painter().rect_filled(rect.expand2(vec2(10.0, 6.0)), 6.0, Color32::from_black_alpha(170));
            }
            ui.painter().galley(rect.min, galley, Color32::WHITE);
        });
        ctx.set_cursor_icon(CursorIcon::None);
        self.images.submit();
        true
    }

    fn say(&mut self, result: Result<String, String>) {
        self.report.clear();
        (self.info, self.error) = (result.as_ref().ok().cloned(), result.err());
    }

    fn reveal(&mut self, (f, p): (usize, usize)) {
        if let Err(e) = files::reveal(&self.folders[f].photos[p].path) {
            self.say(Err(tf!("Проводник не открылся: {}", e)));
        }
    }

    fn ask(&mut self, ctx: &Context) {
        let Some(paths) = self.asking.clone() else { return };
        let mut answer = None;
        let frame = egui::Frame::NONE.fill(look::CARD).stroke(Stroke::new(1.0_f32, look::HAIRLINE)).corner_radius(16).inner_margin(24);
        let modal = Modal::new(Id::new("delete")).frame(frame).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(RichText::new(tr("Удалить в корзину?")).size(18.0));
            ui.label(RichText::new(group::named(&paths)).color(look::SECONDARY));
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let main = Button::new(RichText::new(tr("В корзину")).color(look::PAGE)).fill(look::TEXT);
                if ui.add(main).on_hover_text("Enter").clicked() {
                    answer = Some(true);
                }
                if ui.button(tr("Отмена")).on_hover_text("Esc").clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && ctx.memory(|m| m.focused().is_none()) && ctx.input(|i| i.key_pressed(Key::Enter)) {
            answer = Some(true);
        }
        if answer.is_none() && modal.should_close() {
            answer = Some(false);
        }
        if answer.is_some() {
            self.asking = None;
        }
        if answer == Some(true) {
            let (tx, ctx, window) = (self.deleted.0.clone(), ctx.clone(), self.window);
            thread::spawn(move || {
                let result = files::recycle(&paths, window);
                let _ = tx.send((paths, result));
                ctx.request_repaint();
            });
        }
    }

    fn settings_window(&mut self, ctx: &Context) {
        if !self.settings {
            return;
        }
        let frame = egui::Frame::NONE.fill(look::CARD).stroke(Stroke::new(1.0_f32, look::HAIRLINE)).corner_radius(16).inner_margin(24);
        let modal = Modal::new(Id::new("settings")).frame(frame).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new(tr("Настройки")).size(18.0));
            ui.add_space(16.0);
            ui.label(RichText::new(tr("Язык")).color(look::SECONDARY));
            ui.horizontal(|ui| {
                for (i, (_, name)) in lang::LANGS.iter().enumerate() {
                    let on = lang::now() == i;
                    let text = RichText::new(*name).color(if on { look::TEXT } else { look::SECONDARY });
                    if ui.add(Button::selectable(on, text).min_size(vec2(96.0, look::ROW))).clicked() && !on {
                        lang::set(i);
                        self.details = None;
                        (self.error, self.info, self.report) = (None, None, String::new());
                    }
                }
            });
            ui.add_space(16.0);
            ui.scope(|ui| {
                ui.spacing_mut().icon_width = 20.0;
                ui.spacing_mut().icon_width_inner = 12.0;
                ui.spacing_mut().icon_spacing = 8.0;
                let states = &mut ui.visuals_mut().widgets;
                for state in [&mut states.inactive, &mut states.hovered, &mut states.active] {
                    state.corner_radius = 4.into();
                    state.bg_stroke = Stroke::new(1.0_f32, look::MUTED);
                }
                ui.checkbox(&mut self.pen.advanced, tr("Продвинутое редактирование"));
            });
            ui.label(RichText::new(tr("Слои, непрозрачность и файлы .ora для Krita. Когда выключено, рисование простое, как в Paint")).small().color(look::SECONDARY));
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let main = Button::new(RichText::new(tr("Готово")).color(look::PAGE)).fill(look::TEXT);
                ui.add(main).on_hover_text("Esc").clicked()
            }).inner
        });
        if modal.inner || modal.should_close() {
            self.settings = false;
        }
    }

    fn receive_deleted(&mut self) {
        while let Ok((paths, result)) = self.deleted.1.try_recv() {
            let gone: HashSet<_> = paths.iter().filter(|p| result == Ok(true) || !p.exists()).cloned().collect();
            if !gone.is_empty() {
                self.forget(&gone);
            }
            match result {
                Ok(true) => self.say(Ok(tf!("В корзине: {}", group::named(&paths)))),
                Ok(false) if gone.is_empty() => {}
                Err(e) if paths.len() == 1 => self.say(Err(tf!("{} не удалён: {}", file_name(&paths[0]), e))),
                rest => self.say(Err(tf!("В корзине фото: {} из {}. {}", gone.len(), paths.len(), rest.err().unwrap_or_default()))),
            }
        }
    }

    fn keys(&mut self, ctx: &Context, list: &[(usize, usize)], layout: &Shelf) {
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        if ctx.input(|i| i.key_pressed(Key::F5)) {
            return self.rescan(ctx);
        }
        if self.asking.is_some() || self.settings {
            return;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::Comma)) {
            return self.settings = true;
        }
        if ctx.input(|i| i.modifiers.command && i.key_pressed(Key::F)) {
            self.view(false);
            self.find = true;
            return ctx.request_repaint();
        }
        if list.is_empty() || ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        let pressed = |k| ctx.input(|i| i.key_pressed(k));
        let (last, old) = (list.len() - 1, self.selected);
        if pressed(Key::ArrowRight) || (self.viewing && pressed(Key::PageDown)) {
            self.selected = (old + 1).min(last);
        }
        if pressed(Key::ArrowLeft) || (self.viewing && pressed(Key::PageUp)) {
            self.selected = old.saturating_sub(1);
        }
        for (key, down) in [(Key::ArrowDown, true), (Key::ArrowUp, false)] {
            if pressed(key) {
                self.selected = match (self.viewing, down) {
                    (false, _) => layout.step(old, down),
                    (true, true) => (old + 1).min(last),
                    (true, false) => old.saturating_sub(1),
                };
            }
        }
        if pressed(Key::Home) {
            self.selected = 0;
        }
        if pressed(Key::End) {
            self.selected = last;
        }
        if self.selected != old {
            let to = std::mem::replace(&mut self.selected, old);
            let shift = !self.viewing && ctx.input(|i| i.modifiers.shift);
            self.pick(list, to, if shift { Modifiers::SHIFT } else { Modifiers::NONE });
            (self.error, self.info) = (None, None);
            self.view(self.viewing);
        }
        if pressed(Key::A) && ctx.input(|i| i.modifiers.command) && !self.viewing {
            self.picked = list.iter().map(|&at| self.path(at)).collect();
            self.settle(list);
        }
        let (group, single) = (self.targets(list), self.picked.is_empty());
        if pressed(Key::Space) {
            self.toggle_star(&group);
        }
        if pressed(Key::I) && ctx.input(|i| i.modifiers.is_none()) {
            self.details_open = !self.details_open;
        }
        if single && pressed(Key::D) && ctx.input(|i| i.modifiers.is_none()) {
            return self.start_sketch(list[self.selected]);
        }
        if single && pressed(Key::E) && ctx.input(|i| i.modifiers.is_none()) {
            return self.start_edit(list[self.selected], ctx);
        }
        if pressed(Key::Num4) && ctx.input(|i| i.modifiers.command) {
            return self.start_show(ctx);
        }
        if pressed(Key::Delete) {
            self.asking = Some(group.iter().map(|&at| self.path(at)).collect());
        }
        if ctx.input(|i| i.events.contains(&Event::Copy)) {
            self.copy(&group);
        }
        if pressed(Key::E) && ctx.input(|i| i.modifiers.command) {
            self.reveal(list[self.selected]);
        }
        if pressed(Key::R) && ctx.input(|i| i.modifiers.command) {
            let left = ctx.input(|i| i.modifiers.shift);
            self.rotate(&group, if left { 3 } else { 1 });
        }
        if pressed(Key::Enter) {
            self.view(!self.viewing);
        } else if self.viewing && pressed(Key::Escape) {
            self.view(false);
        } else if pressed(Key::Escape) {
            self.drop_group();
        }
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 4.0;
        let at_right = |r: Rect, width: f32| Rect::from_min_max(pos2(r.right() - width, r.top()), r.max);
        ui.add_enabled_ui(self.picker.is_none(), |ui| {
            let root = row(ui, icon::LIBRARY, &file_name(&self.root), "", 0.0, false);
            let place = at_right(root.rect, look::ROW * 2.0);
            if root.on_hover_text(tf!("{}\nВыбрать другую папку", self.root.display())).clicked() {
                self.pick_folder(tr("Папка с фото"), ui.ctx());
            }
            let mut ui = ui.new_child(UiBuilder::new().max_rect(place).layout(Layout::left_to_right(Align::Center)));
            ui.spacing_mut().item_spacing.x = 0.0;
            if icon_button(&mut ui, icon::RESCAN, tr("Обновить"), "F5").clicked() {
                self.rescan(ui.ctx());
            }
            if icon_button(&mut ui, icon::SETTINGS, tr("Настройки"), "Ctrl+,").clicked() {
                self.settings = true;
            }
        });
        let search = Id::new("search"); // постоянный номер: иначе с появлением крестика поле потеряет курсор
        let focused = ui.memory(|m| m.has_focus(search));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), look::ROW), Sense::hover());
        let line = if focused { look::SECONDARY } else { look::HAIRLINE };
        ui.painter().rect(rect, 8.0, look::RAISED, Stroke::new(1.0_f32, line), StrokeKind::Inside);
        ui.painter().text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, icon::SEARCH, look::icons(16.0), look::MUTED);
        let layout = Layout::right_to_left(Align::Center);
        let inner = Rect::from_min_max(rect.min + vec2(28.0, 0.0), rect.max);
        ui.scope_builder(UiBuilder::new().max_rect(inner).layout(layout), |ui| {
            let clear = !self.query.is_empty() && icon_button(ui, icon::CLOSE, tr("Отменить поиск"), "Esc").clicked();
            if self.query.is_empty() && !focused {
                ui.add_space(8.0);
                ui.label(RichText::new("Ctrl+F").small().color(look::MUTED));
            }
            let field = TextEdit::singleline(&mut self.query).id(search).frame(false).hint_text(tr("Поиск"));
            let field = ui.add(field.desired_width(f32::INFINITY)).on_hover_text(tr("По именам файлов и папок и по дате съёмки:\n2019, июль 2019, 3 июля, 03.07.2019\n2018–2020, июнь–август 2019, с 3 по 15 июля"));
            if std::mem::take(&mut self.find) {
                field.request_focus();
            }
            let mut changed = field.changed();
            let ours = field.has_focus() || field.lost_focus(); // не внутри input_mut: взаимная блокировка
            let (done, cancel) = ui.input_mut(|i| {
                let mut key = |k| ours && i.consume_key(Modifiers::NONE, k);
                (key(Key::Enter) | key(Key::ArrowDown), key(Key::Escape))
            });
            if done || cancel {
                field.surrender_focus();
            }
            if cancel || clear {
                self.query.clear();
                changed = true;
            }
            if changed {
                self.drop_group();
                self.selected = 0;
                self.view(false);
            }
        });
        let was = self.order;
        let mut order = was;
        let shown = if self.on_timeline() { self.timeline_order() } else { was };
        let name = ORDERS.iter().find(|o| o.0 == shown).map_or("", |o| tr(o.1));
        let reading = if was != Order::Name && self.dates.is_some() { tr("читаю даты") } else { "" };
        let sort = row(ui, icon::SORT, &tf!("Порядок: {}", name), reading, 0.0, false);
        Popup::menu(&sort).show(|ui| {
            ui.set_width(200.0);
            for (value, name) in ORDERS.into_iter().filter(|o| o.0 != Order::Name || !self.on_timeline()) {
                if row(ui, if value == shown { icon::CHECK } else { "" }, tr(name), "", 0.0, false).clicked() {
                    order = value;
                }
            }
        });
        if order != was {
            self.set_order(order);
        }
        ui.add_enabled_ui(!self.list().is_empty(), |ui| {
            let show = row(ui, icon::SLIDESHOW, tr("Слайд-шоу"), "", 0.0, false);
            let place = at_right(show.rect, 48.0).shrink2(vec2(4.0, 4.0));
            if show.on_hover_text(tr("С выбранного фото, Ctrl+4")).clicked() {
                self.start_show(ui.ctx());
            }
            let mut ui = ui.new_child(UiBuilder::new().max_rect(place));
            ui.spacing_mut().button_padding = vec2(4.0, 0.0);
            ui.spacing_mut().interact_size.y = place.height();
            let seconds = DragValue::new(&mut self.interval).range(1.0..=60.0).speed(0.1).fixed_decimals(0).suffix(tr(" с"));
            ui.put(place, seconds).on_hover_text(tr("Сколько секунд показывать фото. Потяните или щёлкните, чтобы ввести"));
        });
        let stars = self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.starred).count();
        let total: usize = self.folders.iter().map(|f| f.photos.len()).sum();
        let lane = row(ui, icon::TIMELINE, tr("Лента по датам"), &total.to_string(), 0.0, self.on_timeline());
        if lane.on_hover_text(tr("Все фото из всех папок по месяцам")).clicked() {
            self.show_place(Place::Timeline);
        }
        let starred = self.place == Place::Starred && !self.searching();
        if row(ui, icon::STAR, tr("Со звёздочкой"), &stars.to_string(), 0.0, starred).clicked() {
            self.show_place(Place::Starred);
        }
        let twins = row(ui, icon::TWINS, tr("Дубликаты"), "", 0.0, self.on_twins());
        if twins.on_hover_text(tr("Одинаковые файлы и похожие снимки из всех папок")).clicked() {
            self.show_place(Place::Twins);
        }
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.set_height(16.0);
            ui.add_space(8.0);
            ui.label(RichText::new(tr("Папки")).small().color(look::MUTED));
        });
        let (mut chosen, mut check) = (None, None);
        ScrollArea::vertical().auto_shrink(false).show_rows(ui, look::ROW, self.folders.len(), |ui, rows| {
            for i in rows {
                let f = &self.folders[i];
                let depth = f.path.strip_prefix(&self.root).map_or(0, |p| p.components().count());
                let selected = self.place == Place::Folder(i) && !self.searching();
                let row = row(ui, icon::FOLDER, &file_name(&f.path), &f.photos.len().to_string(), depth.saturating_sub(1) as f32 * 16.0, selected);
                row.context_menu(|ui| {
                    ui.set_width(280.0);
                    let free = self.repair.is_none() && f.photos.iter().any(|p| is_jpeg(&p.path));
                    ui.add_enabled_ui(free, |ui| {
                        if look::row(ui, icon::REPAIR, tr("Найти и починить повреждённые"), "", 0.0, false).clicked() {
                            check = Some(i);
                            ui.close();
                        }
                    });
                });
                if row.on_hover_text(f.path.to_string_lossy()).clicked() {
                    chosen = Some(Place::Folder(i));
                }
            }
        });
        if let Some(f) = check {
            self.show_place(Place::Folder(f));
            self.start_repair(f, None, ui.ctx());
        }
        if let Some(place) = chosen {
            self.show_place(place);
        }
    }

    fn thumb(&mut self, ui: &mut Ui, rect: Rect, index: usize, at: (usize, usize)) -> (bool, bool, bool, bool) {
        let (path, starred, turns) = {
            let p = &self.folders[at.0].photos[at.1];
            (p.path.clone(), p.starred, p.turns)
        };
        let grouped = !self.picked.is_empty();
        let chosen = if grouped { self.picked.contains(&path) } else { index == self.selected };
        let id = ui.id().with(("thumb", index));
        let response = ui.interact(rect, id, Sense::click());
        let name = file_name(&path);
        response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, chosen, &name));
        let area = rect.shrink(8.0);
        let image = self.images.get(&path, Size::Thumb);
        let place = match &image {
            Some(Some(t)) => fit(t.turned(turns), area, 1.0),
            _ => area,
        };
        let star_rect = Rect::from_min_size(place.right_top() + vec2(-28.0, 4.0), Vec2::splat(24.0));
        let star = ui.interact(star_rect, id.with("star"), Sense::click());
        star.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, starred, tr("Звёздочка")));

        let check_rect = Rect::from_min_size(place.left_top() + Vec2::splat(4.0), Vec2::splat(24.0));
        let check = (!self.viewing).then(|| ui.interact(check_rect, id.with("check"), Sense::click()));
        if let Some(check) = &check {
            check.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, grouped && chosen, tr("Выбрать")));
        }

        let painter = ui.painter();
        match &image {
            Some(Some(t)) => draw(painter, &t.texture, place, turns, 1.0),
            Some(None) => {
                painter.rect_filled(area, 4.0, look::CARD);
                painter.text(area.center(), Align2::CENTER_CENTER, tr("Не читается"), FontId::proportional(12.0), look::MUTED);
            }
            None => {
                painter.rect_filled(area, 4.0, look::CARD);
            }
        }
        if chosen {
            painter.rect_stroke(place.expand(3.0), 4.0, Stroke::new(2.0_f32, look::WAX), StrokeKind::Outside);
        } else if response.hovered() {
            painter.rect_stroke(place.expand(3.0), 4.0, Stroke::new(1.0_f32, look::MUTED), StrokeKind::Outside);
        }
        let over = response.hovered() || star.hovered() || check.as_ref().is_some_and(|c| c.hovered());
        if grouped && chosen {
            painter.circle_filled(check_rect.center(), 11.0, look::WAX);
            painter.text(check_rect.center(), Align2::CENTER_CENTER, icon::CHECK, look::icons(12.0), look::PAGE);
        } else if over && check.is_some() {
            painter.circle(check_rect.center(), 11.0, Color32::from_black_alpha(150), Stroke::new(1.5_f32, look::TEXT));
        }
        if starred || over {
            let (glyph, color) = if starred { (icon::STARRED, look::WAX) } else { (icon::STAR, look::TEXT) };
            painter.circle_filled(star_rect.center(), 12.0, Color32::from_black_alpha(150));
            painter.text(star_rect.center(), Align2::CENTER_CENTER, glyph, look::icons(14.0), color);
        }
        let twin = if self.on_twins() && !self.viewing { self.twin_label(&path) } else { None };
        if let Some(text) = &twin {
            let text = painter.layout_no_wrap(text.clone(), FontId::proportional(12.0), look::TEXT);
            let plate = Rect::from_min_size(place.left_bottom() + vec2(4.0, -24.0), text.size() + vec2(12.0, 4.0));
            painter.rect_filled(plate, 4.0, Color32::from_black_alpha(170));
            painter.galley(plate.min + vec2(6.0, 2.0), text, look::TEXT);
        }
        let name = if twin.is_some() { path.to_string_lossy().into_owned() } else { name };
        let out = (response.clicked(), response.double_clicked(), star.clicked(), check.is_some_and(|c| c.clicked()));
        response.on_hover_text(name);
        out
    }

    fn layout(&self, count: usize, columns: usize) -> Shelf {
        if self.on_timeline() || self.on_twins() {
            Shelf::new(self.months.iter().map(|m| m.0), count, columns, self.tile, HEAD)
        } else {
            Shelf::new([0].into_iter(), count, columns, self.tile, 0.0)
        }
    }

    fn month_name(&self, section: usize) -> String {
        match self.months[section].1.as_str() {
            "?" => tr("Дата ещё не прочитана").into(),
            "=" => tr("Одинаковые файлы").into(),
            "~" => tr("Похожие снимки").into(),
            month => library::month_title(month),
        }
    }

    fn year_scale(&mut self, ui: &mut Ui, rect: Rect, layout: &Shelf) {
        let response = ui.interact(rect, ui.id().with("years"), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, tr("Шкала лет")));
        let painter = ui.painter();
        let place = |offset: f32| rect.top() + offset / layout.height * rect.height();
        let (mut year, mut label, mut tick) = ("", f32::MIN, f32::MIN);
        let mut years = vec![];
        for (section, (_, month)) in self.months.iter().enumerate().take(layout.len()) {
            let y = place(layout.top(section));
            let next = month.get(..4).unwrap_or("");
            if next != year && !next.is_empty() {
                year = next;
                if y - label >= 20.0 {
                    label = y;
                    tick = y + 8.0;
                    years.push((y, layout.top(section)));
                    painter.rect_filled(Rect::from_min_max(pos2(rect.left(), y - 4.0), pos2(rect.right(), y + 18.0)), 0.0, look::PAGE);
                    painter.text(pos2(rect.right() - 8.0, y), Align2::RIGHT_TOP, year, FontId::proportional(12.0), look::SECONDARY);
                    continue;
                }
            }
            if y - tick >= 8.0 {
                tick = y;
                painter.circle_filled(pos2(rect.right() - 12.0, y + 8.0), 1.5, look::MUTED);
            }
        }
        let mut offset = self.grid.0;
        if let Some(mouse) = response.interact_pointer_pos().or(response.hover_pos()) {
            let y = mouse.y.clamp(rect.top(), rect.bottom() - 1.0);
            let exact = years.iter().find(|(top, _)| !response.dragged() && (*top..top + 16.0).contains(&y));
            let target = exact.map_or((y - rect.top()) / rect.height() * layout.height, |e| e.1);
            if response.is_pointer_button_down_on() || response.clicked() {
                offset = target.min(layout.height - self.grid.1).max(0.0);
                self.jump = Some(offset);
            }
            let name = self.month_name(layout.section_at(target));
            let galley = painter.layout_no_wrap(name, FontId::proportional(14.0), look::TEXT);
            let bubble = Rect::from_min_size(pos2(rect.left() - galley.size().x - 16.0, y - 16.0), vec2(galley.size().x + 16.0, 32.0));
            let above = ui.ctx().layer_painter(LayerId::new(egui::Order::Tooltip, response.id));
            above.rect(bubble, 8.0, look::CARD, Stroke::new(1.0_f32, look::HAIRLINE), StrokeKind::Inside);
            above.galley(bubble.min + vec2(8.0, 16.0 - galley.size().y / 2.0), galley, look::TEXT);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let y = place(offset).min(rect.bottom() - 2.0);
        painter.rect_filled(Rect::from_min_size(pos2(rect.left() + 8.0, y), vec2(rect.width() - 8.0, 2.0)), 1.0, look::WAX);
    }

    fn grid(&mut self, ui: &mut Ui, list: &[(usize, usize)], layout: &Shelf) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (tile, columns, head) = (layout.tile, layout.columns, layout.head);
        let (mut place, months) = (ui.max_rect(), self.on_timeline());
        let mut area = ScrollArea::vertical().id_salt(("grid", self.place, &self.query)).auto_shrink(false);
        area = area.scroll_source(scroll_area::ScrollSource { drag: ui.input(|i| i.any_touches()), ..Default::default() });
        if months {
            let scale = place.with_min_x(place.right() - SCALE);
            place.max.x = scale.left();
            self.year_scale(ui, scale.shrink2(vec2(0.0, 8.0)), layout);
            area = area.scroll_bar_visibility(scroll_area::ScrollBarVisibility::AlwaysHidden);
        }
        if std::mem::take(&mut self.reveal) {
            let (offset, height) = self.grid;
            let top = layout.row_top(self.selected);
            area = area.vertical_scroll_offset(offset.min(top - head).max(top + tile - height).max(0.0));
        }
        if let Some(offset) = self.jump.take() {
            area = area.vertical_scroll_offset(offset);
        }
        let mut action = None;
        let mut ui = ui.new_child(UiBuilder::new().max_rect(place));
        let out = area.show_viewport(&mut ui, |ui, view| {
            ui.set_width(ui.available_width());
            ui.set_height(layout.height);
            let origin = ui.max_rect().min;
            let band = self.drag_band(ui, list, layout, view);
            let shown = layout.section_at(view.min.y)..=layout.section_at(view.max.y);
            for section in shown.clone() {
                let photos = layout.photos(section);
                let top = layout.top(section) + head;
                let first = ((view.min.y - top) / tile).max(0.0) as usize;
                let end = ((view.max.y - top) / tile).ceil().max(0.0) as usize;
                for i in photos.start + first * columns..(photos.start + end * columns).min(photos.end) {
                    let (row, column) = ((i - photos.start) / columns, (i - photos.start) % columns);
                    let min = origin + vec2(column as f32 * tile, top + row as f32 * tile);
                    let hit = self.thumb(ui, Rect::from_min_size(min, Vec2::splat(tile)), i, list[i]);
                    if hit.0 || hit.2 || hit.3 {
                        action = Some((i, hit));
                    }
                }
            }
            if let Some(band) = band {
                ui.painter().rect(band, 2.0, look::WAX.gamma_multiply(0.15), Stroke::new(1.0_f32, look::WAX), StrokeKind::Inside);
            }
            for section in shown.filter(|_| head > 0.0) {
                let y = layout.top(section).max(view.min.y.min(layout.top(section + 1) - head));
                let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(ui.available_width(), head));
                let painter = ui.painter();
                painter.rect_filled(rect.with_min_y(rect.top() - 8.0), 0.0, look::PAGE);
                let title = painter.text(rect.left_center() + vec2(8.0, 0.0), Align2::LEFT_CENTER, self.month_name(section), FontId::proportional(18.0), look::TEXT);
                let count = tf!("{} фото", layout.photos(section).len());
                painter.text(title.right_center() + vec2(12.0, 2.0), Align2::LEFT_CENTER, count, FontId::proportional(12.0), look::MUTED);
            }
        });
        self.grid = (out.state.offset.y, out.inner_rect.height());
        if let Some((i, (_, double, star, check))) = action {
            let keys = ui.input(|i| i.modifiers);
            if star {
                self.toggle_star(&[list[i]]);
            } else {
                (self.error, self.info) = (None, None);
                self.pick(list, i, if check { Modifiers::COMMAND } else { keys });
                if double && !check && !keys.any() {
                    self.view(true);
                }
            }
        }
        self.settle(list);
    }

    fn drag_band(&mut self, ui: &mut Ui, list: &[(usize, usize)], layout: &Shelf, view: Rect) -> Option<Rect> {
        let (origin, area) = (ui.max_rect().min, ui.clip_rect());
        let back = ui.interact(area, ui.id().with("band"), Sense::click_and_drag());
        if back.clicked() {
            self.drop_group();
        }
        if back.drag_started_by(PointerButton::Primary) {
            let start = ui.input(|i| i.pointer.press_origin())? - origin;
            let mut base = HashSet::new();
            if ui.input(|i| i.modifiers.command) {
                base.extend(self.targets(list).into_iter().map(|at| self.path(at)));
            }
            self.band = Some((start, base));
        }
        if !back.dragged() {
            self.band = None;
        }
        let (start, base) = self.band.clone()?;
        let mouse = ui.input(|i| i.pointer.latest_pos())?;
        let band = Rect::from_two_pos(start.to_pos2(), (mouse - origin).to_pos2());
        self.pick_inside(list, &layout.inside(band), &base);
        let past = (mouse.y - area.bottom()).max(0.0) + (mouse.y - area.top()).min(0.0);
        if past != 0.0 {
            self.jump = Some((view.min.y + past * 0.3).clamp(0.0, (layout.height - view.height()).max(0.0)));
            ui.ctx().request_repaint();
        }
        Some(band.translate(origin.to_vec2()))
    }

    fn details_panel(&mut self, ctx: &Context, list: &[(usize, usize)]) {
        if let Some(rx) = self.details_rx.take() {
            match rx.try_recv() {
                Ok(found) => self.details = Some(found),
                Err(mpsc::TryRecvError::Empty) => self.details_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        let Some(&(f, p)) = list.get(self.selected).filter(|_| self.details_open) else { return };
        let photo = &self.folders[f].photos[p];
        let ready = self.details.as_ref().is_some_and(|d| d.0 == photo.path);
        if !ready && self.details_rx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.details_rx = Some(rx);
            let (path, ctx) = (photo.path.clone(), ctx.clone());
            thread::spawn(move || {
                let rows = image::details(&path);
                let _ = tx.send((path, rows));
                ctx.request_repaint();
            });
        }
        let mut rows: Rows = vec![];
        if let Some((when, date)) = photo.date.as_ref().and_then(|d| Some((d.when()?, d))) {
            rows.push((if date.taken { tr("Снято") } else { tr("Файл изменён, даты съёмки нет") }, when));
        }
        if let Some((_, found)) = self.details.as_ref().filter(|_| ready) {
            rows.extend(found.iter().cloned());
        }
        rows.push((tr("Папка"), self.folders[f].path.display().to_string()));
        let name = file_name(&photo.path);
        let frame = egui::Frame::NONE.fill(look::SIDEBAR).inner_margin(16);
        let mut close = false;
        SidePanel::right("details").resizable(false).exact_width(280.0).frame(frame).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Сведения"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = icon_button(ui, icon::CLOSE, tr("Закрыть сведения"), "I").clicked();
                });
            });
            ScrollArea::vertical().show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(Label::new(name).wrap());
                for (title, value) in rows {
                    ui.add_space(12.0);
                    ui.label(RichText::new(title).small().color(look::MUTED));
                    ui.add(Label::new(RichText::new(value).color(look::SECONDARY)).wrap());
                }
            });
        });
        if close {
            self.details_open = false;
        }
    }

    fn filmstrip(&mut self, ui: &mut Ui, list: &[(usize, usize)]) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let side = 84.0;
        let mut area = ScrollArea::horizontal().auto_shrink(false);
        if std::mem::take(&mut self.reveal) {
            let x = (self.selected as f32 + 0.5) * side - ui.available_width() / 2.0;
            area = area.horizontal_scroll_offset(x.max(0.0));
        }
        let mut action = None;
        area.show_viewport(ui, |ui, view| {
            ui.set_width(list.len() as f32 * side);
            ui.set_height(side);
            let origin = ui.max_rect().min;
            let first = (view.min.x / side).max(0.0) as usize;
            for i in first..((view.max.x / side).ceil() as usize).min(list.len()) {
                let rect = Rect::from_min_size(origin + vec2(i as f32 * side, 0.0), Vec2::splat(side));
                let hit = self.thumb(ui, rect, i, list[i]);
                if hit.0 || hit.2 {
                    action = Some((i, hit.2));
                }
            }
        });
        match action {
            Some((i, true)) => self.toggle_star(&[list[i]]),
            Some((i, false)) => {
                (self.error, self.info) = (None, None);
                self.selected = i;
                self.view(true);
            }
            None => {}
        }
    }

    fn photo(&mut self, ui: &mut Ui, list: &[(usize, usize)]) {
        let path_at = |i: usize| self.folders[list[i].0].photos[list[i].1].path.clone();
        let path = path_at(self.selected);
        let turns = self.folders[list[self.selected].0].photos[list[self.selected].1].turns;
        let around: Vec<_> = [self.selected + 1, self.selected.wrapping_sub(1)]
            .into_iter()
            .filter(|&i| i < list.len())
            .map(path_at)
            .collect();

        let area = ui.max_rect();
        let ppp = ui.ctx().pixels_per_point();
        let response = ui.interact(area, ui.id().with("photo"), Sense::click_and_drag());
        let screen = self.images.get(&path, Size::Screen);
        let shown_now = match &screen {
            Some(t) => t.clone(),
            None if self.show.is_some() && self.shown.is_some() => None,
            None => self.images.get(&path, Size::Thumb).flatten(),
        };
        if let Some(mut image) = shown_now {
            let size = image.turned(turns);
            let limit = if screen.is_some() { 1.0 / ppp } else { f32::INFINITY };
            let margin = if self.show.is_some() { 0.0 } else { 16.0 };
            let base = fit(size, area.shrink(margin), limit);
            let actual = (size.x / ppp / base.width()).max(1.0);
            let goal = (response.double_clicked() && screen.is_some()).then(|| if self.zoom > 1.0 { 1.0 } else { actual });
            let rect = self.pan_zoom(ui, &response, area, base, goal, response.drag_delta());
            let shown = rect.size();
            let mut loading = false;
            if screen.is_some() {
                (image, loading) = self.sharpest(&path, image, shown * ppp);
            }
            let next = Shown { path, texture: image.texture, rect, turns };
            self.blend(ui, next);
            if self.zoom > 1.0 && screen.is_some() {
                let percent = (shown.x * ppp / size.x * 100.0).round();
                let text = format!("{percent}%{}", if loading { tr("  загрузка…") } else { "" });
                let at = area.left_top() + vec2(12.0, 10.0);
                let galley = ui.painter().layout_no_wrap(text, FontId::proportional(14.0), Color32::WHITE);
                let back = Rect::from_min_size(at, galley.size()).expand2(vec2(6.0, 3.0));
                ui.painter().rect_filled(back, 4.0, Color32::from_black_alpha(160));
                ui.painter().galley(at, galley, Color32::WHITE);
            }
        } else if let (None, Some(old)) = (&screen, &self.shown) {
            draw(ui.painter(), &old.texture, old.rect, old.turns, 1.0);
        } else {
            (self.shown, self.fade) = (None, None);
            let text = if screen.is_some() { tr("Не удалось открыть файл") } else { tr("Загрузка…") };
            ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), Color32::GRAY);
        }
        for p in &around {
            self.images.get(p, Size::Screen);
        }
    }

    fn pan_zoom(&mut self, ui: &Ui, response: &Response, area: Rect, base: Rect, goal: Option<f32>, drag: Vec2) -> Rect {
        let ppp = ui.ctx().pixels_per_point();
        let old = self.zoom;
        if response.hovered() {
            let wheel = ui.input(|i| i.smooth_scroll_delta.y / 300.0 + i.zoom_delta().ln());
            self.zoom = (self.zoom * wheel.exp()).clamp(1.0, 32.0);
        }
        self.zoom = goal.unwrap_or(self.zoom);
        if let Some(mouse) = response.hover_pos().or(response.interact_pointer_pos()) {
            self.pan = (mouse - area.center()) * (1.0 - self.zoom / old) + self.pan * (self.zoom / old);
        }
        self.pan += drag;
        let shown = base.size() * self.zoom;
        let slack = ((shown - area.size()) / 2.0).max(Vec2::ZERO);
        self.pan = self.pan.clamp(-slack, slack);
        let min = (area.center() + self.pan - shown / 2.0).to_vec2() * ppp;
        Rect::from_min_size((min.round() / ppp).to_pos2(), shown)
    }

    fn sharpest(&mut self, path: &Path, image: Loaded, pixels: Vec2) -> (Loaded, bool) {
        let have = image.texture.size_vec2().max_elem();
        if image.original.max_elem() <= have || pixels.max_elem() <= have {
            return (image, false);
        }
        match self.images.get(path, Size::Original) {
            Some(full) => (full.unwrap_or(image), false),
            None => (image, true),
        }
    }

    fn blend(&mut self, ui: &Ui, next: Shown) {
        let now = ui.input(|i| i.time);
        let time = if self.show.is_some() { 0.7 } else { 0.18 };
        self.fade.take_if(|f| now - f.1 >= time);
        if let Some(old) = self.shown.take_if(|old| old.path != next.path) {
            self.fade = if self.fade.is_none() { Some((old, now)) } else { None };
        }
        let painter = ui.painter();
        if let Some((old, start)) = &self.fade {
            let t = ((now - start) / time) as f32;
            let t = t * t * (3.0 - 2.0 * t);
            let (all, new) = (ui.clip_rect(), next.rect);
            let middle = all.y_range().intersection(new.y_range());
            for (part, alpha) in [
                (new, 1.0),
                (Rect::from_x_y_ranges(all.x_range(), all.top()..=new.top()), 1.0 - t),
                (Rect::from_x_y_ranges(all.x_range(), new.bottom()..=all.bottom()), 1.0 - t),
                (Rect::from_x_y_ranges(all.left()..=new.left(), middle), 1.0 - t),
                (Rect::from_x_y_ranges(new.right()..=all.right(), middle), 1.0 - t),
            ] {
                draw(&painter.with_clip_rect(part.intersect(all)), &old.texture, old.rect, old.turns, alpha);
            }
            draw(painter, &next.texture, next.rect, next.turns, t);
            ui.ctx().request_repaint();
        } else {
            draw(painter, &next.texture, next.rect, next.turns, 1.0);
        }
        self.shown = Some(next);
    }
}

fn turned_uv(turns: u8) -> [Pos2; 4] {
    let mut uv = [pos2(0.0, 0.0), pos2(1.0, 0.0), pos2(1.0, 1.0), pos2(0.0, 1.0)];
    uv.rotate_right(turns as usize % 4);
    uv
}

fn is_jpeg(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["jpg", "jpeg", "jpe", "jfif"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn donors(paths: &[PathBuf], i: usize) -> Vec<PathBuf> {
    let mut near: Vec<_> = (0..paths.len()).filter(|&k| k != i).collect();
    near.sort_by_key(|k| k.abs_diff(i));
    near.into_iter().take(40).map(|k| paths[k].clone()).collect()
}

fn copy_path(path: &Path, word: &str, kind: &str, n: usize) -> PathBuf {
    let mark = if n == 1 { word.to_owned() } else { format!("{word} {n}") };
    path.with_file_name(format!("{} ({mark}).{kind}", path.file_stem().unwrap_or_default().to_string_lossy()))
}

fn write_copy(path: &Path, word: &str, kind: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for n in 1..100 {
        let copy = copy_path(path, word, kind, n);
        let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&copy) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(tf!("копия не создана: {}", e)),
        };
        if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(&copy);
            return Err(tf!("копия не записана: {}", e));
        }
        return Ok(copy);
    }
    Err(tr("слишком много копий рядом").into())
}

fn repair_if_new(paths: &[PathBuf], i: usize) -> Result<(PathBuf, String), Failure> {
    if copy_path(&paths[i], tr("починено"), "jpg", 1).exists() {
        return Err(Failure::Healthy(tr("Копия уже есть.")));
    }
    if files::in_cloud(&paths[i]) {
        return Err(Failure::Lost(tr("файл в облаке и не скачан, не проверен").into()));
    }
    repair_copy(&paths[i], &donors(paths, i))
}

fn repair_copy(path: &Path, donors: &[PathBuf]) -> Result<(PathBuf, String), Failure> {
    let data = std::fs::read(path).map_err(|e| Failure::Lost(e.to_string()))?;
    let fixed = repair::repair(&data, donors.iter().filter_map(|d| std::fs::read(d).ok()))?;
    let copy = write_copy(path, tr("починено"), "jpg", &fixed.bytes).map_err(Failure::Lost)?;
    let share = (fixed.share * 100.0).floor();
    let note = if fixed.borrowed { tr(", заголовок с другого фото, цвета могут отличаться") } else { "" };
    let detail = match (fixed.detail * 100.0).floor() {
        detail if detail < 99.0 => tf!(", мелких деталей {}%", detail),
        _ => String::new(),
    };
    let text = tf!("Сохранено «{}»: уцелело примерно {}% снимка{}{}", file_name(&copy), share, detail, note);
    Ok((copy, text))
}

fn draw(painter: &Painter, texture: &TextureHandle, rect: Rect, turns: u8, alpha: f32) {
    let color = Color32::WHITE.gamma_multiply(alpha);
    let corners = [rect.left_top(), rect.right_top(), rect.right_bottom(), rect.left_bottom()];
    let mut mesh = Mesh::with_texture(texture.id());
    mesh.indices = vec![0, 1, 2, 0, 2, 3];
    mesh.vertices = std::iter::zip(corners, turned_uv(turns))
        .map(|(pos, uv)| epaint::Vertex { pos, uv, color })
        .collect();
    painter.add(mesh);
}

fn fit(size: Vec2, area: Rect, limit: f32) -> Rect {
    let k = (area.width() / size.x).min(area.height() / size.y).min(limit);
    Rect::from_center_size(area.center(), size * k.max(0.0))
}

impl App {
    fn frame(&mut self, ctx: &Context) {
        self.images.receive(ctx);
        self.receive_folders();
        self.receive_repair();
        self.receive_deleted();
        self.receive_transfer(ctx);
        self.receive_changes();
        self.receive_dates();
        match self.picker.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(root)) => {
                self.picker = None;
                if let Some((paths, moving)) = self.bring.take() {
                    self.start_transfer(paths, moving, root, ctx);
                } else {
                    self.root = root;
                    self.rescan(ctx);
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => (self.picker, self.bring) = (None, None),
            _ => {}
        }
        self.refresh_timeline(ctx);
        self.run_twins(ctx);
        if self.run_show(ctx) || self.run_sketch(ctx) || self.run_edit(ctx) {
            return;
        }

        if !self.viewing {
            SidePanel::left("library").default_width(264.0).frame(egui::Frame::NONE.fill(look::SIDEBAR).inner_margin(12)).show(ctx, |ui| self.sidebar(ui));
        }
        let list = self.list();
        self.selected = self.selected.min(list.len().saturating_sub(1));
        self.details_panel(ctx, &list);
        let scale = if self.on_timeline() { SCALE } else { 0.0 };
        let columns = ((ctx.available_rect().width() - 16.0 - scale) / self.tile).max(1.0) as usize;
        self.keys(ctx, &list, &self.layout(list.len(), columns));
        let list = self.list();
        self.selected = self.selected.min(list.len().saturating_sub(1));
        if list.is_empty() {
            self.viewing = false;
        }
        self.settle(&list);
        let group = self.targets(&list);
        let single = self.picked.is_empty();
        self.read_dates(ctx, &list);
        self.check_damage(ctx, &list);

        let bar = egui::Frame::NONE.fill(look::PAGE).inner_margin(Margin { left: 16, right: 16, top: 8, bottom: 8 });
        TopBottomPanel::bottom("status").frame(bar).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.set_height(20.0);
                ui.spacing_mut().interact_size.y = 20.0;
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                if !single {
                    ui.label(tf!("Выбрано фото: {}", group.len()));
                } else if let Some(&(f, p)) = list.get(self.selected) {
                    let photo = &self.folders[f].photos[p];
                    if photo.starred {
                        ui.label(RichText::new(icon::STARRED).font(look::icons(14.0)).color(look::WAX));
                    }
                    ui.label(file_name(&photo.path));
                    ui.label(RichText::new(tf!("{} из {}", self.selected + 1, list.len())).color(look::SECONDARY));
                    if let Some(date) = &photo.date {
                        ui.label(RichText::new(date.to_string()).color(look::SECONDARY));
                    }
                }
                if let Some(e) = &self.error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                } else if let Some(info) = &self.info {
                    let label = ui.label(info);
                    if !self.report.is_empty() {
                        label.on_hover_text(&self.report);
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.add_space(-8.0);
                let gap = |ui: &mut Ui| ui.add_space(12.0);
                if self.viewing {
                    if icon_button(ui, icon::BACK, tr("К папке"), "Esc").clicked() {
                        self.view(false);
                    }
                    gap(ui);
                }
                if !single {
                    if icon_button(ui, icon::CLOSE, tr("Снять выбор"), "Esc").clicked() {
                        self.drop_group();
                    }
                    gap(ui);
                }
                if !group.is_empty() {
                    if icon_button(ui, icon::LEFT, tr("Повернуть влево"), "Ctrl+Shift+R").clicked() {
                        self.rotate(&group, 3);
                    }
                    if icon_button(ui, icon::RIGHT, tr("Повернуть вправо"), "Ctrl+R").clicked() {
                        self.rotate(&group, 1);
                    }
                    gap(ui);
                }
                if let Some(&at) = list.get(self.selected) {
                    if !single {
                        if icon_button(ui, icon::STAR, tr("Отметить звёздочкой"), tr("Пробел. Поставить звёздочку, а если она есть у всех, снять")).clicked() {
                            self.toggle_star(&group);
                        }
                    } else if button(ui, icon::DRAW, tr("Рисовать")).on_hover_text(tr("D. Кисть, фигуры, текст")).clicked() {
                        self.start_sketch(at);
                    }
                    if single && button(ui, icon::CROP, tr("Править")).on_hover_text(tr("E. Обрезка, горизонт, свет и цвет")).clicked() {
                        self.start_edit(at, ctx);
                    }
                    gap(ui);
                    if icon_button(ui, icon::COPY, tr("Копировать"), tr("Ctrl+C. Файл можно вставить в папку, письмо или чат")).clicked() {
                        self.copy(&group);
                    }
                    ui.add_enabled_ui(self.can_transfer(), |ui| {
                        for (glyph, name, moving) in [(icon::COPY_TO, tr("Скопировать в папку"), false), (icon::MOVE_TO, tr("Переместить в папку"), true)] {
                            if icon_button(ui, glyph, name, "").clicked() {
                                self.ask_where(&group, moving, ctx);
                            }
                        }
                    });
                    if single && icon_button(ui, icon::REVEAL, tr("Показать в проводнике"), "Ctrl+E").clicked() {
                        self.reveal(at);
                    }
                    if icon_button(ui, icon::INFO, tr("Сведения о снимке"), "I").clicked() {
                        self.details_open = !self.details_open;
                    }
                    ui.scope(|ui| {
                        ui.visuals_mut().widgets.hovered.fg_stroke.color = look::DANGER;
                        if icon_button(ui, icon::DELETE, tr("Удалить в корзину"), "Delete").clicked() {
                            self.asking = Some(group.iter().map(|&at| self.path(at)).collect());
                        }
                    });
                    if self.viewing {
                        gap(ui);
                        if icon_button(ui, icon::SLIDESHOW, tr("Слайд-шоу"), "Ctrl+4").clicked() {
                            self.start_show(ctx);
                        }
                    }
                }
                if self.on_twins() && !self.viewing && !self.extras(&list).is_empty() {
                    gap(ui);
                    let hint = tr("Выберет одинаковые файлы, кроме одного из каждого набора. Похожие снимки не трогает");
                    if button(ui, icon::TWINS, tr("Выбрать лишние копии")).on_hover_text(hint).clicked() {
                        self.pick_extras(&list);
                    }
                }
                gap(ui);
                if let Some(job) = &self.transfer {
                    ui.spinner();
                    ui.label(if job.moving { tr("Перемещаю…") } else { tr("Копирую…") });
                } else if let Some(job) = &self.repair {
                    ui.spinner();
                    if job.whole {
                        ui.label(tf!("Проверяю папку: {} из {}, исправлено: {}", job.done, job.total, job.saved.len()));
                        if ui.button(tr("Стоп")).clicked() {
                            job.stop.store(true, Relaxed);
                        }
                    } else {
                        ui.label(tr("Чиню…"));
                    }
                } else {
                    let damaged = |p: &library::Photo| self.damage.get(&p.path) == Some(&true);
                    let one = list.get(self.selected).copied().filter(|&(f, p)| damaged(&self.folders[f].photos[p]));
                    let folder = if let Place::Folder(f) = self.place { Some(f) } else { None };
                    let folder = folder.filter(|&f| !self.viewing && !self.searching() && self.folders.get(f).is_some_and(|x| x.photos.iter().any(damaged)));
                    let hint = tr("Файл повреждён. Сохранить рядом исправленную копию, оригинал не меняется");
                    if let Some((f, p)) = one {
                        if button(ui, icon::REPAIR, tr("Починить")).on_hover_text(hint).clicked() {
                            self.start_repair(f, Some(p), ctx);
                        }
                    }
                    let hint = tr("В этой папке есть повреждённые фото. Проверить все JPEG и сохранить рядом исправленные копии, оригиналы не меняются");
                    if let Some(f) = folder.filter(|_| self.repair.is_none()) {
                        if button(ui, icon::REPAIR, tr("Починить папку")).on_hover_text(hint).clicked() {
                            self.start_repair(f, None, ctx);
                        }
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.viewing {
                        ui.spacing_mut().interact_size.y = 20.0;
                        let size = Slider::new(&mut self.tile, 96.0..=256.0).show_value(false);
                        ui.add(size).on_hover_text(tr("Размер миниатюр"));
                    }
                    if self.dates.is_some() && (self.on_timeline() || self.searching_dates()) {
                        let left = self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.date.is_none()).count();
                        ui.add_space(12.0);
                        ui.label(RichText::new(tf!("Читаю даты, осталось: {}", left)).color(look::SECONDARY));
                        ui.spinner();
                    }
                    if let Some((done, total)) = self.twins_progress().filter(|_| self.on_twins()) {
                        ui.add_space(12.0);
                        ui.label(RichText::new(tf!("Сравниваю фото: {} из {}", done, total)).color(look::SECONDARY));
                        ui.spinner();
                    }
                    if self.scan.is_some() {
                        ui.add_space(12.0);
                        ui.label(RichText::new(tf!("Ищу фото, папок: {}", self.folders.len())).color(look::SECONDARY));
                        ui.spinner();
                    }
                });
            });
        });

        if self.viewing {
            let frame = egui::Frame::NONE.fill(SHADE);
            TopBottomPanel::bottom("strip").exact_height(98.0).frame(frame).show(ctx, |ui| self.filmstrip(ui, &list));
            CentralPanel::default().frame(frame).show(ctx, |ui| self.photo(ui, &list));
        } else {
            CentralPanel::default().frame(egui::Frame::NONE.fill(look::PAGE).inner_margin(Margin::same(8))).show(ctx, |ui| {
                if list.is_empty() {
                    let text = match (self.scan.is_some(), self.place) {
                        (true, _) => tr("Ищу фотографии…"),
                        _ if self.dates.is_some() && self.searching_dates() => tr("Читаю даты съёмки…"),
                        _ if self.searching() => tr("Ничего не найдено. Поиск идёт по именам файлов и папок и по дате съёмки."),
                        (_, Place::Twins) if self.twins_pending() => tr("Ищу одинаковые и похожие снимки…"),
                        (_, Place::Twins) => tr("Одинаковых и похожих снимков нет."),
                        (_, Place::Starred) => tr("Пока нет фото со звёздочкой. Выберите фото и нажмите пробел."),
                        _ => tr("Здесь нет фотографий. Выберите другую папку."),
                    };
                    ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(look::SECONDARY)));
                } else {
                    self.grid(ui, &list, &self.layout(list.len(), columns));
                }
            });
        }
        self.ask(ctx);
        self.settings_window(ctx);
        self.images.wanted.sort_by_key(|k| k.1 == Size::Thumb || !self.viewing);
        self.images.submit();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if let Ok(RawWindowHandle::Win32(window)) = frame.window_handle().map(|h| h.as_raw()) {
            self.window = window.hwnd.get();
            let monitor = Some(image::monitor_of(window.hwnd.get()));
            if self.monitor != monitor {
                self.monitor = monitor;
                self.images.set_screen(monitor.and_then(image::monitor_profile).map(Arc::new));
            }
        }
        self.frame(ctx);
    }

    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        storage.set_string("root", self.root.to_string_lossy().into_owned());
        storage.set_string("tile", self.tile.to_string());
        let order = ORDERS.iter().position(|o| o.0 == self.order).unwrap_or(0);
        storage.set_string("order", order.to_string());
        storage.set_string("details", self.details_open.to_string());
        storage.set_string("advanced", self.pen.advanced.to_string());
        storage.set_string("lang", lang::LANGS[lang::now()].0.to_owned());
        self.save_dates();
        storage.set_string("interval", self.interval.to_string());
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size([1200.0, 800.0]).with_transparent(true).with_icon(look::window_icon()),
        ..Default::default()
    };
    eframe::run_native("Viewer", options, Box::new(|cc| Ok(Box::new(App::from_args(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(app: &mut App, ctx: &Context, time: f64, events: Vec<Event>) {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
        let modifiers = events.iter().find_map(|e| if let Event::Key { modifiers, .. } | Event::PointerButton { modifiers, .. } = e { Some(*modifiers) } else { None }).unwrap_or_default();
        let _ = ctx.run(RawInput { modifiers, screen_rect, time: Some(time), events, max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
    }

    fn press(app: &mut App, ctx: &Context, time: f64, name: &str) {
        ctx.enable_accesskit();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
        let out = ctx.run(RawInput { screen_rect, time: Some(time - 0.01), max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let node = nodes.iter().find(|n| n.1.label() == Some(name)).unwrap_or_else(|| panic!("нет кнопки «{name}»"));
        let b = node.1.bounds().unwrap();
        assert!(b.x0 >= 0.0 && b.x1 <= 1200.0 && b.y1 <= 800.0, "«{name}» за краем окна");
        click(app, ctx, time, pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0));
    }

    fn labels(app: &mut App, ctx: &Context, time: f64) -> Vec<String> {
        ctx.enable_accesskit();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
        let out = ctx.run(RawInput { screen_rect, time: Some(time), max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
        out.platform_output.accesskit_update.unwrap().nodes.iter().filter_map(|n| n.1.label().map(str::to_owned)).collect()
    }

    fn click(app: &mut App, ctx: &Context, time: f64, pos: Pos2) {
        step(app, ctx, time, vec![Event::PointerMoved(pos)]);
        for (dt, pressed) in [(0.02, true), (0.06, false)] {
            let button = PointerButton::Primary;
            step(app, ctx, time + dt, vec![Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
        }
    }

    fn overwrite(path: &Path, bytes: &[u8]) {
        let done = (0..100).any(|_| std::fs::write(path, bytes).is_ok() || { thread::sleep(std::time::Duration::from_millis(50)); false });
        assert!(done, "файл занят: {}", path.display());
    }

    fn clean_up(dir: &Path) {
        let gone = (0..100).any(|_| std::fs::remove_dir_all(dir).is_ok() || { thread::sleep(std::time::Duration::from_millis(50)); false });
        assert!(gone, "временная папка занята");
    }

    #[test]
    fn quarter_turn_is_clockwise() {
        assert_eq!(turned_uv(1)[1], pos2(0.0, 0.0));
        assert_eq!(turned_uv(3)[3], pos2(0.0, 0.0));
    }

    #[test]
    fn repair_button() {
        let dir = std::env::temp_dir().join(format!("viewer-repair-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let good = std::fs::read(data.join("photo.jpg")).unwrap();
        let mut headless = good.clone();
        headless[..500].fill(0);
        std::fs::write(dir.join("1.jpg"), &headless).unwrap();
        std::fs::write(dir.join("2.jpg"), &good[..good.len() / 2]).unwrap();
        std::fs::copy(data.join("donor.jpg"), dir.join("3.jpg")).unwrap();
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), Some(dir.join("1.jpg")), 160.0);
        while !app.viewing {
            step(&mut app, &ctx, 0.0, vec![]);
        }
        let names = |app: &App| app.folders[0].photos.iter().map(|p| file_name(&p.path)).collect::<Vec<_>>();
        for (i, (selected, copy)) in [(0, "1 (починено).jpg"), (2, "2 (починено).jpg"), (2, "2 (починено 2).jpg")].into_iter().enumerate() {
            let time = 1.0 + i as f64 * 2.0;
            app.selected = selected;
            step(&mut app, &ctx, time, vec![]);
            step(&mut app, &ctx, time + 0.1, vec![]);
            while !app.damage.contains_key(&app.selected_path().unwrap()) {
                step(&mut app, &ctx, time + 0.1, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
            press(&mut app, &ctx, time + 0.2, "Починить");
            assert!(app.repair.is_some(), "кнопка не нажалась: {copy}");
            while app.repair.is_some() {
                step(&mut app, &ctx, time + 0.5, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
            assert_eq!(app.error, None);
            assert_eq!((app.selected, names(&app)[selected + 1].as_str()), (selected + 1, copy));
        }
        assert_eq!(std::fs::read(dir.join("1.jpg")).unwrap(), headless, "оригинал изменён");
        let progressive = std::fs::read(data.join("photo-progressive.jpg")).unwrap();
        std::fs::write(dir.join("4.jpg"), &progressive[..progressive.len() * 7 / 10]).unwrap();
        let (_, message) = repair_copy(&dir.join("4.jpg"), &[]).unwrap();
        assert!(message.starts_with("Сохранено «4 (починено).jpg»: уцелело примерно 100% снимка, мелких деталей "), "{message}");
        clean_up(&dir);
    }

    #[test]
    fn asks_before_deleting() {
        let dir = std::env::temp_dir().join(format!("viewer-delete-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        for name in ["1.jpg", "2.jpg", "3.jpg"] {
            std::fs::copy(data.join("plain.jpg"), dir.join(name)).unwrap();
        }
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        while app.scan.is_some() {
            step(&mut app, &ctx, 0.0, vec![]);
        }
        let press = |app: &mut App, time: f64, key| {
            step(app, &ctx, time, vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        };
        app.selected = 1;
        press(&mut app, 1.0, Key::Delete);
        assert_eq!(app.asking, Some(vec![dir.join("2.jpg")]));
        press(&mut app, 1.1, Key::ArrowRight);
        assert_eq!(app.selected, 1);
        press(&mut app, 1.2, Key::Escape);
        step(&mut app, &ctx, 1.3, vec![]);
        assert!(app.asking.is_none() && dir.join("2.jpg").exists());

        let names = |app: &App| app.folders[0].photos.iter().map(|p| file_name(&p.path)).collect::<Vec<_>>();
        app.deleted.0.send((vec![dir.join("1.jpg")], Err("занят".into()))).unwrap();
        step(&mut app, &ctx, 2.0, vec![]);
        assert_eq!((app.error.as_deref(), names(&app).len()), (Some("1.jpg не удалён: занят"), 3));
        app.deleted.0.send((vec![dir.join("1.jpg")], Ok(true))).unwrap();
        step(&mut app, &ctx, 2.1, vec![]);
        assert_eq!(names(&app)[app.selected], "2.jpg");
        app.deleted.0.send((vec![dir.join("2.jpg")], Ok(true))).unwrap();
        step(&mut app, &ctx, 2.2, vec![]);
        assert_eq!((names(&app), app.selected), (vec!["3.jpg".to_owned()], 0));
        app.view(true);
        app.deleted.0.send((vec![dir.join("3.jpg")], Ok(true))).unwrap();
        step(&mut app, &ctx, 2.3, vec![]);
        assert!(names(&app).is_empty() && !app.viewing);
        clean_up(&dir);
    }

    #[test]
    fn sorts_by_date() {
        let dir = std::env::temp_dir().join(format!("viewer-dates-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let dated = std::fs::read(data.join("dated.jpg")).unwrap();
        let at = dated.windows(4).position(|w| w == b"2019").unwrap();
        for (name, year) in [("1.jpg", "2015"), ("2.jpg", "2009"), ("3.jpg", "2012"), ("10.jpg", "2012")] {
            let mut bytes = dated.clone();
            bytes[at..at + 4].copy_from_slice(year.as_bytes());
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        let names = |app: &App| app.list().iter().map(|&(f, p)| file_name(&app.folders[f].photos[p].path)).collect::<Vec<_>>().join(" ");
        let read = |app: &mut App| {
            while app.scan.is_some() || app.folders[0].photos.iter().any(|p| p.date.is_none()) || app.dates.is_some() {
                let now = ctx.input(|i| i.time);
                step(app, &ctx, now, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        read(&mut app);
        assert_eq!(names(&app), "1.jpg 2.jpg 3.jpg 10.jpg");
        app.selected = 2;
        app.set_order(Order::OldFirst);
        assert_eq!((names(&app).as_str(), app.selected), ("2.jpg 3.jpg 10.jpg 1.jpg", 1));
        app.set_order(Order::NewFirst);
        assert_eq!((names(&app).as_str(), app.selected), ("1.jpg 3.jpg 10.jpg 2.jpg", 1));
        step(&mut app, &ctx, 1.0, vec![]);
        press(&mut app, &ctx, 1.1, "Порядок: сначала новые");
        press(&mut app, &ctx, 1.3, "сначала старые");
        assert_eq!(names(&app), "2.jpg 3.jpg 10.jpg 1.jpg");
        app.set_order(Order::NewFirst);
        app.folders[0].photos.iter_mut().for_each(|p| p.date = None);
        app.selected = 0;
        for (query, found) in [("2012", "3.jpg 10.jpg"), ("февраль 2009", "2.jpg"), ("3 февраля", "1.jpg 3.jpg 10.jpg 2.jpg"), ("2012 10", "10.jpg"), ("2010-2015", "1.jpg 3.jpg 10.jpg"), ("март", "")] {
            app.query = query.into();
            let now = ctx.input(|i| i.time);
            step(&mut app, &ctx, now, vec![]);
            read(&mut app);
            assert_eq!(names(&app), found, "{query}");
        }
        app.query.clear();
        app.toggle_star(&[(0, 3)]);
        app.toggle_star(&[(0, 0)]);
        app.show_place(Place::Starred);
        assert_eq!(names(&app), "1.jpg 2.jpg");
        app.rescan(&ctx);
        read(&mut app);
        assert_eq!((names(&app).as_str(), app.selected), ("1.jpg 3.jpg 10.jpg 2.jpg", 0));
        app.set_order(Order::Name);
        assert_eq!(names(&app), "1.jpg 2.jpg 3.jpg 10.jpg");
        clean_up(&dir);
    }

    fn key(key: Key, modifiers: Modifiers) -> Vec<Event> {
        vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]
    }

    fn library(name: &str, files: &[&str], ctx: &Context) -> (PathBuf, App) {
        let dir = std::env::temp_dir().join(format!("viewer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plain = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/plain.jpg");
        for file in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::copy(&plain, path).unwrap();
        }
        let mut app = App::new(ctx, dir.clone(), None, 160.0);
        while app.scan.is_some() {
            step(&mut app, ctx, 0.0, vec![]);
        }
        (dir, app)
    }

    #[test]
    fn searches_names_and_folders() {
        let ctx = Context::default();
        let (dir, mut app) = library("search", &["море.jpg", "2019 Крым/IMG_1.jpg", "2019 Крым/IMG_2.jpg", "2020 Дом/IMG_1.jpg", "2020 Дом/Крыша.jpg"], &ctx);
        let names = |app: &App| app.list().iter().map(|&(f, p)| file_name(&app.folders[f].photos[p].path)).collect::<Vec<_>>().join(" ");
        let panel = || egui::containers::panel::PanelState::load(&ctx, Id::new("library")).unwrap().rect.width();
        let width = panel();
        app.selected = 0;
        step(&mut app, &ctx, 1.0, key(Key::F, Modifiers::COMMAND));
        step(&mut app, &ctx, 1.1, vec![]);
        step(&mut app, &ctx, 1.2, vec![Event::Text("КРЫ".into())]);
        assert_eq!((app.query.as_str(), names(&app).as_str()), ("КРЫ", "IMG_1.jpg IMG_2.jpg Крыша.jpg"));
        step(&mut app, &ctx, 1.25, vec![]);
        assert_eq!(panel(), width, "поиск раздвинул панель");
        step(&mut app, &ctx, 1.3, key(Key::Delete, Modifiers::NONE));
        step(&mut app, &ctx, 1.4, vec![Event::Text(" ".into()), Event::Text("img_2".into())]);
        assert!(app.asking.is_none() && !app.folders.iter().flat_map(|f| &f.photos).any(|p| p.starred));
        assert_eq!(names(&app), "IMG_2.jpg");
        step(&mut app, &ctx, 1.5, key(Key::Enter, Modifiers::NONE));
        assert!(!app.viewing);
        step(&mut app, &ctx, 1.6, vec![]);
        step(&mut app, &ctx, 1.7, key(Key::Enter, Modifiers::NONE));
        assert!(app.viewing);
        step(&mut app, &ctx, 1.8, key(Key::F, Modifiers::COMMAND));
        step(&mut app, &ctx, 1.9, vec![]);
        step(&mut app, &ctx, 2.0, key(Key::Escape, Modifiers::NONE));
        assert_eq!((app.query.as_str(), names(&app).as_str(), app.viewing), ("", "море.jpg", false));
        app.query = "нет такого".into();
        step(&mut app, &ctx, 2.1, vec![]);
        assert_eq!(names(&app), "");
        app.query = "img".into();
        app.selected = 2;
        let first = app.folders[1].photos[0].path.clone();
        app.show_copy(&first, dir.join("2019 Крым/IMG_1 (починено).jpg"), false, false);
        assert_eq!((names(&app).as_str(), app.selected), ("IMG_1.jpg IMG_1 (починено).jpg IMG_2.jpg IMG_1.jpg", 3));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn photos_melt_into_each_other() {
        let ctx = Context::default();
        let (dir, mut app) = library("melt", &["1.jpg", "2.jpg", "3.jpg"], &ctx);
        app.view(true);
        let settle = |app: &mut App, time: f64| {
            for _ in 0..500 {
                step(app, &ctx, time, vec![]);
                let here = app.selected_path();
                if app.shown.as_ref().map(|s| &s.path) == here.as_ref() {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("фото не загрузилось");
        };
        settle(&mut app, 1.0);
        assert!(app.fade.is_none(), "первое фото появляется сразу");
        step(&mut app, &ctx, 2.0, key(Key::ArrowRight, Modifiers::NONE));
        settle(&mut app, 2.0);
        assert_eq!(file_name(&app.fade.as_ref().unwrap().0.path), "1.jpg");
        step(&mut app, &ctx, 2.05, key(Key::ArrowRight, Modifiers::NONE));
        settle(&mut app, 2.05);
        assert!(app.fade.is_none());
        step(&mut app, &ctx, 3.0, key(Key::ArrowLeft, Modifiers::NONE));
        settle(&mut app, 3.0);
        assert!(app.fade.is_some());
        step(&mut app, &ctx, 3.2, vec![]);
        assert!(app.fade.is_none(), "переход закончился");
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn slideshow() {
        let ctx = Context::default();
        let (dir, mut app) = library("show", &["1.jpg", "2.jpg", "3.jpg"], &ctx);
        app.selected = 1;
        step(&mut app, &ctx, 1.0, key(Key::Num4, Modifiers::COMMAND));
        assert!(app.show.is_some() && app.viewing);
        let wait = |app: &mut App, time: f64| {
            for _ in 0..500 {
                step(app, &ctx, time, vec![]);
                if app.show.as_ref().unwrap().since.is_some() {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("кадр не загрузился");
        };
        wait(&mut app, 100.0);
        step(&mut app, &ctx, 103.9, vec![]);
        assert_eq!(app.selected, 1);
        step(&mut app, &ctx, 104.1, vec![]);
        assert_eq!(app.selected, 2);
        wait(&mut app, 200.0);
        step(&mut app, &ctx, 204.1, vec![]);
        assert_eq!(app.selected, 0, "после последнего идёт первое");
        wait(&mut app, 300.0);
        step(&mut app, &ctx, 300.1, key(Key::Space, Modifiers::NONE));
        step(&mut app, &ctx, 400.0, vec![]);
        assert_eq!(app.selected, 0, "пауза не держит кадр");
        step(&mut app, &ctx, 400.1, key(Key::ArrowLeft, Modifiers::NONE));
        assert_eq!(app.selected, 2);
        step(&mut app, &ctx, 400.2, key(Key::Escape, Modifiers::NONE));
        assert!(app.show.is_none() && !app.viewing);
        assert_eq!(app.selected, 2);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn timeline_by_months() {
        let ctx = Context::default();
        let (dir, app) = library("lane", &["а/1.jpg", "а/2.jpg", "а/3.jpg", "б/4.jpg", "б/5.jpg"], &ctx);
        drop(app);
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let dated = std::fs::read(data.join("dated.jpg")).unwrap();
        let at = dated.windows(4).position(|w| w == b"2019").unwrap();
        for (name, month) in [("а/1.jpg", "2015:03"), ("а/2.jpg", "2020:01"), ("а/3.jpg", "2015:04"), ("б/4.jpg", "2015:03"), ("б/5.jpg", "2020:01")] {
            let mut bytes = dated.clone();
            bytes[at..at + 7].copy_from_slice(month.as_bytes());
            overwrite(&dir.join(name), &bytes);
        }
        let store = dir.join("dates.tsv");
        let open = || {
            let mut app = App::new(&ctx, dir.clone(), None, 160.0);
            app.store = Some(store.clone());
            app.known = timeline::load(&store);
            app.show_place(Place::Timeline);
            app
        };
        let settle = |app: &mut App| loop {
            let time = ctx.input(|i| i.time) + 0.6;
            step(app, &ctx, time, vec![]);
            if app.scan.is_none() && app.dates.is_none() && !app.stale {
                return;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        let names = |app: &App| app.list().iter().map(|&(f, p)| file_name(&app.folders[f].photos[p].path)[..1].to_owned()).collect::<String>();
        let months = |app: &App| app.months.iter().map(|m| format!("{} {}", m.0, m.1)).collect::<Vec<_>>().join(", ");
        let mut app = open();
        settle(&mut app);
        assert_eq!((names(&app).as_str(), months(&app).as_str()), ("25314", "0 2020:01, 2 2015:04, 3 2015:03"));
        app.show_place(Place::Folder(0));
        press(&mut app, &ctx, 50.0, "Лента по датам");
        assert!(app.on_timeline());
        press(&mut app, &ctx, 51.0, "Сведения о снимке");
        assert!(app.details_open);
        press(&mut app, &ctx, 52.0, "Закрыть сведения");
        assert!(!app.details_open);
        app.selected = 2;
        app.set_order(Order::OldFirst);
        assert_eq!((names(&app).as_str(), app.selected), ("14325", 2));
        app.set_order(Order::Name);
        app.forget(&HashSet::from([dir.join("а").join("1.jpg")]));
        settle(&mut app);
        assert_eq!((names(&app).as_str(), app.selected), ("2534", 2));
        app.query = "5.jpg".into();
        assert_eq!(names(&app), "5");
        app.query.clear();
        assert_eq!(names(&app), "2534");
        app.save_dates();
        let mut app = open();
        while app.scan.is_some() {
            app.receive_folders();
        }
        let unread = |app: &App| app.folders.iter().flat_map(|f| &f.photos).filter(|p| p.date.is_none()).map(|p| p.key.clone()).collect::<String>();
        assert_eq!(unread(&app), "1.jpg", "его убрали из списка до записи");
        overwrite(&dir.join("б/4.jpg"), &[&dated[..], b" "].concat());
        let mut app = open();
        while app.scan.is_some() {
            app.receive_folders();
        }
        assert_eq!(unread(&app), "1.jpg4.jpg");
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn settings_language_and_simple_mode() {
        let ctx = Context::default();
        let (dir, mut app) = library("settings", &["1.jpg"], &ctx);
        let cyrillic = |l: &[String]| l.iter().filter(|l| l.chars().any(|c| ('а'..='я').contains(&c.to_lowercase().next().unwrap()))).cloned().collect::<Vec<_>>();
        press(&mut app, &ctx, 1.0, "Настройки");
        step(&mut app, &ctx, 1.3, vec![]);
        press(&mut app, &ctx, 1.5, "English");
        press(&mut app, &ctx, 2.0, "Done");
        assert!(!app.settings);
        assert_eq!(cyrillic(&labels(&mut app, &ctx, 2.5)), Vec::<String>::new());
        app.selected = 0;
        press(&mut app, &ctx, 3.0, "Draw");
        let open = |app: &mut App, name: &str| {
            for _ in 0..500 {
                let found = labels(app, &ctx, 4.0);
                if found.iter().any(|l| l == name) {
                    return found;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("нет: {name}")
        };
        let simple = open(&mut app, "Canvas");
        assert_eq!(cyrillic(&simple), Vec::<String>::new());
        assert!(!simple.iter().any(|l| l == "Layers"));
        step(&mut app, &ctx, 4.1, key(Key::F7, Modifiers::NONE));
        assert!(!labels(&mut app, &ctx, 4.2).iter().any(|l| l == "New layer"));
        app.pen.advanced = true;
        let all = labels(&mut app, &ctx, 4.3);
        assert!(all.iter().any(|l| l == "Layers") && all.iter().any(|l| l == "New layer") && cyrillic(&all).is_empty(), "{all:?}");
        lang::set(0);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn duplicates_side_by_side() {
        let ctx = Context::default();
        let (dir, mut app) = library("twins", &["a/1.jpg", "b/2.png", "b/3.jpg", "b/4.jpg", "b/5.jpg"], &ctx);
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/photo.jpg");
        let bytes = std::fs::read(&photo).unwrap();
        let mut other = image::full(&photo, 0, None).unwrap();
        other.pixels.reverse();
        let other = image::encode(&other, true, &photo).unwrap();
        overwrite(&dir.join("a/1.jpg"), &bytes);
        overwrite(&dir.join("b/2.png"), &image::encode(&image::full(&photo, 0, None).unwrap(), false, &photo).unwrap());
        overwrite(&dir.join("b/3.jpg"), &other);
        overwrite(&dir.join("b/4.jpg"), &other);
        press(&mut app, &ctx, 1.0, "Дубликаты");
        let wait = |app: &mut App, time: f64| {
            for _ in 0..1500 {
                step(app, &ctx, time, vec![]);
                if !app.twins_pending() {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("поиск не кончился");
        };
        wait(&mut app, 2.0);
        let names = |app: &App| app.list().iter().map(|&at| file_name(&app.path(at))).collect::<Vec<_>>().join(" ");
        assert_eq!((names(&app).as_str(), &app.months[..]), ("3.jpg 4.jpg 2.png 1.jpg", &[(0, "=".to_owned()), (2, "~".to_owned())][..]));
        assert!(labels(&mut app, &ctx, 2.5).iter().any(|l| l == "Выбрать лишние копии"));
        press(&mut app, &ctx, 3.0, "Выбрать лишние копии");
        assert_eq!(app.selected_path(), Some(dir.join("b/4.jpg")));
        app.toggle_star(&[app.list()[1]]);
        press(&mut app, &ctx, 4.0, "Выбрать лишние копии");
        assert_eq!(app.selected_path(), Some(dir.join("b/3.jpg")));
        let mut longer = other.clone();
        longer.push(0);
        overwrite(&dir.join("b/3.jpg"), &longer);
        press(&mut app, &ctx, 5.0, "Выбрать лишние копии");
        assert_eq!(app.error.as_deref(), Some("Файлы изменились, нажмите F5"));
        app.forget(&HashSet::from([dir.join("b/3.jpg")]));
        assert_eq!(names(&app), "2.png 1.jpg");
        step(&mut app, &ctx, 6.0, key(Key::F5, Modifiers::NONE));
        wait(&mut app, 7.0);
        assert_eq!((names(&app).as_str(), app.months.iter().filter(|m| m.1 == "=").count()), ("2.png 1.jpg 3.jpg 4.jpg", 0));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn notices_changes() {
        let ctx = Context::default();
        let (dir, mut app) = library("watch", &["a/2.jpg", "a/4.jpg", "c/1.jpg"], &ctx);
        app.watching = true;
        app.watch(&ctx);
        thread::sleep(std::time::Duration::from_millis(300));
        app.selected = 1;
        let shown = |app: &App| app.folders.iter().map(|f| {
            let photos = f.photos.iter().map(|p| format!("{}{}", file_name(&p.path), if p.starred { "*" } else { "" }));
            format!("{}: {}", file_name(&f.path), photos.collect::<Vec<_>>().join(" "))
        }).collect::<Vec<_>>().join(", ");
        let wait = |app: &mut App, want: &str| {
            for _ in 0..1000 {
                step(app, &ctx, 1.0, vec![]);
                if shown(app) == want {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("ждали «{want}», есть «{}»", shown(app));
        };
        let plain = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/plain.jpg");
        std::fs::copy(&plain, dir.join("a/3.jpg")).unwrap();
        wait(&mut app, "a: 2.jpg 3.jpg 4.jpg, c: 1.jpg");
        assert_eq!(app.selected_path(), Some(dir.join("a/4.jpg")));
        let writing = std::fs::File::create(dir.join("a/1.jpg")).unwrap();
        std::fs::copy(&plain, dir.join("a/5.jpg")).unwrap();
        wait(&mut app, "a: 2.jpg 3.jpg 4.jpg 5.jpg, c: 1.jpg");
        drop(writing);
        wait(&mut app, "a: 1.jpg 2.jpg 3.jpg 4.jpg 5.jpg, c: 1.jpg");
        let outside = dir.with_extension("outside");
        std::fs::create_dir_all(outside.join("in")).unwrap();
        std::fs::copy(&plain, outside.join("in/7.jpg")).unwrap();
        std::fs::rename(&outside, dir.join("b")).unwrap();
        std::fs::write(dir.join("c/.picasa.ini"), "[1.jpg]\r\nstar=yes\r\n").unwrap();
        wait(&mut app, "a: 1.jpg 2.jpg 3.jpg 4.jpg 5.jpg, in: 7.jpg, c: 1.jpg*");
        let four = dir.join("a/4.jpg");
        app.damage.insert(four.clone(), true);
        overwrite(&four, &std::fs::read(plain.with_file_name("photo.jpg")).unwrap());
        for _ in 0..1000 {
            step(&mut app, &ctx, 1.0, vec![]);
            if app.damage.get(&four) != Some(&true) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.damage.get(&four) != Some(&true) && app.selected_path() == Some(four.clone()));
        let done = (0..100).any(|_| std::fs::remove_file(&four).is_ok() || { thread::sleep(std::time::Duration::from_millis(50)); false });
        assert!(done);
        std::fs::rename(dir.join("b"), dir.join("d")).unwrap();
        wait(&mut app, "a: 1.jpg 2.jpg 3.jpg 5.jpg, c: 1.jpg*, in: 7.jpg");
        assert_eq!((app.selected_path(), app.place == Place::Folder(0)), (Some(dir.join("a/5.jpg")), true));
        assert!(app.folders[2].path == dir.join("d/in") && app.error.is_none());
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn group_of_photos() {
        let ctx = Context::default();
        let (dir, mut app) = library("group", &["a/1.jpg", "a/2.jpg", "a/3.jpg", "a/4.jpg", "a/5.jpg", "b/1.jpg"], &ctx);
        let names = |app: &App| app.targets(&app.list()).iter().map(|&at| file_name(&app.path(at))).collect::<Vec<_>>().join(" ");
        step(&mut app, &ctx, 0.5, vec![]);
        step(&mut app, &ctx, 0.6, vec![]);
        for (i, (press, keys, want)) in [
            (Key::ArrowRight, Modifiers::SHIFT, "1.jpg 2.jpg"),
            (Key::ArrowRight, Modifiers::SHIFT, "1.jpg 2.jpg 3.jpg"),
            (Key::ArrowLeft, Modifiers::SHIFT, "1.jpg 2.jpg"),
            (Key::ArrowLeft, Modifiers::SHIFT, "1.jpg"),
            (Key::A, Modifiers::COMMAND, "1.jpg 2.jpg 3.jpg 4.jpg 5.jpg"),
            (Key::Escape, Modifiers::NONE, "1.jpg"),
        ].into_iter().enumerate() {
            step(&mut app, &ctx, 1.0 + i as f64, key(press, keys));
            assert_eq!(names(&app), want, "шаг {i}");
        }
        assert!(app.picked.is_empty());
        let at = |i: usize| pos2(360.0 + i as f32 * 160.0, 90.0);
        let mouse = |app: &mut App, time: f64, pos: Pos2, pressed: bool, modifiers: Modifiers| {
            step(app, &ctx, time, vec![Event::PointerMoved(pos)]);
            step(app, &ctx, time + 0.02, vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers }]);
        };
        let mut time = 10.0;
        for (i, keys, want) in [(1, Modifiers::NONE, "2.jpg"), (3, Modifiers::COMMAND, "2.jpg 4.jpg"), (1, Modifiers::COMMAND, "4.jpg"), (1, Modifiers::SHIFT, "2.jpg 3.jpg 4.jpg"), (4, Modifiers::NONE, "5.jpg")] {
            mouse(&mut app, time, at(i), true, keys);
            mouse(&mut app, time + 0.05, at(i), false, keys);
            assert_eq!(names(&app), want);
            time += 1.0;
        }
        mouse(&mut app, 20.0, at(0), true, Modifiers::NONE);
        step(&mut app, &ctx, 20.1, vec![Event::PointerMoved(at(1))]);
        mouse(&mut app, 20.2, at(2), false, Modifiers::NONE);
        assert_eq!((names(&app).as_str(), app.viewing), ("1.jpg 2.jpg 3.jpg", false));

        step(&mut app, &ctx, 21.0, key(Key::R, Modifiers::COMMAND));
        step(&mut app, &ctx, 21.1, key(Key::Space, Modifiers::NONE));
        assert_eq!(app.folders[0].photos.iter().map(|p| (p.turns, p.starred)).collect::<Vec<_>>(), [(1, true), (1, true), (1, true), (0, false), (0, false)]);
        press(&mut app, &ctx, 22.0, "Отметить звёздочкой");
        press(&mut app, &ctx, 23.0, "Повернуть вправо");
        assert!(app.folders[0].photos[..3].iter().all(|p| p.turns == 2 && !p.starred), "{:?}", app.error);

        let wait = |app: &mut App, time: f64| {
            for _ in 0..1000 {
                step(app, &ctx, time, vec![]);
                if app.transfer.is_none() {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("перенос не кончился");
        };
        let paths = |app: &App| app.targets(&app.list()).iter().map(|&at| app.path(at)).collect::<Vec<_>>();
        let group = paths(&app);
        app.start_transfer(group, true, dir.join("b"), &ctx);
        wait(&mut app, 24.0);
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("Перемещено фото: 3, папка «b»")));
        assert_eq!((app.folders[0].photos.len(), app.folders[1].photos.len(), names(&app).as_str()), (2, 4, "4.jpg"));
        assert!(app.folders[1].photos.iter().filter(|p| p.turns == 2).count() == 3 && app.folders[1].photos.iter().all(|p| p.path.exists()));

        std::fs::create_dir(dir.join("a").join("new")).unwrap();
        app.place = Place::Folder(1);
        app.selected = 0;
        let one = paths(&app);
        app.start_transfer(one.clone(), false, dir.join("a").join("new"), &ctx);
        wait(&mut app, 25.0);
        assert_eq!((app.error.as_deref(), app.folders.len(), paths(&app)), (None, 3, one));
        assert_eq!((file_name(&app.folders[1].path).as_str(), app.folders[1].photos.len()), ("new", 1));
        let shown = |app: &App| app.folders.iter().map(|f| (f.path.clone(), f.photos.iter().map(|p| (p.path.clone(), p.turns, p.starred)).collect::<Vec<_>>())).collect::<Vec<_>>();
        let before = shown(&app);
        app.rescan(&ctx);
        while app.scan.is_some() {
            step(&mut app, &ctx, 26.0, vec![]);
        }
        assert_eq!(shown(&app), before);

        app.show_place(Place::Folder(2));
        step(&mut app, &ctx, 27.0, key(Key::A, Modifiers::COMMAND));
        step(&mut app, &ctx, 27.1, key(Key::Delete, Modifiers::NONE));
        let asked = app.asking.take().unwrap();
        assert_eq!(asked.len(), 4);
        std::fs::remove_file(&asked[0]).unwrap();
        app.deleted.0.send((asked, Err("занят".into()))).unwrap();
        step(&mut app, &ctx, 28.0, vec![]);
        assert_eq!((app.error.as_deref(), app.folders[2].photos.len()), (Some("В корзине фото: 1 из 4. занят"), 3));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn edits_and_saves_copy() {
        let ctx = Context::default();
        let (dir, mut app) = library("edit", &["1.png"], &ctx);
        let photo = ColorImage::filled([300, 200], Color32::from_rgb(90, 120, 60));
        let path = dir.join("1.png");
        overwrite(&path, &image::encode(&photo, false, &path).unwrap());
        app.images.cache.clear();
        let original = std::fs::read(&path).unwrap();
        step(&mut app, &ctx, 1.0, key(Key::E, Modifiers::NONE));
        let wait = |app: &mut App, time: f64, done: &dyn Fn(&App, &[String]) -> bool| {
            for _ in 0..500 {
                let found = labels(app, &ctx, time);
                if done(app, &found) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("не дождались: {:?}", app.error);
        };
        wait(&mut app, 1.5, &|_, l| l.iter().any(|l| l == "Рамка обрезки"));
        press(&mut app, &ctx, 2.0, "1:1");
        step(&mut app, &ctx, 2.5, key(Key::Z, Modifiers::COMMAND));
        step(&mut app, &ctx, 2.6, key(Key::Escape, Modifiers::NONE));
        assert!(app.edit.is_none(), "без правки выходит сразу");
        press(&mut app, &ctx, 3.0, "Править");
        wait(&mut app, 3.5, &|_, l| l.iter().any(|l| l == "Рамка обрезки"));
        press(&mut app, &ctx, 4.0, "1:1");
        step(&mut app, &ctx, 4.5, key(Key::Escape, Modifiers::NONE));
        step(&mut app, &ctx, 4.6, vec![]);
        press(&mut app, &ctx, 5.0, "Править дальше");
        press(&mut app, &ctx, 6.0, "Сохранить");
        step(&mut app, &ctx, 6.3, vec![]);
        press(&mut app, &ctx, 6.5, "Отдельной копией");
        wait(&mut app, 7.0, &|app, _| app.edit.is_none());
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("Сохранено: 1 (правка).png")));
        let saved = image::full(&app.selected_path().unwrap(), 0, None).unwrap();
        assert!(saved.size == [200, 200] && saved.pixels[0] == photo.pixels[0] && std::fs::read(&path).unwrap() == original);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn draws_and_saves_copy() {
        let ctx = Context::default();
        let (dir, mut app) = library("draw", &["1.png"], &ctx);
        let photo = ColorImage::filled([300, 200], Color32::from_rgb(90, 120, 60));
        let path = dir.join("1.png");
        overwrite(&path, &image::encode(&photo, false, &path).unwrap());
        app.images.cache.clear();
        let original = std::fs::read(&path).unwrap();
        press(&mut app, &ctx, 1.0, "Рисовать");
        for _ in 0..500 {
            step(&mut app, &ctx, 1.2, vec![]);
            if app.images.cache.contains_key(&(path.clone(), Size::Screen)) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        step(&mut app, &ctx, 1.3, vec![]);
        step(&mut app, &ctx, 1.4, vec![]);
        let middle = {
            ctx.enable_accesskit();
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0)));
            let out = ctx.run(RawInput { screen_rect, time: Some(1.5), max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let b = nodes.iter().find(|n| n.1.label() == Some("Холст")).expect("холст не открылся").1.bounds().unwrap();
            pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0)
        };
        let drag = |app: &mut App, time: f64, from: Vec2, to: Vec2| {
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            step(app, &ctx, time, vec![Event::PointerMoved(middle + from)]);
            step(app, &ctx, time + 0.02, vec![button(middle + from, true)]);
            step(app, &ctx, time + 0.04, vec![Event::PointerMoved(middle + to)]);
            step(app, &ctx, time + 0.06, vec![button(middle + to, false)]);
        };
        press(&mut app, &ctx, 2.0, "Кисть");
        for i in 0..7 {
            step(&mut app, &ctx, 2.07 + i as f64 * 0.01, key(Key::CloseBracket, Modifiers::NONE));
        }
        press(&mut app, &ctx, 2.2, "Чёрный");
        drag(&mut app, 3.0, vec2(-100.0, -50.0), vec2(100.0, -50.0));
        press(&mut app, &ctx, 4.0, "Прямоугольник");
        press(&mut app, &ctx, 4.2, "Белый");
        drag(&mut app, 5.0, vec2(-60.0, 10.0), vec2(60.0, 60.0));
        drag(&mut app, 5.5, vec2(-140.0, -90.0), vec2(140.0, 90.0));
        step(&mut app, &ctx, 6.0, key(Key::Z, Modifiers::COMMAND));
        press(&mut app, &ctx, 7.0, "Текст");
        drag(&mut app, 7.2, vec2(-20.0, 35.0), vec2(-20.0, 35.0));
        step(&mut app, &ctx, 7.4, vec![Event::Text("лишнее".into())]);
        step(&mut app, &ctx, 7.5, key(Key::Escape, Modifiers::NONE));
        assert!(app.sketch.is_some(), "Esc в надписи не выходит из рисования");
        drag(&mut app, 8.2, vec2(-20.0, 35.0), vec2(-20.0, 35.0));
        step(&mut app, &ctx, 8.4, [key(Key::B, Modifiers::NONE), vec![Event::Text("ЖЖ".into())]].concat());
        drag(&mut app, 8.6, vec2(130.0, 80.0), vec2(130.0, 80.0));
        step(&mut app, &ctx, 9.0, key(Key::Escape, Modifiers::NONE));
        step(&mut app, &ctx, 9.1, vec![]);
        press(&mut app, &ctx, 9.3, "Рисовать дальше");
        assert!(app.sketch.is_some());
        press(&mut app, &ctx, 10.0, "Сохранить");
        step(&mut app, &ctx, 10.2, vec![]);
        press(&mut app, &ctx, 10.4, "Отдельной копией");
        for _ in 0..500 {
            step(&mut app, &ctx, 11.0, vec![]);
            if app.sketch.is_none() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("Сохранено: 1 (рисунок).png")));
        assert_eq!(file_name(&app.selected_path().unwrap()), "1 (рисунок).png");
        let saved = image::full(&dir.join("1 (рисунок).png"), 0, None).unwrap();
        let at = |x: i32, y: i32| saved[((150 + x) as usize, (100 + y) as usize)];
        assert_eq!((at(0, -50), at(-60, 35), at(0, 10)), (Color32::BLACK, Color32::WHITE, Color32::WHITE));
        assert_eq!((at(0, -30), at(140, 0)), (photo.pixels[0], photo.pixels[0]), "отменённая рамка не сохранилась");
        let ink = (-20..40).flat_map(|x| (20..50).map(move |y| (x, y))).filter(|&(x, y)| at(x, y) == Color32::WHITE).count();
        assert!(ink > 20, "надписи нет: {ink}");
        assert_eq!(std::fs::read(&path).unwrap(), original, "оригинал изменён");
        app.toggle_star(&[(0, 0)]);
        app.rotate(&[(0, 0)], 1);
        app.show_replaced(&path, path.clone());
        assert_eq!((app.folders[0].photos[0].turns, app.folders[0].photos[0].starred), (0, true));
        let ini = std::fs::read_to_string(dir.join(".picasa.ini")).unwrap();
        assert!(ini.contains("star=yes") && !ini.contains("rotate(1)"), "{ini}");
        app.start_sketch((0, 0));
        step(&mut app, &ctx, 12.0, vec![]);
        step(&mut app, &ctx, 12.1, key(Key::Escape, Modifiers::NONE));
        assert!(app.sketch.is_none() && app.viewing);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn repairs_folder() {
        let dir = std::env::temp_dir().join(format!("viewer-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let good = std::fs::read(data.join("photo.jpg")).unwrap();
        let cut = &good[..good.len() / 2];
        for (name, bytes) in [("1.jpg", &good[..]), ("2.jpg", cut), ("3.jpg", b"empty"), ("4.jpg", cut), ("5.jpg", &good)] {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        std::fs::copy(data.join("p3.png"), dir.join("6.jpg")).unwrap();
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        while app.scan.is_some() {
            step(&mut app, &ctx, 0.0, vec![]);
        }
        let checked = |app: &mut App, i: usize| {
            app.selected = i;
            while !app.damage.contains_key(&app.selected_path().unwrap()) {
                step(app, &ctx, 0.0, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        checked(&mut app, 4);
        assert!(!labels(&mut app, &ctx, 0.1).iter().any(|l| l.starts_with("Починить")));
        checked(&mut app, 1);
        assert!(labels(&mut app, &ctx, 0.2).iter().any(|l| l == "Починить"));
        app.selected = 4;
        let run = |app: &mut App, time: f64| {
            step(app, &ctx, time, vec![]);
            step(app, &ctx, time + 0.1, vec![]);
            press(app, &ctx, time + 0.2, "Починить папку");
            assert!(app.repair.as_ref().is_some_and(|r| r.whole), "кнопка не нажалась");
            while app.repair.is_some() {
                step(app, &ctx, time + 0.5, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
            app.info.clone().unwrap()
        };
        assert_eq!(run(&mut app, 1.0), "Проверено JPEG: 6, исправлено: 2, не удалось: 1");
        assert!(app.report.starts_with("3.jpg: "), "{}", app.report);
        let names: Vec<_> = app.folders[0].photos.iter().map(|p| file_name(&p.path)).collect();
        assert_eq!(names, ["1.jpg", "2.jpg", "2 (починено).jpg", "3.jpg", "4.jpg", "4 (починено).jpg", "5.jpg", "6.jpg"]);
        assert_eq!(names[app.selected], "5.jpg", "выбор съехал");
        assert_eq!(run(&mut app, 3.0), "Проверено JPEG: 6, исправлено: 0, не удалось: 1");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 8);
        assert_eq!(std::fs::read(dir.join("2.jpg")).unwrap(), cut, "оригинал изменён");
        clean_up(&dir);
    }

    #[test]
    fn full_size_on_zoom() {
        let dir = std::env::temp_dir().join(format!("viewer-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.bmp");
        let mut bmp = b"BM".to_vec();
        for v in [54 + 1_080_000u32, 0, 54, 40, 6000, 60, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
            bmp.extend(v.to_le_bytes());
        }
        bmp.resize(54 + 1_080_000, 90);
        std::fs::write(&path, bmp).unwrap();
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), Some(path.clone()), 160.0);
        let width = |app: &App, size| {
            app.images.cache.get(&(path.clone(), size)).map(|c| c.texture.as_ref().unwrap().texture.size()[0])
        };
        let wait = |app: &mut App, time: f64, size| {
            for _ in 0..500 {
                step(app, &ctx, time, vec![]);
                if let Some(width) = width(app, size) {
                    return width;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("не дождались загрузки");
        };
        assert_eq!(wait(&mut app, 0.0, Size::Screen), 4096);
        assert_eq!(width(&app, Size::Original), None, "без увеличения полный размер не нужен");
        click(&mut app, &ctx, 1.0, pos2(600.0, 300.0));
        click(&mut app, &ctx, 1.15, pos2(600.0, 300.0));
        let shown = app.shown.as_ref().unwrap().rect.width();
        assert!((shown - 6000.0).abs() < 1.0, "точка снимка на точку экрана: {shown}");
        assert_eq!(wait(&mut app, 2.0, Size::Original), 6000);
        click(&mut app, &ctx, 3.0, pos2(600.0, 300.0));
        click(&mut app, &ctx, 3.15, pos2(600.0, 300.0));
        for i in 0..3 {
            step(&mut app, &ctx, 4.0 + i as f64, vec![]);
        }
        assert_eq!(width(&app, Size::Original), None);
        clean_up(&dir);
    }

    #[test]
    fn mouse() {
        let dir = std::env::temp_dir().join(format!("viewer-mouse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..3 {
            let mut bmp = b"BM".to_vec();
            for v in [54 + 5_760_000u32, 0, 54, 40, 1600, 1200, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
                bmp.extend(v.to_le_bytes());
            }
            bmp.resize(54 + 5_760_000, 90);
            std::fs::write(dir.join(format!("{i}.bmp")), bmp).unwrap();
        }
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        let wait = |app: &mut App, time: f64, ready: &dyn Fn(&App) -> bool| {
            for _ in 0..500 {
                step(app, &ctx, time, vec![]);
                if ready(app) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("не дождались загрузки");
        };
        wait(&mut app, 0.0, &|a| a.scan.is_none() && !a.folders.is_empty());
        step(&mut app, &ctx, 0.5, vec![]);

        let second = pos2(490.0, 90.0);
        click(&mut app, &ctx, 1.0, second);
        assert_eq!((app.selected, app.viewing), (1, false));
        click(&mut app, &ctx, 1.15, second);
        assert!(app.viewing, "двойной щелчок не открыл фото");

        let path = dir.join("1.bmp");
        wait(&mut app, 2.0, &|a| a.images.cache.contains_key(&(path.clone(), Size::Screen)));
        let middle = pos2(600.0, 300.0);
        for (time, zoomed) in [(3.0, true), (5.0, false)] {
            click(&mut app, &ctx, time, middle);
            click(&mut app, &ctx, time + 0.15, middle);
            assert_eq!(app.zoom > 1.0, zoomed);
        }
        let wheel = Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, 2.0), modifiers: Modifiers::NONE };
        step(&mut app, &ctx, 7.0, vec![wheel]);
        for i in 1..20 {
            step(&mut app, &ctx, 7.0 + i as f64 * 0.02, vec![]);
        }
        assert!(app.zoom > 1.05, "колесо не приближает: {}", app.zoom);

        let (left, right) = ("Повернуть влево", "Повернуть вправо");
        for (i, (button, turns)) in [(right, 1), (left, 0), (left, 3), (left, 2), (right, 3)].into_iter().enumerate() {
            press(&mut app, &ctx, 9.0 + i as f64 * 0.15, button);
            assert_eq!(app.folders[0].photos[1].turns, turns, "нажатие {i}");
        }
        for (modifiers, turns) in [(Modifiers::COMMAND, 0), (Modifiers::COMMAND | Modifiers::SHIFT, 3)] {
            let event = Event::Key { key: Key::R, physical_key: None, pressed: true, repeat: false, modifiers };
            let input = RawInput { time: Some(11.0), events: vec![event], modifiers, ..Default::default() };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
            assert_eq!(app.folders[0].photos[1].turns, turns);
        }
        let ini = std::fs::read_to_string(dir.join(".picasa.ini")).unwrap();
        assert!(ini.contains("[1.bmp]\r\nrotate=rotate(3)\r\n"), "{ini}");
        clean_up(&dir);
    }
}
