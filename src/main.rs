#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod albums;
mod compare;
mod cutout;
mod dates;
mod device;
mod edit;
mod files;
mod formats;
mod graph;
mod group;
mod image;
mod lang;
mod look;
mod ora;
mod library;
mod rename;
mod repair;
mod setup;
mod share;
mod shell;
mod sketch;
mod import;
mod map;
mod scans;
mod words;
mod safety;
mod tags;
mod timeline;
mod twins;
mod update;
mod clip;
mod video;
mod watch;

use crate::lang::{tr, tf};
use eframe::egui::{self, *};
use look::{icon, icon_button};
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
use windows::Win32::{Foundation::HWND, UI::WindowsAndMessaging::{IsIconic, IsZoomed}};

const THUMB_SIDE: u32 = 256;
const SCREEN_SIDE: u32 = 4096;
const HEAD: f32 = 48.0;
const SCALE: f32 = 64.0;
const MAX_THUMBS: usize = 1500;
const AHEAD: usize = 200;
const SHADE: Color32 = Color32::from_black_alpha(165);
const THEMES: [&str; 3] = ["Как в Windows", "Тёмная", "Светлая"];

#[derive(Default)]
struct Swipe {
    sum: f32,
    spent: bool,
    last: f64,
}

impl Swipe {
    fn feed(&mut self, dx: f32, now: f64) -> i32 {
        if dx == 0.0 {
            return 0;
        }
        if now - self.last > 0.25 {
            *self = Self::default();
        }
        self.last = now;
        self.sum += dx;
        if self.spent || self.sum.abs() < 80.0 {
            return 0;
        }
        self.spent = true;
        if self.sum < 0.0 { 1 } else { -1 }
    }
}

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
                        Size::Screen if library::is_video(&key.0) => decoder.thumbnail(&key.0, 1280),
                        Size::Screen => decoder.load(&key.0, SCREEN_SIDE.min(limit())),
                        Size::Original => decoder.load(&key.0, limit()),
                    };
                    let mut image = image.ok();
                    if let Some(image) = image.as_mut().filter(|_| formats::own(&key.0)) {
                        formats::sheet(image);
                    }
                    if tx.send((key, screen.clone(), image)).is_err() {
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

struct Draft {
    path: PathBuf,
    text: String,
    inside: String,
}

type Rows = Vec<(&'static str, String)>;

#[derive(Clone, Copy, PartialEq, Hash)]
enum Place {
    Folder(usize),
    Starred,
    Timeline,
    Twins,
    Album(u64),
    Damaged,
    Day,
}

enum Offer {
    Import(import::Source),
    Damaged,
    Player(PathBuf),
    Cloud(PathBuf),
    Hidden(PathBuf),
}

struct App {
    root: PathBuf,
    folders: Vec<Folder>,
    scan: Option<mpsc::Receiver<Folder>>,
    picker: Option<mpsc::Receiver<PathBuf>>,
    bring: Option<(Vec<PathBuf>, bool)>,
    transfer: Option<group::Transfer>,
    undo: Vec<group::Undo>,
    redo: Vec<group::Undo>,
    drag_out: Option<Vec<PathBuf>>,
    rename: Option<rename::Rename>,
    albums: HashMap<String, String>,
    album_dialog: Option<albums::Dialog>,
    date_dialog: Option<dates::Dialog>,
    compare: Option<[PathBuf; 2]>,
    small: Option<Vec<(PathBuf, u8)>>,
    pack: Option<Vec<(PathBuf, u8)>>,
    packing: Option<share::Packing>,
    side: u32,
    printed: (mpsc::Sender<String>, mpsc::Receiver<String>),
    swipe: Swipe,
    theme: usize,
    light: Option<bool>,
    undo_offer: Option<String>,
    offer: Option<(String, Offer)>,
    devices: device::Devices,
    import: Option<import::Dialog>,
    job: Option<safety::Job>,
    backup: Option<PathBuf>,
    backup_pick: bool,
    backup_done: Option<(PathBuf, String)>,
    watching: bool,
    watch: Vec<watch::Watch>,
    picked: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    active: bool,
    said: (Option<String>, f64),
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
    details: Option<(PathBuf, Rows, String, Option<[f64; 2]>)>,
    details_rx: Option<mpsc::Receiver<(PathBuf, Rows, String, Option<[f64; 2]>)>>,
    words: words::Words,
    map: map::Map,
    day: String,
    day_hidden: String,
    update: update::Update,
    player: Option<video::Player>,
    films: video::Films,
    motion: Option<formats::Motion>,
    play_now: bool,
    volume: f32,
    mute: bool,
    caption: Option<Draft>,
    tag: String,
    selected: usize,
    pending: Option<PathBuf>,
    alone: bool,
    reach: library::Reach,
    visiting: bool,
    track: bool,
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
    cutout: Option<cutout::Cutout>,
    scans: Option<scans::Scans>,
    pen: sketch::Pen,
    shown: Option<Shown>,
    fade: Option<(Shown, f64)>,
    interval: f32,
    window: isize,
    settings: bool,
    last_window: Option<String>,
    setup: Option<setup::State>,
}

struct Dates {
    list: (Place, bool),
    rx: mpsc::Receiver<((usize, usize), PathBuf, library::Inside)>,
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
        let visiting = arg.as_ref().is_some_and(|p| p.is_dir());
        let root = match &pending {
            Some(file) => file.parent().map(Path::to_owned),
            None => arg.or_else(|| load("root").map(PathBuf::from)),
        };
        let root = root.filter(|p| p.is_dir()).or_else(image::pictures_dir).unwrap_or_default();
        let tile = load("tile").and_then(|t| t.parse().ok()).unwrap_or(160.0_f32);
        let mut app = Self::new(&cc.egui_ctx, root, pending, tile.clamp(96.0, 256.0));
        app.last_window = load("window");
        app.watching = true;
        app.visiting = visiting;
        app.reach.hidden = load("hidden").iter().flat_map(|t| t.lines()).map(PathBuf::from).collect();
        app.reach.whole = !app.alone && !visiting && load("whole").map_or_else(|| load("root").is_none_or(|r| image::pictures_dir().is_none_or(|p| p == Path::new(&r))), |t| t == "true");
        device::start(&cc.egui_ctx);
        app.backup = load("backup").filter(|t| !t.is_empty()).map(PathBuf::from);
        app.backup_done = load("backup_done").and_then(|t| t.split_once('\t').map(|(date, root)| (PathBuf::from(root), date.to_owned())));
        let _ = std::env::set_current_dir(std::env::temp_dir());
        app.order = load("order").and_then(|t| ORDERS.get(t.parse::<usize>().ok()?)).map_or(Order::Name, |o| o.0);
        app.interval = load("interval").and_then(|t| t.parse().ok()).unwrap_or(4.0_f32).clamp(1.0, 60.0);
        app.theme = load("theme").and_then(|t| t.parse().ok()).filter(|t| *t < THEMES.len()).unwrap_or(0);
        app.side = load("side").and_then(|t| t.parse().ok()).unwrap_or(1600).clamp(256, 8192);
        app.pen.advanced = load("advanced").is_some_and(|t| t == "true");
        lang::set(load("lang").and_then(|t| lang::LANGS.iter().position(|l| l.0 == t)).unwrap_or_else(lang::system));
        app.details_open = load("details").is_some_and(|t| t == "true");
        app.store = eframe::storage_dir("Magnesium").map(|d| d.join("photos.tsv"));
        let _ = app.store.as_ref().map(|s| std::fs::remove_file(s.with_file_name("dates.tsv")));
        if load("words").is_some_and(|t| t == "true") {
            app.switch_words(true);
        }
        library::NO_VIDEO.store(load("video").is_some_and(|t| t == "false"), Relaxed);
        library::NO_CLOUD.store(load("cloud").is_some_and(|t| t == "false"), Relaxed);
        app.map.on = load("map").is_some_and(|t| t == "true");
        app.day_hidden = load("day_hidden").unwrap_or_default();
        app.volume = load("volume").and_then(|t| t.parse().ok()).unwrap_or(0.8_f32).clamp(0.0, 1.0);
        app.films.strip = load("frames").is_none_or(|t| t == "true");
        app.mute = load("mute").is_some_and(|t| t == "true");
        app.update.on = load("updates").and_then(|t| t.parse().ok());
        app.update.day = load("update_day").unwrap_or_default();
        app.known = app.store.as_deref().map(timeline::load).unwrap_or_default();
        if app.reach.whole {
            app.rescan(&cc.egui_ctx);
        } else {
            app.watch(&cc.egui_ctx);
        }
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
            undo: vec![],
            redo: vec![],
            drag_out: None,
            rename: None,
            albums: HashMap::new(),
            album_dialog: None,
            date_dialog: None,
            compare: None,
            small: None,
            pack: None,
            packing: None,
            side: 1600,
            printed: mpsc::channel(),
            swipe: Swipe::default(),
            theme: 1,
            light: None,
            undo_offer: None,
            offer: None,
            devices: Default::default(),
            import: None,
            job: None,
            backup: None,
            backup_pick: false,
            backup_done: None,
            watching: false,
            watch: vec![],
            picked: HashSet::new(),
            anchor: None,
            active: false,
            said: (None, 0.0),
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
            words: Default::default(),
            map: Default::default(),
            day: String::new(),
            day_hidden: String::new(),
            update: update::Update { on: Some(false), ..Default::default() },
            player: None,
            films: video::Films::new(true),
            motion: None,
            play_now: false,
            volume: 0.8,
            mute: false,
            caption: None,
            tag: String::new(),
            selected: 0,
            alone: pending.is_some(),
            reach: Default::default(),
            visiting: false,
            track: false,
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
            last_window: None,
            setup: None,
            deleted: mpsc::channel(),
            order: Order::Name,
            dates: None,
            query: String::new(),
            find: false,
            show: None,
            sketch: None,
            edit: None,
            cutout: None,
            scans: None,
            pen: Default::default(),
            shown: None,
            fade: None,
            interval: 4.0,
            window: 0,
        };
        app.rescan(ctx);
        app
    }

    fn places(&self) -> Vec<PathBuf> {
        let mut all = if self.reach.whole { library::drives() } else { vec![] };
        if !all.iter().any(|d| self.root.starts_with(d)) {
            all.insert(0, self.root.clone());
        }
        all
    }

    fn rescan(&mut self, ctx: &Context) {
        // Раньше обхода: изменения во время него не потеряются.
        self.watch(ctx);
        self.remember();
        self.drop_group();
        self.active = false;
        self.folders.clear();
        (self.timeline, self.months) = (vec![], vec![]);
        self.details = None;
        (self.damage, self.check) = (HashMap::new(), None);
        self.dates = None;
        self.words.halt();
        self.images.cache.clear();
        self.monitor = None;
        if !matches!(self.place, Place::Timeline | Place::Twins | Place::Album(_)) {
            self.place = if self.reach.whole { Place::Timeline } else { Place::Folder(0) };
        }
        self.albums.clear();
        self.forget_twins();
        self.selected = 0;
        self.viewing = false;
        self.error = None;
        self.info = None;
        let (tx, rx) = mpsc::channel();
        self.scan = Some(rx);
        let (mut places, deep, reach, ctx) = (self.places(), !self.alone, self.reach.clone(), ctx.clone());
        if reach.whole {
            places.splice(0..0, [self.root.clone(), library::profile()]);
        }
        thread::spawn(move || {
            for (i, place) in places.iter().enumerate() {
                let inside = places[..i].iter().any(|p| place.starts_with(p));
                let sent = inside || library::scan(place, deep, &reach, &places[..i], &mut |f| {
                    ctx.request_repaint();
                    tx.send(f).is_ok()
                });
                if !sent {
                    break;
                }
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    fn receive_folders(&mut self) {
        let Some(rx) = self.scan.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(mut folder) => {
                    for photo in &mut folder.photos {
                        photo.recall_words(&self.words.seen);
                        photo.index();
                        photo.recall(&self.known);
                    }
                    if self.order != Order::Name && folder.photos.iter().all(|p| p.date.is_some()) {
                        folder.arrange(self.order);
                    }
                    self.stale = true;
                    self.learn_albums(std::mem::take(&mut folder.albums));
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
            None => (0..paths.len()).filter(|&i| !lang::all("починено").any(|mark| file_name(&paths[i]).contains(&format!(" ({mark}")))).collect(),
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
        let turns = self.folders[f].photos[p].turns;
        let turns = if !upright && library::set_turns(&copy, turns).is_ok() { turns } else { 0 };
        if self.folders[f].photos.iter().any(|x| x.path == copy) {
            return;
        }
        let caption = self.folders[f].photos[p].caption.clone().filter(|c| library::set_text(&copy, "caption", c).is_ok());
        let keep = if was { Some(copy.clone()) } else { self.selected_path() };
        let source = &self.folders[f].photos[p];
        let (mut inside, mut own, fixed) = (source.inside.clone(), source.tags.clone(), source.fixed.clone());
        if !is_jpeg(&copy) {
            own = Some(source.tags().to_owned()).filter(|t| !t.is_empty());
            inside = library::Inside { date: inside.date, ..Default::default() };
        }
        let fixed = fixed.filter(|t| library::set_text(&copy, "date", t).is_ok());
        let tags = own.filter(|t| library::set_text(&copy, "keywords", t).is_ok());
        let mut new = library::Photo { path: copy, key: String::new(), starred: false, turns, date: None, stamp: (0, 0), albums: vec![], caption, tags, fixed, words: None, inside };
        new.index();
        self.folders[f].photos.insert(p + 1, new);
        self.restack();
        self.select(keep);
        if was {
            self.view(self.viewing);
        }
    }

    fn list(&self) -> Vec<(usize, usize)> {
        let all = |f: usize| (0..self.folders[f].photos.len()).map(move |p| (f, p));
        let (terms, home) = (library::terms(&self.query), library::profile());
        let mut list: Vec<_> = match self.place {
            _ if !terms.is_empty() => (0..self.folders.len())
                .flat_map(|f| {
                    let folder = &self.folders[f];
                    let place = if self.reach.whole { folder.path.strip_prefix(&home) } else { folder.path.strip_prefix(self.root.parent().unwrap_or(&self.root)) }.unwrap_or(&folder.path);
                    let place = place.to_string_lossy().to_lowercase();
                    let rest: Vec<_> = terms.iter().filter(|t| !place.contains(&t.text)).collect();
                    all(f).filter(move |&(_, p)| rest.iter().all(|t| t.fits(&folder.photos[p])))
                })
                .collect(),
            Place::Folder(f) if f < self.folders.len() => return all(f).collect(),
            Place::Folder(_) => return vec![],
            Place::Timeline | Place::Twins => return self.timeline.clone(),
            Place::Starred => (0..self.folders.len()).flat_map(all).filter(|&(f, p)| self.folders[f].photos[p].starred).collect(),
            Place::Day => return self.this_day(),
            Place::Damaged => (0..self.folders.len()).flat_map(all).filter(|&at| self.is_damaged(at)).collect(),
            Place::Album(id) => (0..self.folders.len()).flat_map(all).filter(|&(f, p)| self.folders[f].photos[p].albums.iter().any(|t| albums::id(t) == id)).collect(),
        };
        if self.order != Order::Name {
            list.sort_by(|a, b| self.order.compare(&self.folders[a.0].photos[a.1], &self.folders[b.0].photos[b.1]));
        }
        list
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
        self.count_day();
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
        let photos = self.folders.iter().flat_map(|f| &f.photos).filter(|p| p.stamp != (0, 0) && p.date.is_some());
        self.known.extend(photos.map(|p| (p.path.clone(), (p.stamp, p.inside.clone()))));
    }

    fn save_dates(&mut self) {
        let Some(store) = self.store.clone().filter(|_| self.unsaved && !self.folders.is_empty()) else { return };
        if self.scan.is_none() {
            let places = self.places();
            self.known.retain(|path, _| !places.iter().any(|root| path.starts_with(root)));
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
        self.active = false;
        self.restack();
        self.query.clear();
        self.selected = 0;
        self.reveal = true;
        self.view(false);
    }

    fn play(&mut self, path: &Path) {
        if let Err(e) = files::open(&path.to_string_lossy()) {
            self.say(Err(tf!("Видео не открылось: {}", e.message())));
        }
    }

    fn view(&mut self, on: bool) {
        if on && !self.viewing && self.show.is_none() {
            self.play_now = self.selected_path().is_some_and(|p| library::is_video(&p));
        }
        self.viewing = on;
        if on {
            self.drop_group();
            self.active = true;
        }
        if !on {
            (self.shown, self.fade) = (None, None);
        }
        self.reveal = true;
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn read_dates(&mut self, ctx: &Context, list: &[(usize, usize)]) {
        let everything = self.searching();
        let shown = (self.place, everything);
        if self.dates.as_ref().is_some_and(|d| d.list == shown) {
            return;
        }
        let library: Vec<_>;
        let list = if everything {
            library = self.folders.iter().enumerate().flat_map(|(f, x)| (0..x.photos.len()).map(move |p| (f, p))).collect();
            &library[..]
        } else { list };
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
                    if tx.send((*at, path.clone(), image::inside(decoder.as_ref(), path))).is_err() {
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
                Ok(((f, p), path, inside)) => {
                    let photos = &mut self.folders[f].photos;
                    let p = if photos.get(p).is_some_and(|x| x.path == path) { Some(p) } else { photos.iter().position(|x| x.path == path) };
                    if let Some(p) = p {
                        photos[p].inside = inside;
                        photos[p].index();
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
            let list = self.list();
            for _ in 0..count {
                self.selected = (self.selected + step) % count;
                if !self.has_video(&[list[self.selected]]) {
                    break;
                }
            }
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
        let path = self.path(list[self.selected]);
        self.load_details(ctx, &path);
        let caption = self.caption_of(list[self.selected]);
        let text = if text.is_empty() { &caption } else { text };
        CentralPanel::default().frame(egui::Frame::NONE.fill(Color32::BLACK)).show(ctx, |ui| {
            self.photo(ui, &list);
            let at = ui.max_rect().center_bottom() - vec2(0.0, 32.0);
            let galley = ui.painter().layout(text.to_owned(), FontId::proportional(16.0), Color32::WHITE, ui.max_rect().width() * 0.8);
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

    fn ask(&mut self, ctx: &Context) {
        let Some(paths) = self.asking.clone() else { return };
        let mut answer = None;
        let modal = Modal::new(Id::new("delete")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(RichText::new(tr("Удалить в корзину?")).size(18.0));
            ui.label(RichText::new(group::named(&paths)).color(look::secondary()));
            ui.add_space(16.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let main = Button::new(RichText::new(tr("В корзину")).color(look::page())).fill(look::ink());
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
        let modal = Modal::new(Id::new("settings")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing.y = 4.0;
            let setting = |ui: &mut Ui, name: &str, about: &str, control: &mut dyn FnMut(&mut Ui)| {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(280.0);
                        if about.is_empty() {
                            ui.add_space(6.0);
                        }
                        ui.label(name);
                        if !about.is_empty() {
                            ui.label(RichText::new(about).small().color(look::secondary()));
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| control(ui));
                });
                ui.add_space(12.0);
            };
            let line = |ui: &mut Ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().rect_filled(rect, 0.0, look::hairline());
            };
            let close = ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Настройки")).font(look::strong(18.0)));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| look::icon_button(ui, icon::CLOSE, tr("Закрыть"), "Esc").clicked()).inner
            });
            ui.add_space(4.0);
            let room = ctx.available_rect().height() - 130.0;
            ScrollArea::vertical().max_height(room).min_scrolled_height(room).show(ui, |ui| {
                setting(ui, tr("Язык"), "", &mut |ui| {
                    if let Some(i) = look::choice(ui, tr("Язык"), lang::now(), lang::LANGS.iter().map(|l| l.1)) {
                        lang::set(i);
                        self.details = None;
                        (self.error, self.info, self.report) = (None, None, String::new());
                    }
                });
                line(ui);
                setting(ui, tr("Тема"), "", &mut |ui| {
                    self.theme = look::choice(ui, tr("Тема"), self.theme, THEMES.iter().map(|t| tr(t))).unwrap_or(self.theme);
                });
                line(ui);
                let mut whole = self.reach.whole;
                setting(ui, tr("Фото со всего компьютера"), tr("Все постоянные диски, кроме Windows, программ и мелких картинок"), &mut |ui| look::switch(ui, &mut whole, tr("Фото со всего компьютера")));
                if whole != self.reach.whole {
                    (self.reach.whole, self.alone, self.visiting) = (whole, false, false);
                    self.rescan(ctx);
                }
                line(ui);
                if !self.reach.hidden.is_empty() {
                    let (mut all, mut one) = (false, None);
                    setting(ui, &tf!("Скрыто папок: {}", self.reach.hidden.len()), tr("Щелчок по папке вернёт её в список"), &mut |ui| all = ui.add(Button::new(tr("Вернуть все")).min_size(vec2(0.0, look::ROW))).clicked());
                    for dir in &self.reach.hidden {
                        if look::row(ui, icon::HIDDEN, &file_name(dir), "", 0.0, false).on_hover_text(dir.to_string_lossy()).clicked() {
                            one = Some(vec![dir.clone()]);
                        }
                    }
                    ui.add_space(12.0);
                    for dir in one.or_else(|| all.then(|| self.reach.hidden.clone())).unwrap_or_default() {
                        self.unhide_folder(&dir, ctx);
                    }
                    line(ui);
                }
                setting(ui, tr("Папка с фото"), &self.root.display().to_string(), &mut |ui| {
                    if ui.add_enabled(self.picker.is_none(), Button::new(tr("Изменить")).min_size(vec2(0.0, look::ROW))).clicked() {
                        self.pick_folder(tr("Папка с фото"), ui.ctx());
                    }
                });
                line(ui);
                let mut on = !library::NO_VIDEO.load(Relaxed);
                setting(ui, tr("Показывать видео"), tr("В сетке и просмотре вместе с фото"), &mut |ui| {
                    look::switch(ui, &mut on, tr("Показывать видео"));
                });
                if on == library::NO_VIDEO.swap(!on, Relaxed) {
                    self.rescan(ctx);
                }
                line(ui);
                let bad = self.backup.as_ref().is_some_and(|to| safety::overlap(&self.root, to));
                let about = match &self.backup {
                    None => tr("Копирует всё из папки с фото на другой диск и проверяет каждый файл").to_owned(),
                    Some(_) if bad => tr("Копия не может лежать внутри папки с фото. Выберите другую папку").into(),
                    Some(to) => {
                        let when = self.backup_done.as_ref().filter(|d| d.0 == self.root).and_then(|d| library::Date { text: d.1.clone(), taken: true }.when());
                        let when = when.map_or_else(|| tr("ещё не делалась").to_owned(), |w| tf!("последняя {}", w));
                        let near = if safety::one_disk(&self.root, to) { tr(". Это тот же диск: если он сломается, пропадут обе копии") } else { "" };
                        format!("{}, {when}{near}", to.display())
                    }
                };
                let (free, mut pick) = (self.job.is_none() && self.scan.is_none(), false);
                setting(ui, tr("Резервная копия"), &about, &mut |ui| {
                    if self.backup.is_none() || bad {
                        pick = ui.add_enabled(self.picker.is_none(), Button::new(tr("Выбрать папку")).min_size(vec2(0.0, look::ROW))).clicked();
                        return;
                    }
                    if ui.add_enabled(free, Button::new(tr("Скопировать")).min_size(vec2(0.0, look::ROW))).clicked() {
                        self.settings = false;
                        self.start_backup(ui.ctx());
                    }
                    pick = look::icon_button(ui, icon::OPEN, tr("Выбрать другую папку для копии"), "").clicked() && self.picker.is_none();
                });
                if pick {
                    self.backup_pick = true;
                    self.pick_folder(tr("Куда делать резервную копию"), ctx);
                }
                line(ui);
                setting(ui, tr("Проверка архива"), tr("Ищет повреждённые снимки во всех папках. Файлы не меняются"), &mut |ui| {
                    if ui.add_enabled(free && !self.folders.is_empty(), Button::new(tr("Проверить")).min_size(vec2(0.0, look::ROW))).clicked() {
                        self.settings = false;
                        self.start_check(ui.ctx());
                    }
                });
                line(ui);
                let mut on = !library::NO_CLOUD.load(Relaxed);
                setting(ui, tr("Показывать файлы из облака"), tr("Те, что ещё не скачаны на компьютер. Открытый файл скачивается сам, если облако запущено"), &mut |ui| {
                    look::switch(ui, &mut on, tr("Показывать файлы из облака"));
                });
                if on == library::NO_CLOUD.swap(!on, Relaxed) {
                    self.rescan(ctx);
                }
                line(ui);
                let mut on = self.words.on;
                setting(ui, tr("Поиск по тексту на снимках"), tr("Чеки, документы, вывески. Magnesium понемногу прочитает все фото средствами Windows, без интернета"), &mut |ui| {
                    look::switch(ui, &mut on, tr("Поиск по тексту на снимках"));
                });
                if on != self.words.on {
                    self.switch_words(on);
                }
                line(ui);
                setting(ui, tr("Карта в сведениях"), tr("Показывает место съёмки. Карта грузится с openstreetmap.org, сайт узнаёт примерное место снимка"), &mut |ui| {
                    look::switch(ui, &mut self.map.on, tr("Карта в сведениях"));
                });
                line(ui);
                setting(ui, tr("Продвинутое редактирование"), tr("Слои, непрозрачность и файлы .ora для Krita. Когда выключено, рисование простое, как в Paint"), &mut |ui| {
                    look::switch(ui, &mut self.pen.advanced, tr("Продвинутое редактирование"));
                });
                line(ui);
                let (about, action) = match self.setup.get_or_insert_with(setup::state) {
                    setup::State::Missing => (tr("Установить Magnesium: ярлыки на рабочем столе и в меню «Пуск», «Открыть с помощью» в Проводнике").to_owned(), tr("Установить")),
                    setup::State::Other => (tr("Установлена другая версия Magnesium").to_owned(), tr("Обновить")),
                    setup::State::Ready => (tr("Magnesium установлен. Осталось выбрать его для .jpg и других фото в параметрах Windows").to_owned(), tr("Выбрать")),
                    setup::State::Failed(e) => (tf!("Не установлено: {}", e), tr("Установить")),
                };
                setting(ui, tr("Открывать фото двойным щелчком"), &about, &mut |ui| {
                    if ui.add(Button::new(action).min_size(vec2(0.0, look::ROW))).clicked() {
                        self.setup = Some(match self.setup {
                            Some(setup::State::Ready) => setup::choose_default().map_or_else(|e| setup::State::Failed(e.to_string()), |_| setup::State::Ready),
                            _ => setup::run(),
                        });
                    }
                });
                line(ui);
                setting(ui, tr("Лицензии"), tr("Открытые программы, которые помогли собрать Magnesium"), &mut |ui| {
                    if ui.add(Button::new(tr("Открыть")).min_size(vec2(0.0, look::ROW))).clicked() {
                        if let Err(e) = files::show_licenses() {
                            self.say(Err(tf!("Не открылось: {}", e)));
                        }
                    }
                });
                line(ui);
                let mut on = self.update.on == Some(true);
                setting(ui, tr("Проверять обновления"), tr("Раз в день спрашивает на github.com, нет ли новой версии. Фото не отправляются"), &mut |ui| {
                    look::switch(ui, &mut on, tr("Проверять обновления"));
                });
                if on != (self.update.on == Some(true)) {
                    self.update.on = Some(on);
                }
                line(ui);
                let author = tf!("Автор: {}", env!("CARGO_PKG_AUTHORS"));
                let about = self.update_about().map_or(author.clone(), |news| format!("{author}\n{news}"));
                setting(ui, concat!("Magnesium ", env!("CARGO_PKG_VERSION")), &about, &mut |ui| {
                    let found = matches!(self.update.state, update::State::Found(_));
                    let free = !matches!(self.update.state, update::State::Asking(_) | update::State::Loading(..) | update::State::Done(..));
                    if ui.add_enabled(free, Button::new(if found { tr("Обновить") } else { tr("Проверить") }).min_size(vec2(0.0, look::ROW))).clicked() {
                        if found { self.load_update(ui.ctx()) } else { self.check_update(ui.ctx()) }
                    }
                });
            });
            close.inner
        });
        if modal.inner || modal.should_close() {
            self.settings = false;
            self.setup = None;
        }
    }

    fn receive_deleted(&mut self) {
        while let Ok((paths, result)) = self.deleted.1.try_recv() {
            let gone: HashSet<_> = paths.iter().filter(|p| result == Ok(true) || !p.exists()).cloned().collect();
            if !gone.is_empty() {
                self.forget_undo();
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
        if self.asking.is_some() || self.settings || self.rename.is_some() || self.album_dialog.is_some() || self.date_dialog.is_some() || self.small.is_some() || self.import.is_some() {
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
        if ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        if ctx.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::Z)) {
            return self.undo(false, ctx);
        }
        if ctx.input(|i| i.modifiers.command && (i.key_pressed(Key::Y) || i.modifiers.shift && i.key_pressed(Key::Z))) {
            return self.undo(true, ctx);
        }
        if list.is_empty() {
            return;
        }
        if self.video_keys(ctx) {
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
            match self.selected_path().filter(|p| self.viewing && library::is_video(p)) {
                Some(path) => self.toggle_video(&path, ctx),
                None => self.toggle_star(&group),
            }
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
        if pressed(Key::F2) {
            return self.start_rename(&group, ctx);
        }
        if pressed(Key::C) && ctx.input(|i| i.modifiers.is_none()) {
            return self.start_compare(&group);
        }
        if pressed(Key::P) && ctx.input(|i| i.modifiers.command) {
            return self.print(&group, ctx);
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
        } else if pressed(Key::Escape) && self.cinema(ctx) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        } else if self.viewing && pressed(Key::Escape) {
            self.view(false);
        } else if pressed(Key::Escape) {
            self.drop_group();
            self.active = false;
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
        let free = chosen && !self.viewing && !ui.input(|i| i.any_touches());
        let response = ui.interact(rect, id, if free { Sense::click_and_drag() } else { Sense::click() });
        if free && response.drag_started_by(PointerButton::Primary) {
            self.drag_out = Some(self.targets(&self.list()).into_iter().map(|at| self.path(at)).collect());
        }
        let name = file_name(&path);
        response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, chosen, &name));
        let area = rect.shrink(2.0);
        let whole = self.on_twins();
        let image = self.images.get(&path, Size::Thumb);
        let place = match &image {
            Some(Some(t)) if whole => {
                let place = fit(t.turned(turns), area, 1.0);
                place.translate(vec2(0.0, area.top() - place.top()))
            }
            _ => area,
        };
        let star_rect = Rect::from_min_size(place.right_top() + vec2(-32.0, 8.0), Vec2::splat(24.0));
        let star = ui.interact(star_rect, id.with("star"), Sense::click());
        star.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, starred, tr("Звёздочка")));

        let check_rect = Rect::from_min_size(place.left_top() + Vec2::splat(8.0), Vec2::splat(24.0));
        let check = (!self.viewing).then(|| ui.interact(check_rect, id.with("check"), Sense::click()));
        if let Some(check) = &check {
            check.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, grouped && chosen, tr("Выбрать")));
        }

        let painter = ui.painter();
        match &image {
            Some(Some(t)) => {
                let size = t.turned(turns);
                let part = if whole { Vec2::splat(1.0) } else { Vec2::splat(size.min_elem()) / size };
                let from = (Vec2::splat(1.0) - part) * vec2(0.5, 0.35);
                draw_rounded(painter, &t.texture, place, Rect::from_min_size(from.to_pos2(), part), turns);
            }
            Some(None) => {
                painter.rect_filled(area, ROUND, look::card());
                let text = if library::is_video(&path) { "" } else if files::in_cloud(&path) { tr("Файл в облаке") } else if area.width() < 88.0 || files::addons(&path).is_empty() { tr("Не читается") } else { tr("Нужно дополнение Windows") };
                let mut job = epaint::text::LayoutJob::simple(text.to_owned(), FontId::proportional(12.0), look::muted(), area.width() - 8.0);
                job.halign = Align::Center;
                let text = painter.layout_job(job);
                painter.galley(area.center() - vec2(0.0, text.size().y / 2.0), text, look::muted());
            }
            None => {
                painter.rect_filled(area, ROUND, look::card());
            }
        }
        if library::is_video(&path) {
            painter.circle_filled(place.center(), 18.0, Color32::from_black_alpha(150));
            painter.text(place.center() + vec2(1.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, look::icons(15.0), Color32::WHITE);
        }
        if chosen {
            painter.rect_stroke(place.shrink(3.0), ROUND - 3.0, Stroke::new(1.5_f32, look::page()), StrokeKind::Inside);
            painter.rect_stroke(place, ROUND, Stroke::new(3.0_f32, look::accent()), StrokeKind::Inside);
        } else if response.hovered() {
            painter.rect_filled(place, ROUND, Color32::from_white_alpha(14));
        }
        let over = response.hovered() || star.hovered() || check.as_ref().is_some_and(|c| c.hovered());
        if grouped && chosen {
            painter.circle_filled(check_rect.center(), 11.0, look::accent());
            painter.text(check_rect.center(), Align2::CENTER_CENTER, icon::CHECK, look::icons(12.0), look::page());
        } else if over && check.is_some() {
            painter.circle(check_rect.center(), 11.0, Color32::from_black_alpha(150), Stroke::new(1.5_f32, Color32::WHITE));
        }
        if starred || over {
            let (glyph, color) = if starred { (icon::STARRED, look::ACCENT) } else { (icon::STAR, Color32::WHITE) };
            painter.circle_filled(star_rect.center(), 12.0, Color32::from_black_alpha(150));
            painter.text(star_rect.center(), Align2::CENTER_CENTER, glyph, look::icons(14.0), color);
        }
        let twin = if self.on_twins() && !self.viewing { self.twin_label(&path) } else { None };
        if let Some(text) = &twin {
            let text = painter.layout_no_wrap(text.clone(), FontId::proportional(12.0), Color32::WHITE);
            let plate = Rect::from_min_size(place.left_bottom() + vec2(4.0, -24.0), text.size() + vec2(12.0, 4.0));
            painter.rect_filled(plate, 4.0, Color32::from_black_alpha(170));
            painter.galley(plate.min + vec2(6.0, 2.0), text, Color32::WHITE);
        }
        let name = if twin.is_some() || !self.at_home(at.0) { path.to_string_lossy().into_owned() } else { name };
        let out = (response.clicked(), response.double_clicked(), star.clicked(), check.is_some_and(|c| c.clicked()));
        if response.secondary_clicked() && !self.viewing && !self.picked.contains(&path) {
            self.drop_group();
            (self.selected, self.active) = (index, true);
        }
        if !self.viewing {
            response.context_menu(|ui| {
                let group = self.targets(&self.list());
                self.menu(ui, &group, true);
            });
        }
        response.on_hover_text(name);
        out
    }

    fn layout(&self, count: usize, width: f32) -> Shelf {
        let columns = (width / self.tile).max(1.0) as usize;
        let tile = (width / columns as f32).floor();
        if self.on_timeline() || self.on_twins() {
            Shelf::new(self.months.iter().map(|m| m.0), count, columns, tile, HEAD)
        } else {
            Shelf::new([0].into_iter(), count, columns, tile, 0.0)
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
                    painter.rect_filled(Rect::from_min_max(pos2(rect.left(), y - 4.0), pos2(rect.right(), y + 18.0)), 0.0, look::page());
                    painter.text(pos2(rect.right() - 8.0, y), Align2::RIGHT_TOP, year, FontId::proportional(12.0), look::secondary());
                    continue;
                }
            }
            if y - tick >= 8.0 {
                tick = y;
                painter.circle_filled(pos2(rect.right() - 12.0, y + 8.0), 1.5, look::muted());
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
            let galley = painter.layout_no_wrap(name, FontId::proportional(14.0), look::ink());
            let bubble = Rect::from_min_size(pos2(rect.left() - galley.size().x - 16.0, y - 16.0), vec2(galley.size().x + 16.0, 32.0));
            let above = ui.ctx().layer_painter(LayerId::new(egui::Order::Tooltip, response.id));
            above.rect(bubble, 8.0, look::card(), Stroke::new(1.0_f32, look::hairline()), StrokeKind::Inside);
            above.galley(bubble.min + vec2(8.0, 16.0 - galley.size().y / 2.0), galley, look::ink());
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let y = place(offset).min(rect.bottom() - 2.0);
        painter.rect_filled(Rect::from_min_size(pos2(rect.left() + 8.0, y), vec2(rect.width() - 8.0, 2.0)), 1.0, look::accent());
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
            let (offset, height) = (self.grid.0, self.grid.1 - shell::PILL);
            let top = layout.row_top(self.selected);
            area = area.vertical_scroll_offset(offset.min(top - head).max(top + tile - height).max(0.0));
        }
        if let Some(offset) = self.jump.take() {
            area = area.vertical_scroll_offset(offset);
        }
        if ui.rect_contains_pointer(place) {
            self.tile = (self.tile * ui.input(|i| i.zoom_delta())).clamp(96.0, 256.0);
        }
        let (mut action, mut month) = (None, None);
        let mut ui = ui.new_child(UiBuilder::new().max_rect(place));
        let out = area.show_viewport(&mut ui, |ui, view| {
            ui.set_width(ui.available_width());
            ui.set_height(layout.height + shell::PILL);
            let origin = ui.max_rect().min;
            let band = self.drag_band(ui, list, layout, view);
            let shown = layout.section_at(view.min.y)..=layout.section_at(view.max.y);
            let mut seen = usize::MAX..0;
            for section in shown.clone() {
                let photos = layout.photos(section);
                let top = layout.top(section) + head;
                let first = ((view.min.y - top) / tile).max(0.0) as usize;
                let end = ((view.max.y - top) / tile).ceil().max(0.0) as usize;
                for i in photos.start + first * columns..(photos.start + end * columns).min(photos.end) {
                    seen = seen.start.min(i)..seen.end.max(i + 1);
                    let (row, column) = ((i - photos.start) / columns, (i - photos.start) % columns);
                    let min = origin + vec2(column as f32 * tile, top + row as f32 * tile);
                    let hit = self.thumb(ui, Rect::from_min_size(min, Vec2::splat(tile)), i, list[i]);
                    if hit.0 || hit.2 || hit.3 {
                        action = Some((i, hit));
                    }
                }
            }
            let ahead = seen.len().min(AHEAD);
            for i in (seen.end..list.len()).take(ahead).chain((0..seen.start.min(list.len())).rev().take(ahead)) {
                self.images.get(&self.folders[list[i].0].photos[list[i].1].path, Size::Thumb);
            }
            if let Some(band) = band {
                ui.painter().rect(band, 2.0, look::accent().gamma_multiply(0.15), Stroke::new(1.0_f32, look::accent()), StrokeKind::Inside);
            }
            for section in shown.filter(|_| head > 0.0) {
                let y = layout.top(section).max(view.min.y.min(layout.top(section + 1) - head));
                let rect = Rect::from_min_size(origin + vec2(0.0, y), vec2(ui.available_width(), head));
                let painter = ui.painter();
                painter.rect_filled(rect.with_min_y(rect.top() - 8.0), 0.0, look::page());
                let title = painter.text(rect.left_center() + vec2(2.0, 0.0), Align2::LEFT_CENTER, self.month_name(section), look::strong(16.0), look::ink());
                let count = tf!("{} фото", layout.photos(section).len());
                let count = painter.text(title.right_center() + vec2(10.0, 1.0), Align2::LEFT_CENTER, count, FontId::proportional(12.0), look::muted());
                if months {
                    let all = list[layout.photos(section)].iter().all(|&(f, p)| self.picked.contains(&self.folders[f].photos[p].path));
                    let title = ui.interact(rect.with_max_x(count.right() + 40.0), ui.id().with(("month", section)), Sense::click());
                    title.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, all, tf!("Выбрать всё: {}", self.month_name(section))));
                    let center = pos2(count.right() + 22.0, rect.center().y);
                    if all {
                        ui.painter().circle_filled(center, 9.0, look::accent());
                    } else if title.hovered() || title.has_focus() {
                        ui.painter().circle_stroke(center, 9.0, Stroke::new(1.5_f32, look::secondary()));
                    }
                    if all || title.hovered() || title.has_focus() {
                        ui.painter().text(center, Align2::CENTER_CENTER, icon::CHECK, look::icons(10.0), if all { look::page() } else { look::secondary() });
                    }
                    if title.on_hover_text(if all { tr("Снять выбор") } else { tr("Выбрать весь месяц") }).clicked() {
                        month = Some(section);
                    }
                }
            }
        });
        self.grid = (out.state.offset.y, out.inner_rect.height());
        if let Some(section) = month {
            self.toggle_many(&list[layout.photos(section)]);
        }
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
            self.active = false;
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

    fn load_details(&mut self, ctx: &Context, path: &Path) {
        if let Some(rx) = self.details_rx.take() {
            match rx.try_recv() {
                Ok(found) => {
                    self.details = Some(found);
                    self.retry_map();
                }
                Err(mpsc::TryRecvError::Empty) => self.details_rx = Some(rx),
                Err(mpsc::TryRecvError::Disconnected) => {}
            }
        }
        if self.details.as_ref().is_none_or(|d| d.0 != path) && self.details_rx.is_none() {
            let (tx, rx) = mpsc::channel();
            self.details_rx = Some(rx);
            let (path, ctx) = (path.to_owned(), ctx.clone());
            thread::spawn(move || {
                let (rows, caption) = (image::details(&path), image::caption(&path).unwrap_or_default());
                let place = image::place(&path);
                let _ = tx.send((path, rows, caption, place));
                ctx.request_repaint();
            });
        }
    }

    fn caption_of(&self, (f, p): (usize, usize)) -> String {
        let photo = &self.folders[f].photos[p];
        let inside = || self.details.as_ref().filter(|d| d.0 == photo.path).map(|d| d.2.clone());
        photo.caption.clone().or_else(inside).unwrap_or_default()
    }

    fn save_caption(&mut self) {
        let Some(draft) = self.caption.take() else { return };
        let text = draft.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let own = (text != draft.inside).then_some(text);
        let at = self.folders.iter().enumerate().find_map(|(f, folder)| Some((f, folder.photos.iter().position(|x| x.path == draft.path)?)));
        let (done, result) = match at {
            Some(at) => self.put_text(&[at], "caption", |_| own.clone()),
            None => (vec![], library::set_text(&draft.path, "caption", &own.unwrap_or(draft.inside))),
        };
        self.push_undo(group::Undo::Text("caption", done));
        if let Err(e) = result {
            self.say(Err(tf!("Подпись не сохранена: {}", e)));
        }
    }

    fn caption_field(&mut self, ui: &mut Ui, at: (usize, usize)) {
        let path = self.path(at);
        let Some(inside) = self.details.as_ref().filter(|d| d.0 == path).map(|d| d.2.clone()) else { return };
        let mut text = self.caption.as_ref().map_or_else(|| self.caption_of(at), |d| d.text.clone());
        ui.add_space(12.0);
        let field = TextEdit::multiline(&mut text).id(Id::new("caption text")).return_key(None).desired_rows(1).margin(vec2(10.0, 7.0));
        let field = ui.add(field.hint_text(tr("Добавить подпись")).desired_width(f32::INFINITY));
        field.widget_info(|| WidgetInfo::labeled(WidgetType::TextEdit, true, tr("Подпись")));
        if field.changed() {
            self.caption = Some(Draft { path, text, inside });
        }
        let ours = field.has_focus() || field.lost_focus();
        let (done, cancel) = ui.input_mut(|i| {
            let mut key = |k| ours && i.consume_key(Modifiers::NONE, k);
            (key(Key::Enter), key(Key::Escape))
        });
        if done || cancel {
            field.surrender_focus();
        }
        if cancel {
            self.caption = None;
        } else if done || field.lost_focus() {
            self.save_caption();
        }
    }

    fn details_panel(&mut self, ctx: &Context, list: &[(usize, usize)]) {
        let now = list.get(self.selected).map(|&at| self.path(at));
        if self.caption.as_ref().is_some_and(|d| !self.details_open || Some(&d.path) != now.as_ref()) {
            self.save_caption();
        }
        if let Some(path) = now.filter(|_| self.details_open || self.viewing) {
            self.load_details(ctx, &path);
        }
        let Some(&(f, p)) = list.get(self.selected).filter(|_| self.details_open) else { return };
        let group = self.targets(list);
        let photo = &self.folders[f].photos[p];
        let mut rows: Rows = vec![];
        if let Some((when, date)) = photo.date.as_ref().and_then(|d| Some((d.when()?, d))) {
            rows.push((if photo.fixed.is_some() { tr("Снято, дата исправлена") } else if date.taken { tr("Снято") } else { tr("Файл изменён, даты съёмки нет") }, when));
        }
        if let Some((_, found, ..)) = self.details.as_ref().filter(|d| d.0 == photo.path) {
            rows.extend(found.iter().cloned());
        }
        rows.push((tr("Папка"), self.folders[f].path.display().to_string()));
        let place = self.details.as_ref().filter(|d| d.0 == photo.path).and_then(|d| d.3);
        let name = file_name(&photo.path);
        let frame = egui::Frame::NONE.fill(look::sidebar()).inner_margin(16);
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
                self.caption_field(ui, (f, p));
                self.tags_field(ui, &group);
                for (title, value) in rows {
                    ui.add_space(12.0);
                    ui.label(RichText::new(title).small().color(look::muted()));
                    ui.add(Label::new(RichText::new(value).color(look::secondary())).wrap());
                }
                if let Some(place) = place {
                    self.place_field(ui, place);
                }
            });
        });
        if close {
            self.details_open = false;
        }
    }

    fn filmstrip(&mut self, ui: &mut Ui, list: &[(usize, usize)]) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let side = 72.0;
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

    fn gestures(&mut self, ui: &Ui, response: &Response, count: usize) {
        if self.zoom > 1.0 || self.show.is_some() {
            return;
        }
        let (touch, pinch, scroll, now) = ui.input(|i| (i.any_touches(), i.multi_touch().is_some(), i.smooth_scroll_delta, i.time));
        if response.drag_started_by(PointerButton::Primary) && !touch {
            self.drag_out = self.selected_path().map(|p| vec![p]);
        }
        let dx = if touch && !pinch {
            response.drag_delta().x
        } else if response.hovered() && scroll.x.abs() > scroll.y.abs() {
            scroll.x
        } else {
            0.0
        };
        let next = self.selected as i64 + self.swipe.feed(dx, now) as i64;
        if next != self.selected as i64 && (0..count as i64).contains(&next) {
            self.selected = next as usize;
            (self.error, self.info) = (None, None);
            self.view(true);
            ui.ctx().request_repaint();
        }
    }

    fn start_cloud(&mut self, app: &Path) {
        if let Err(e) = files::open(&app.to_string_lossy()) {
            self.say(Err(tf!("OneDrive не запустился: {}", e.message())));
        }
    }

    fn cloudy(&mut self, ui: &mut Ui, path: &Path, area: Rect) {
        let place = Rect::from_center_size(area.center(), vec2(area.width().min(440.0), 160.0));
        ui.scope_builder(UiBuilder::new().max_rect(place).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add(Label::new(formats::why(path)).wrap());
            ui.add_space(8.0);
            if let Some(app) = files::cloud_app(path) {
                if ui.add(Button::new(tr("Запустить OneDrive")).min_size(vec2(200.0, look::ROW))).clicked() {
                    self.start_cloud(&app);
                }
            }
            if ui.add(Button::new(tr("Проверить снова")).frame(false)).clicked() {
                self.images.cache.retain(|_, c| c.texture.is_some());
            }
        });
    }

    fn addons(&mut self, ui: &mut Ui, path: &Path, area: Rect) {
        let place = Rect::from_center_size(area.center(), vec2(area.width().min(440.0), 200.0));
        ui.scope_builder(UiBuilder::new().max_rect(place).layout(Layout::top_down(Align::Center)), |ui| {
            let kind = path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
            ui.label(RichText::new(tf!("Windows не открывает этот файл {}", kind)).size(16.0));
            let about = tr("Для таких файлов нужны дополнения из Microsoft Store. Если они уже стоят, файл повреждён");
            ui.add(Label::new(RichText::new(about).color(look::secondary())).wrap());
            ui.add_space(8.0);
            for (name, id) in files::addons(path) {
                if ui.add(Button::new(*name).min_size(vec2(240.0, look::ROW))).on_hover_text(tr("Открыть в Microsoft Store")).clicked() {
                    if let Err(e) = files::open(&format!("ms-windows-store://pdp/?ProductId={id}")) {
                        self.say(Err(tf!("Microsoft Store не открылся: {}", e.message())));
                    }
                }
            }
            if ui.add(Button::new(tr("Проверить снова")).frame(false)).clicked() {
                self.images.cache.retain(|_, c| c.texture.is_some());
            }
        });
    }

    fn photo(&mut self, ui: &mut Ui, list: &[(usize, usize)]) {
        let area = ui.max_rect();
        let response = ui.interact(area, ui.id().with("photo"), Sense::click_and_drag());
        self.gestures(ui, &response, list.len());
        let path_at = |i: usize| self.folders[list[i].0].photos[list[i].1].path.clone();
        let path = path_at(self.selected);
        let turns = self.folders[list[self.selected].0].photos[list[self.selected].1].turns;
        let around: Vec<_> = [self.selected + 1, self.selected.wrapping_sub(1)]
            .into_iter()
            .filter(|&i| i < list.len())
            .map(path_at)
            .collect();

        if self.video(ui, &path, area, &response) {
            return;
        }
        let ppp = ui.ctx().pixels_per_point();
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
            let video = library::is_video(&path);
            let goal = (response.double_clicked() && screen.is_some() && !video).then(|| if self.zoom > 1.0 { 1.0 } else { actual });
            let rect = self.pan_zoom(ui, &response, area, base, goal, response.drag_delta() + vec2(ui.input(|i| i.smooth_scroll_delta.x), 0.0));
            let shown = rect.size();
            let mut loading = false;
            if screen.is_some() && formats::moves(&path) {
                let key = (path.clone(), image.texture.id());
                if self.motion.as_ref().is_none_or(|m| m.key != key) {
                    self.motion = Some(formats::Motion::new(key, self.images.screen.clone(), ui.ctx()));
                }
            }
            let moving = self.motion.as_mut().filter(|m| m.key.0 == path).and_then(|m| m.show(ui.ctx()));
            if let Some(texture) = moving {
                image.texture = texture;
            } else if screen.is_some() && !video {
                (image, loading) = self.sharpest(&path, image, shown * ppp);
            }
            let next = Shown { path: path.clone(), texture: image.texture, rect, turns };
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
            if screen.is_some() && self.show.is_none() && !files::addons(&path).is_empty() {
                return self.addons(ui, &path, area);
            }
            let video = library::is_video(&path);
            if screen.is_some() && self.show.is_none() && !video && files::in_cloud(&path) {
                return self.cloudy(ui, &path, area);
            }
            let text = if screen.is_some() { formats::why(&path) } else { tr("Загрузка…") };
            if !video {
                ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(16.0), Color32::GRAY);
            }
        }
        for p in around.iter().filter(|p| !files::in_cloud(p)) {
            self.images.get(p, Size::Screen);
        }
        if library::is_video(&path) && self.show.is_none() && self.player.is_none() {
            let circle = Rect::from_center_size(area.center(), Vec2::splat(88.0));
            let play = ui.interact(circle, ui.id().with("play"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            play.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tr("Смотреть видео")));
            ui.painter().circle_filled(circle.center(), 40.0, Color32::from_black_alpha(if play.hovered() { 210 } else { 160 }));
            ui.painter().text(circle.center() + vec2(3.0, 0.0), Align2::CENTER_CENTER, icon::PLAY, look::icons(32.0), Color32::WHITE);
            if play.on_hover_text(tr("пробел")).clicked() {
                self.toggle_video(&path, ui.ctx());
            }
        }
    }

    fn pan_zoom(&mut self, ui: &Ui, response: &Response, area: Rect, base: Rect, goal: Option<f32>, drag: Vec2) -> Rect {
        let ppp = ui.ctx().pixels_per_point();
        let old = self.zoom;
        if response.hovered() {
            let wheel = ui.input(|i| {
                let scroll = i.smooth_scroll_delta;
                let up = if scroll.x.abs() > scroll.y.abs() { 0.0 } else { scroll.y };
                up / 300.0 + i.zoom_delta().ln()
            });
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
    write_new(|n| copy_path(path, word, kind, n), bytes)
}

fn write_new(name: impl Fn(usize) -> PathBuf, bytes: &[u8]) -> Result<PathBuf, String> {
    for n in 1..10_000 {
        let copy = name(n);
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

const ROUND: f32 = 6.0;

fn draw_rounded(painter: &Painter, texture: &TextureHandle, rect: Rect, part: Rect, turns: u8) {
    let corners = turned_uv(turns);
    let uv = |p: Pos2| {
        let seen = part.min + (p - rect.min) / rect.size() * part.size();
        corners[0] + (corners[1] - corners[0]) * seen.x + (corners[3] - corners[0]) * seen.y
    };
    const STEPS: usize = 6;
    let mut mesh = Mesh::with_texture(texture.id());
    let inner = rect.shrink(ROUND);
    for (k, center) in [inner.right_bottom(), inner.left_bottom(), inner.left_top(), inner.right_top()].into_iter().enumerate() {
        for step in 0..=STEPS {
            let way = Vec2::angled((k as f32 + step as f32 / STEPS as f32) * std::f32::consts::FRAC_PI_2);
            for (far, color) in [(ROUND - 0.5, Color32::WHITE), (ROUND + 0.5, Color32::TRANSPARENT)] {
                let pos = center + way * far;
                mesh.vertices.push(epaint::Vertex { pos, uv: uv(pos), color });
            }
        }
    }
    let n = mesh.vertices.len() as u32;
    for i in (0..n).step_by(2) {
        let next = (i + 2) % n;
        mesh.indices.extend([0, i, next, i, i + 1, next, next, i + 1, next + 1]);
    }
    painter.add(mesh);
}

fn fit(size: Vec2, area: Rect, limit: f32) -> Rect {
    let k = (area.width() / size.x).min(area.height() / size.y).min(limit);
    Rect::from_center_size(area.center(), size * k.max(0.0))
}

impl App {
    fn frame(&mut self, ctx: &Context) {
        let on_photo = self.viewing || self.compare.is_some() || self.sketch.is_some() || self.edit.is_some() || self.cutout.is_some() || self.scans.is_some();
        let light = !on_photo && match self.theme { 0 => files::windows_light(), n => n == 2 };
        if self.light != Some(light) {
            self.light = Some(light);
            look::set_light(ctx, light);
        }
        self.images.receive(ctx);
        self.receive_folders();
        self.receive_repair();
        self.receive_deleted();
        self.receive_transfer(ctx);
        self.receive_packing();
        self.receive_job();
        self.watch_devices(ctx);
        if let Ok(e) = self.printed.1.try_recv() {
            self.say(Err(tf!("Окно печати не открылось: {}", e)));
        }
        self.receive_changes(ctx);
        self.receive_dates();
        self.run_words(ctx);
        match self.picker.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(root)) => {
                self.picker = None;
                if std::mem::take(&mut self.backup_pick) {
                    self.backup = Some(root);
                } else if let Some((paths, moving)) = self.bring.take() {
                    self.start_transfer(paths, moving, root, ctx);
                } else if let Some(group) = self.pack.take() {
                    self.start_packing(group, Some(root), ctx);
                } else {
                    self.root = root;
                    (self.alone, self.reach.whole, self.visiting) = (false, false, false);
                    self.rescan(ctx);
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => (self.picker, self.bring, self.pack, self.backup_pick) = (None, None, None, false),
            _ => {}
        }
        self.refresh_timeline(ctx);
        self.receive_update(ctx);
        self.mind_player(ctx);
        self.motion.take_if(|_| !self.viewing);
        self.run_twins(ctx);
        if self.run_show(ctx) || self.run_compare(ctx) || self.run_sketch(ctx) || self.run_edit(ctx) || self.run_cutout(ctx) || self.run_scans(ctx) {
            return;
        }

        if !self.viewing {
            SidePanel::left("places").default_width(232.0).min_width(200.0).frame(egui::Frame::NONE.fill(look::sidebar()).inner_margin(12)).show(ctx, |ui| self.sidebar(ui));
            let bar = egui::Frame::NONE.fill(look::page()).inner_margin(Margin { left: 16, right: 12, top: 12, bottom: 8 });
            TopBottomPanel::top("top").frame(bar).exact_height(52.0).show_separator_line(false).show(ctx, |ui| self.top_bar(ui));
            self.update_line(ctx);
            self.day_line(ctx);
        }
        let list = self.list();
        self.selected = self.selected.min(list.len().saturating_sub(1));
        self.details_panel(ctx, &list);
        let scale = if self.on_timeline() { SCALE } else { 0.0 };
        let width = ctx.available_rect().width() - 24.0 - scale;
        self.keys(ctx, &list, &self.layout(list.len(), width));
        let list = self.list();
        self.selected = self.selected.min(list.len().saturating_sub(1));
        if list.is_empty() {
            self.viewing = false;
        }
        self.settle(&list);
        self.read_dates(ctx, &list);
        self.check_damage(ctx, &list);

        if self.viewing {
            let frame = egui::Frame::NONE.fill(SHADE);
            let bar = frame.inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 8 });
            let cinema = self.cinema(ctx);
            if !cinema {
                TopBottomPanel::top("photo bar").exact_height(48.0).frame(bar).show_separator_line(false).show(ctx, |ui| self.photo_bar(ui, &list));
            }
            let list = self.list();
            if list.is_empty() || !self.viewing || self.sketch.is_some() || self.edit.is_some() || self.cutout.is_some() || self.scans.is_some() {
                return ctx.request_repaint();
            }
            self.selected = self.selected.min(list.len() - 1);
            if !cinema {
                TopBottomPanel::bottom("strip").exact_height(88.0).frame(frame.inner_margin(Margin { top: 6, ..Default::default() })).show_separator_line(false).show(ctx, |ui| self.filmstrip(ui, &list));
            }
            let caption = self.caption_of(list[self.selected]);
            if !caption.is_empty() && !cinema {
                TopBottomPanel::bottom("caption").exact_height(32.0).frame(frame).show_separator_line(false).show(ctx, |ui| {
                    ui.centered_and_justified(|ui| ui.add(Label::new(RichText::new(caption).color(look::secondary())).truncate()));
                });
            }
            let area = CentralPanel::default().frame(frame).show(ctx, |ui| {
                let area = ui.max_rect();
                self.photo(ui, &list);
                area
            }).inner;
            self.toast(ctx, area, false);
        } else {
            let area = CentralPanel::default().frame(egui::Frame::NONE.fill(look::page()).inner_margin(Margin { left: 14, right: 8, top: 4, bottom: 0 })).show(ctx, |ui| {
                let area = ui.max_rect();
                if list.is_empty() {
                    let text = match (self.scan.is_some(), self.place) {
                        (true, _) => tr("Ищу фотографии…"),
                        _ if self.dates.is_some() && self.searching() => tr("Читаю сведения о фото…"),
                        _ if self.searching() => tr("Ничего не найдено. Поиск идёт по именам, меткам, подписям, камере, размеру и дате съёмки."),
                        (_, Place::Twins) if self.twins_pending() => tr("Ищу одинаковые и похожие снимки…"),
                        (_, Place::Twins) => tr("Одинаковых и похожих снимков нет."),
                        (_, Place::Album(_)) => tr("В этом альбоме больше нет фото."),
                        (_, Place::Day) => tr("Снимков за этот день больше нет."),
                        (_, Place::Damaged) => tr("Повреждённых фото больше нет."),
                        (_, Place::Starred) => tr("Пока нет фото со звёздочкой. Выберите фото и нажмите пробел."),
                        _ => tr("Здесь нет фотографий. Выберите другую папку."),
                    };
                    ui.centered_and_justified(|ui| ui.label(RichText::new(text).color(look::secondary())));
                } else {
                    self.grid(ui, &list, &self.layout(list.len(), width));
                }
                area
            }).inner;
            let list = self.list();
            let group = self.targets(&list);
            self.toast(ctx, area, !group.is_empty() && (self.active || group.len() > 1));
            self.pill(ctx, area, &group);
        }
        self.ask(ctx);
        self.settings_window(ctx);
        self.rename_window(ctx);
        self.album_window(ctx);
        self.date_window(ctx);
        self.small_window(ctx);
        self.import_window(ctx);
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
        if let Some(paths) = self.drag_out.take() {
            if let Err(e) = files::drag(&paths, self.window) {
                self.say(Err(tf!("Не удалось перетащить: {}", e.message())));
            }
        }
    }

    fn clear_color(&self, _: &Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(job) = &self.job {
            job.stop.store(true, Relaxed);
        }
        self.save_caption();
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // У свёрнутого и развёрнутого окна своего размера нет, а eframe его уже записал: возвращаем прежний.
        let window = HWND(self.window as _);
        if unsafe { IsIconic(window).as_bool() || IsZoomed(window).as_bool() } {
            storage.set_string("window", self.last_window.clone().unwrap_or_default());
        } else {
            self.last_window = storage.get_string("window");
        }
        if !self.alone && !self.visiting {
            storage.set_string("whole", self.reach.whole.to_string());
            storage.set_string("hidden", self.reach.hidden.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n"));
            storage.set_string("root", self.root.to_string_lossy().into_owned());
        }
        storage.set_string("tile", self.tile.to_string());
        let order = ORDERS.iter().position(|o| o.0 == self.order).unwrap_or(0);
        storage.set_string("order", order.to_string());
        storage.set_string("theme", self.theme.to_string());
        storage.set_string("side", self.side.to_string());
        storage.set_string("details", self.details_open.to_string());
        storage.set_string("advanced", self.pen.advanced.to_string());
        storage.set_string("lang", lang::LANGS[lang::now()].0.to_owned());
        storage.set_string("words", self.words.on.to_string());
        storage.set_string("frames", self.films.strip.to_string());
        storage.set_string("cloud", (!library::NO_CLOUD.load(Relaxed)).to_string());
        storage.set_string("video", (!library::NO_VIDEO.load(Relaxed)).to_string());
        storage.set_string("map", self.map.on.to_string());
        storage.set_string("day_hidden", self.day_hidden.clone());
        storage.set_string("volume", self.volume.to_string());
        storage.set_string("mute", self.mute.to_string());
        storage.set_string("updates", self.update.on.map_or(String::new(), |on| on.to_string()));
        storage.set_string("update_day", self.update.day.clone());
        storage.set_string("backup", self.backup.as_ref().map_or(String::new(), |p| p.to_string_lossy().into_owned()));
        storage.set_string("backup_done", self.backup_done.as_ref().map_or(String::new(), |(root, date)| format!("{date}\t{}", root.display())));
        self.save_dates();
        storage.set_string("interval", self.interval.to_string());
    }
}

const USUAL: Vec2 = vec2(1200.0, 800.0);
const LEAST: Vec2 = vec2(720.0, 480.0);

fn sane_window(mut window: ViewportBuilder) -> ViewportBuilder {
    if window.inner_size.is_some_and(|s| s.x < LEAST.x || s.y < LEAST.y) {
        window.inner_size = Some(USUAL);
        window.position = None;
    }
    window.with_maximized(true)
}

fn main() -> eframe::Result {
    if std::env::args().nth(1).is_some_and(|a| a == "--uninstall") {
        let saved = eframe::storage_dir("Magnesium").and_then(|d| std::fs::read_to_string(d.join("app.ron")).ok()).unwrap_or_default();
        lang::set(lang::LANGS.iter().position(|l| saved.contains(&format!("\"lang\": \"{}\"", l.0))).unwrap_or_else(lang::system));
        setup::uninstall();
        return Ok(());
    }
    setup::bring_settings();
    setup::settle();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_inner_size(USUAL).with_min_inner_size(LEAST).with_transparent(true).with_icon(look::window_icon()),
        window_builder: Some(Box::new(sane_window)),
        ..Default::default()
    };
    eframe::run_native("Magnesium", options, Box::new(|cc| Ok(Box::new(App::from_args(cc)))))?;
    if let Some(exe) = update::RESTART.lock().unwrap().take() {
        let _ = std::process::Command::new(exe).spawn();
    }
    Ok(())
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
        let mut run = || ctx.run(RawInput { screen_rect, time: Some(time - 0.01), max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
        run();
        let out = run();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let seen = |n: &&(accesskit::NodeId, accesskit::Node)| n.1.bounds().is_some_and(|b| b.y1 <= 800.0);
        let named = || nodes.iter().filter(|n| n.1.label() == Some(name));
        let node = named().find(seen).or_else(|| named().next()).unwrap_or_else(|| panic!("нет кнопки «{name}»"));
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
        let id: String = std::process::id().to_string().bytes().map(|b| (b + 49) as char).collect();
        let dir = std::env::temp_dir().join(format!("viewer-dates-{id}"));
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
        press(&mut app, &ctx, 1.1, "Вид");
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
    fn tiny_window_is_not_restored() {
        let open = |size: [f32; 2]| {
            let w = sane_window(ViewportBuilder::default().with_position([0.0, 0.0]).with_inner_size(size));
            (w.inner_size.unwrap(), w.position.is_some(), w.maximized)
        };
        assert_eq!((open([64.0, 64.0]), open([900.0, 600.0])), ((USUAL, false, Some(true)), (vec2(900.0, 600.0), true, Some(true))));
    }

    #[test]
    fn one_swipe_is_one_photo() {
        let mut swipe = Swipe::default();
        let mut run = |dx: f32, from: f64| (0..20).map(|i| swipe.feed(dx, from + i as f64 * 0.02)).sum::<i32>();
        assert_eq!((run(-20.0, 1.0), run(20.0, 2.0), run(-3.0, 3.0), run(0.0, 4.0)), (1, -1, 0, 0));
    }

    #[test]
    fn everyday_actions() {
        let dir = std::env::temp_dir().join(format!("viewer-daily-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let photo = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("photo.jpg");
        for name in ["1.jpg", "2.jpg", "3.jpg"] {
            std::fs::copy(&photo, dir.join(name)).unwrap();
        }
        std::fs::write(dir.join("4.heic"), "не снимок").unwrap();
        std::fs::write(dir.join(".picasa.ini"), "[1.jpg]\r\nstar=yes\r\n").unwrap();
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        while app.scan.is_some() {
            step(&mut app, &ctx, 0.0, vec![]);
        }
        let names = |app: &App| app.folders[0].photos.iter().map(|p| file_name(&p.path)).collect::<Vec<_>>();
        let wait = |app: &mut App, time: f64| while app.transfer.is_some() || app.packing.is_some() || app.rename.as_ref().is_some_and(|r| r.busy()) {
            step(app, &ctx, time, vec![]);
            thread::sleep(std::time::Duration::from_millis(5));
        };
        step(&mut app, &ctx, 1.0, key(Key::F2, Modifiers::NONE));
        for i in 0..3 {
            step(&mut app, &ctx, 1.1 + i as f64 * 0.1, vec![]);
        }
        step(&mut app, &ctx, 1.5, vec![Event::Text("море".into())]);
        step(&mut app, &ctx, 1.6, key(Key::Enter, Modifiers::NONE));
        assert!(app.rename.is_none() && app.transfer.is_some());
        wait(&mut app, 1.7);
        assert_eq!((names(&app), app.info.as_deref()), (["2.jpg", "3.jpg", "4.heic", "море.jpg"].map(String::from).to_vec(), Some("Переименовано фото: 1")));
        assert!(app.selected == 3 && app.folders[0].photos[3].starred && !app.viewing);
        step(&mut app, &ctx, 2.0, key(Key::Z, Modifiers::COMMAND));
        wait(&mut app, 2.1);
        assert_eq!((names(&app)[0].as_str(), app.selected, app.folders[0].photos[0].starred), ("1.jpg", 0, true));
        step(&mut app, &ctx, 2.2, key(Key::Y, Modifiers::COMMAND));
        wait(&mut app, 2.3);
        assert_eq!((names(&app)[3].as_str(), app.undo.len(), app.redo.len()), ("море.jpg", 1, 0));
        step(&mut app, &ctx, 2.4, key(Key::Space, Modifiers::NONE));
        step(&mut app, &ctx, 2.5, key(Key::Z, Modifiers::COMMAND));
        assert!(app.folders[0].photos[3].starred);
        step(&mut app, &ctx, 2.6, key(Key::Y, Modifiers::COMMAND));
        assert!(!app.folders[0].photos[3].starred && app.redo.is_empty());
        app.picked = [dir.join("2.jpg"), dir.join("3.jpg")].into();
        app.start_rename(&[(0, 0), (0, 1)], &ctx);
        wait(&mut app, 3.0);
        for i in 0..3 {
            step(&mut app, &ctx, 3.1 + i as f64 * 0.1, vec![]);
        }
        step(&mut app, &ctx, 3.5, vec![Event::Text("Крым".into())]);
        press(&mut app, &ctx, 3.7, "Сохранить имя");
        wait(&mut app, 4.0);
        assert!(names(&app).iter().filter(|n| n.ends_with("Крым 001.jpg") || n.ends_with("Крым 002.jpg")).count() == 2 && app.picked.len() == 2, "{:?}", names(&app));

        step(&mut app, &ctx, 5.0, key(Key::C, Modifiers::NONE));
        assert!(app.compare.is_some());
        while app.compare.as_ref().is_some_and(|c| !c.iter().all(|p| app.images.cache.contains_key(&(p.clone(), Size::Screen)))) {
            step(&mut app, &ctx, 5.1, vec![]);
            thread::sleep(std::time::Duration::from_millis(5));
        }
        step(&mut app, &ctx, 5.2, vec![Event::PointerMoved(pos2(900.0, 400.0))]);
        step(&mut app, &ctx, 5.3, vec![Event::Zoom(2.0)]);
        assert!((app.zoom - 2.0).abs() < 0.01 && app.light == Some(false));
        step(&mut app, &ctx, 5.5, key(Key::Escape, Modifiers::NONE));
        assert!(app.compare.is_none() && app.zoom == 1.0);

        app.side = 256;
        for _ in 0..2 {
            app.start_packing(vec![(photo.clone(), 1)], Some(dir.join("out")), &ctx);
            wait(&mut app, 6.0);
        }
        assert_eq!(app.error, None);
        let size = |name| image::Decoder::new().unwrap().size(&dir.join("out").join(name)).unwrap();
        assert!(size("photo.jpg").iter().max() == Some(&256) && size("photo (2).jpg") == size("photo.jpg"), "{:?}", size("photo.jpg"));

        app.drop_group();
        (app.selected, app.active) = (0, false);
        let button = |pos, pressed| vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }];
        for (x, own) in [(330.0, true), (500.0, false)] {
            let time = 7.0 + x as f64 / 100.0;
            step(&mut app, &ctx, time, vec![Event::PointerMoved(pos2(x, 140.0))]);
            step(&mut app, &ctx, time + 0.02, button(pos2(x, 140.0), true));
            step(&mut app, &ctx, time + 0.04, vec![Event::PointerMoved(pos2(x + 30.0, 150.0))]);
            step(&mut app, &ctx, time + 0.06, vec![Event::PointerMoved(pos2(x + 40.0, 160.0))]);
            assert_eq!((app.drag_out.take().map(|d| d.len()), app.band.is_some()), if own { (Some(1), false) } else { (None, true) }, "{x}");
            step(&mut app, &ctx, time + 0.08, button(pos2(x + 40.0, 160.0), false));
        }
        app.drop_group();

        app.selected = 0;
        app.view(true);
        step(&mut app, &ctx, 20.0, vec![Event::PointerMoved(pos2(600.0, 400.0))]);
        for i in 0..30 {
            let wheel = Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(-20.0, 0.0), modifiers: Modifiers::NONE };
            step(&mut app, &ctx, 20.1 + i as f64 * 0.02, vec![wheel]);
        }
        assert_eq!((app.selected, app.zoom), (1, 1.0));

        app.selected = app.folders[0].photos.iter().position(|p| p.path.ends_with("4.heic")).unwrap();
        let heic = (dir.join("4.heic"), Size::Screen);
        while !app.images.cache.contains_key(&heic) {
            step(&mut app, &ctx, 21.0, vec![]);
            thread::sleep(std::time::Duration::from_millis(5));
        }
        step(&mut app, &ctx, 21.1, vec![]);
        let shown = labels(&mut app, &ctx, 21.2);
        assert!(["HEIF Image Extension", "HEVC Video Extensions", "Проверить снова"].iter().all(|t| shown.iter().any(|s| s == t)), "{shown:?}");

        app.theme = 2;
        step(&mut app, &ctx, 22.0, vec![]);
        assert_eq!(app.light, Some(false));
        app.view(false);
        step(&mut app, &ctx, 22.1, vec![]);
        assert!(app.light == Some(true) && look::page().r() > 200 && !ctx.style().visuals.dark_mode);
        look::set_light(&ctx, false);
        clean_up(&dir);
    }

    #[test]
    fn opens_one_photo() {
        let ctx = Context::default();
        let (dir, whole) = library("alone", &["1.jpg", "2.jpg", "внутри/3.jpg"], &ctx);
        assert_eq!((whole.folders.len(), whole.alone), (2, false));
        let mut app = App::new(&ctx, dir.clone(), Some(dir.join("2.jpg")), 160.0);
        while app.scan.is_some() {
            step(&mut app, &ctx, 0.0, vec![]);
        }
        assert_eq!((app.selected_path(), app.viewing, app.folders.len(), app.alone), (Some(dir.join("2.jpg")), true, 1, true));
        drop((app, whole));
        clean_up(&dir);
    }

    #[test]
    fn searches_names_and_folders() {
        let ctx = Context::default();
        let (dir, mut app) = library("search", &["море.jpg", "2019 Крым/IMG_1.jpg", "2019 Крым/IMG_2.jpg", "2020 Дом/IMG_1.jpg", "2020 Дом/Крыша.jpg"], &ctx);
        let names = |app: &App| app.list().iter().map(|&(f, p)| file_name(&app.folders[f].photos[p].path)).collect::<Vec<_>>().join(" ");
        let panel = || egui::containers::panel::PanelState::load(&ctx, Id::new("places")).unwrap().rect.width();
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
        press(&mut app, &ctx, 50.0, "Все фото");
        assert!(app.on_timeline());
        app.active = true;
        press(&mut app, &ctx, 51.0, "Ещё");
        press(&mut app, &ctx, 51.5, "Сведения о снимке");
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
        press(&mut app, &ctx, 1.5, "Язык: Русский");
        press(&mut app, &ctx, 1.7, "English");
        step(&mut app, &ctx, 1.9, vec![]);
        assert!(app.settings && lang::now() == 1);
        press(&mut app, &ctx, 2.0, "Close");
        assert!(!app.settings);
        assert_eq!(cyrillic(&labels(&mut app, &ctx, 2.5)), Vec::<String>::new());
        app.active = true;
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
        std::fs::write(dir.join("c/.viewer.ini"), "[1.jpg]\r\nstar=yes\r\n").unwrap();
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
        assert!(app.picked.is_empty(), "{:?}", app.picked);
        let at = |i: usize| pos2(340.0 + i as f32 * 188.0, 150.0);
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
        press(&mut app, &ctx, 22.0, "Убрать звёздочку");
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

        press(&mut app, &ctx, 24.1, "Отменить");
        wait(&mut app, 24.3);
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("Перенос отменён, вернулось фото: 3")));
        let marks = |app: &App| app.folders[0].photos.iter().map(|p| (file_name(&p.path), p.turns, p.starred)).collect::<Vec<_>>();
        let was = |turns, starred| [("1.jpg", turns, starred), ("2.jpg", turns, starred), ("3.jpg", turns, starred), ("4.jpg", 0, false), ("5.jpg", 0, false)].map(|(n, t, s)| (n.to_owned(), t, s)).to_vec();
        assert_eq!((marks(&app), app.folders[1].photos.len()), (was(2, false), 1));
        for (i, (turns, starred)) in [(1, false), (1, true), (1, false), (0, false)].into_iter().enumerate() {
            step(&mut app, &ctx, 24.4 + i as f64 * 0.01, key(Key::Z, Modifiers::COMMAND));
            assert_eq!((app.error.as_deref(), marks(&app)), (None, was(turns, starred)), "отмена {i}");
        }
        step(&mut app, &ctx, 24.5, key(Key::Z, Modifiers::COMMAND));
        assert!(app.error.as_deref().is_some_and(|e| e.starts_with("Отменять нечего")));
        app.rotate(&[(0, 0), (0, 1)], 1);
        app.folders[0].photos[1].turns = 3;
        app.undo(false, &ctx);
        assert_eq!((app.folders[0].photos[0].turns, app.folders[0].photos[1].turns, app.error.is_some()), (0, 3, true));
        app.folders[0].photos[1].turns = 1;
        app.rotate(&[(0, 1)], 3);
        let outside = std::env::temp_dir().join(format!("viewer-outside-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        app.rotate(&[(1, 0)], 2);
        app.place = Place::Folder(1);
        app.start_transfer(vec![dir.join("b").join("1.jpg")], true, outside.clone(), &ctx);
        wait(&mut app, 24.6);
        assert!(outside.join("1.jpg").exists() && app.folders[1].photos.is_empty(), "{:?}", app.error);
        std::fs::remove_dir_all(dir.join("b")).unwrap();
        step(&mut app, &ctx, 24.7, key(Key::Z, Modifiers::COMMAND));
        wait(&mut app, 24.8);
        assert_eq!((app.error.as_deref(), app.folders[1].photos.len(), app.folders[1].photos[0].turns), (None, 1, 2));
        assert!(dir.join("b/1.jpg").exists());
        std::fs::remove_dir_all(&outside).unwrap();
        app.rotate(&[(1, 0)], 2);
        app.place = Place::Folder(0);
        app.start_transfer(["1.jpg", "2.jpg", "3.jpg"].map(|n| dir.join("a").join(n)).to_vec(), true, dir.join("b"), &ctx);
        wait(&mut app, 24.9);
        assert_eq!((app.folders[0].photos.len(), app.folders[1].photos.len()), (2, 4));

        std::fs::create_dir(dir.join("a").join("new")).unwrap();
        app.place = Place::Folder(1);
        app.selected = 0;
        let one = paths(&app);
        app.start_transfer(one.clone(), false, dir.join("a").join("new"), &ctx);
        wait(&mut app, 25.0);
        assert_eq!((app.error.as_deref(), app.folders.len(), paths(&app)), (None, 3, one));
        assert!(app.undo.is_empty(), "после копии Ctrl+Z не трогает прежний перенос");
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
        let (dir, mut app) = library("crop", &["1.png"], &ctx);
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
    fn red_eye_click_and_undo() {
        let ctx = Context::default();
        let (dir, mut app) = library("eyes", &["1.png"], &ctx);
        let path = dir.join("1.png");
        let mut photo = ColorImage::filled([300, 200], Color32::from_rgb(214, 160, 135));
        for (x, y) in (140..=160).flat_map(|x| (90..=110).map(move |y| (x, y))).filter(|(x, y)| (*x as i32 - 150).pow(2) + (*y as i32 - 100).pow(2) <= 64) {
            photo[(x, y)] = Color32::from_rgb(205, 48, 58);
        }
        overwrite(&path, &image::encode(&photo, false, &path).unwrap());
        app.images.cache.clear();
        step(&mut app, &ctx, 1.0, key(Key::E, Modifiers::NONE));
        while !labels(&mut app, &ctx, 1.5).iter().any(|l| l == "Рамка обрезки") {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        press(&mut app, &ctx, 2.0, "Свет и цвет");
        press(&mut app, &ctx, 3.0, "Красные глаза");
        let center = pos2((1200.0 - 280.0) / 2.0, 48.0 + (800.0 - 48.0) / 2.0);
        click(&mut app, &ctx, 4.0, center + vec2(60.0, 0.0));
        step(&mut app, &ctx, 4.2, vec![]);
        assert!(app.error.as_deref().is_some_and(|e| e.starts_with("Красного зрачка здесь не видно")));
        click(&mut app, &ctx, 5.0, center + vec2(3.0, 2.0));
        step(&mut app, &ctx, 5.2, key(Key::S, Modifiers::COMMAND));
        press(&mut app, &ctx, 6.0, "Отдельной копией");
        while app.edit.is_some() {
            step(&mut app, &ctx, 7.0, vec![]);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let saved = image::full(&app.selected_path().unwrap(), 0, None).unwrap();
        assert_eq!((saved[(150, 100)], saved[(20, 20)]), (Color32::from_rgb(53, 48, 58), photo[(20, 20)]));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn splits_a_scan() {
        let ctx = Context::default();
        let (dir, mut app) = library("scan", &["лист.jpg"], &ctx);
        let photos = [(pos2(300.0, 260.0), vec2(400.0, 280.0), 4.0), (pos2(800.0, 280.0), vec2(300.0, 420.0), -7.0)];
        let sheet = scans::sheet_of([1100, 600], Color32::from_rgb(250, 249, 246), &photos);
        let bytes = image::encode(&sheet, true, &dir.join("лист.jpg")).unwrap();
        overwrite(&dir.join("лист.jpg"), &bytes);
        app.start_scans((0, 0), &ctx);
        for _ in 0..1000 {
            if labels(&mut app, &ctx, 1.0).iter().any(|l| l == "Сохранить фото: 2") {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        press(&mut app, &ctx, 2.0, "Сохранить фото: 2");
        for _ in 0..1000 {
            step(&mut app, &ctx, 3.0, vec![]);
            if app.scans.is_none() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.scans.is_none() && app.error.is_none() && app.folders[0].photos.len() == 3);
        let first = image::full(&dir.join("лист (фото).jpg"), 0, None).unwrap().size;
        let second = image::full(&dir.join("лист (фото 2).jpg"), 0, None).unwrap().size;
        assert!(first[0].abs_diff(396) < 10 && first[1].abs_diff(276) < 10 && second[0].abs_diff(296) < 10 && second[1].abs_diff(416) < 10, "{first:?} {second:?}");
        assert_eq!(std::fs::read(dir.join("лист.jpg")).unwrap(), bytes);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    #[ignore]
    fn big_archive() {
        use std::time::Instant;
        let root = PathBuf::from(std::env::var("VIEWER_ARCHIVE").expect("VIEWER_ARCHIVE: папка с большим архивом"));
        let ctx = Context::default();
        let store = std::env::temp_dir().join(format!("viewer-big-{}.tsv", std::process::id()));
        let mut time = 0.0;
        let mut frame = |app: &mut App, events: Vec<Event>| {
            time += 0.016;
            let start = Instant::now();
            step(app, &ctx, time, events);
            start.elapsed().as_secs_f64() * 1000.0
        };
        let show = |name: &str, mut all: Vec<f64>| {
            all.sort_by(f64::total_cmp);
            println!("{name}: обычно {:.1} мс, худший {:.1} мс", all[all.len() / 2], all[all.len() - 1]);
        };
        for run in ["первый запуск", "повторный запуск"] {
            println!("== {run}");
            let start = Instant::now();
            let mut app = App::new(&ctx, root.clone(), None, 160.0);
            app.store = Some(store.clone());
            app.known = timeline::load(&store);
            app.place = Place::Timeline;
            println!("сведения прочитаны: {:.2} с", start.elapsed().as_secs_f64());
            app.rescan(&ctx);
            let (mut busy, mut found) = (vec![], None);
            loop {
                busy.push(frame(&mut app, vec![]));
                if app.scan.is_none() && found.is_none() {
                    found = Some(start.elapsed().as_secs_f64());
                }
                if app.scan.is_none() && app.dates.is_none() && app.folders.iter().flat_map(|f| &f.photos).all(|p| p.date.is_some()) {
                    break;
                }
                assert!(start.elapsed().as_secs() < 900, "сведения не дочитываются");
                thread::sleep(std::time::Duration::from_millis(5));
            }
            let count: usize = app.folders.iter().map(|f| f.photos.len()).sum();
            println!("{count} фото в {} папках: найдены за {:.2} с, всё готово за {:.1} с", app.folders.len(), found.unwrap(), start.elapsed().as_secs_f64());
            show("кадр во время чтения", busy);
            let start = Instant::now();
            app.save_dates();
            println!("запись сведений: {:.0} мс", start.elapsed().as_secs_f64() * 1000.0);
            if run == "первый запуск" {
                continue;
            }
            let many = |frame: &mut dyn FnMut(&mut App, Vec<Event>) -> f64, app: &mut App, name: &str| show(name, (0..15).map(|_| frame(app, vec![])).collect());
            many(&mut frame, &mut app, "лента, покой");
            for i in 0..5 {
                app.jump = Some(i as f32 * 90_000.0);
                many(&mut frame, &mut app, "лента, прокрутка");
            }
            for row in [10.0, 23.0, 36.0, 49.0] {
                let (start, before) = (Instant::now(), app.images.cache.len());
                app.jump = Some(app.layout(count, 1200.0 - 256.0 - 24.0 - SCALE).tile * row);
                let mut all = vec![];
                loop {
                    all.push(frame(&mut app, vec![]));
                    let queue = app.images.queue.0.lock().unwrap();
                    if all.len() > 3 && queue.jobs.is_empty() && queue.in_flight.is_empty() {
                        break;
                    }
                    drop(queue);
                    thread::sleep(std::time::Duration::from_millis(5));
                }
                println!("новый экран: {} миниатюр за {:.2} с", app.images.cache.len() - before, start.elapsed().as_secs_f64());
                show("  кадр при этом", all);
                app.jump = Some(app.grid.0 + app.grid.1);
                frame(&mut app, vec![]);
                frame(&mut app, vec![]);
                let list = app.list();
                let view = app.layout(count, 1200.0 - 256.0 - 24.0 - SCALE);
                let ready = (0..list.len()).filter(|&i| (app.grid.0..app.grid.0 + app.grid.1 - view.tile).contains(&view.row_top(i)));
                let (ready, all) = ready.fold((0, 0), |n, i| (n.0 + app.images.cache.contains_key(&(app.path(list[i]), Size::Thumb)) as usize, n.1 + 1));
                println!("  следующий экран: готово сразу {ready} из {all}");
            }
            for query in ["canon", "июль 2015", "нет такого"] {
                app.query = query.into();
                many(&mut frame, &mut app, &format!("поиск «{query}»"));
                                println!("  найдено {}", app.list().len());
            }
            app.query.clear();
            app.place = Place::Starred;
            many(&mut frame, &mut app, "звёздочки");
            app.show_place(Place::Timeline);
            app.picked = app.list().iter().map(|&at| app.path(at)).collect();
            many(&mut frame, &mut app, "выбрано всё");
            app.drop_group();
            app.view(true);
            many(&mut frame, &mut app, "просмотр");
        }
        let mut app = App::new(&ctx, root, None, 160.0);
        app.store = Some(store.clone());
        while app.scan.is_some() {
            frame(&mut app, vec![]);
        }
        let count: usize = app.folders.iter().map(|f| f.photos.len()).sum();
        if count < 1000 {
            let start = Instant::now();
            app.switch_words(true);
            while app.folders.iter().flat_map(|f| &f.photos).any(|p| p.words.is_none()) {
                frame(&mut app, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
            let found = app.folders.iter().flat_map(|f| &f.photos).filter(|p| p.words.as_deref() != Some("")).count();
            println!("чтение текста: {count} фото за {:.1} с, текст нашёлся на {found}", start.elapsed().as_secs_f64());
            let start = Instant::now();
            app.show_place(Place::Twins);
            while app.twins_pending() {
                frame(&mut app, vec![]);
                thread::sleep(std::time::Duration::from_millis(5));
            }
            println!("поиск дубликатов: {count} фото за {:.1} с", start.elapsed().as_secs_f64());
            let _ = std::fs::remove_file(app.words_file().unwrap());
        }
        let _ = std::fs::remove_file(store);
    }

    #[test]
    fn opens_long_paths() {
        let base = std::env::temp_dir().join(format!("viewer-long-{}", std::process::id()));
        let deep = (0..6).fold(base.clone(), |d, i| d.join(format!("{i}{}", "папка".repeat(10))));
        std::fs::create_dir_all(&deep).unwrap();
        let path = deep.join("снимок.jpg");
        std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/dated.jpg"), &path).unwrap();
        assert!(path.as_os_str().len() > 300);
        let decoder = image::Decoder::new().unwrap();
        decoder.load(&path, 500).unwrap();
        let inside = image::inside(Some(&decoder), &path);
        assert!(inside.size[0] > 0 && inside.date.unwrap().taken);
        assert_eq!(files::long(Path::new(r"C:\1.jpg")).to_string(), r"C:\1.jpg");
        let name = "a".repeat(260);
        assert_eq!(files::long(Path::new(&format!(r"\\server\{name}"))).to_string(), format!(r"\\?\UNC\server\{name}"));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn picks_folders_and_dates() {
        let ctx = Context::default();
        let (dir, mut app) = library("pick", &["1.jpg", "a/2.jpg", "a/3.jpg", "a/x/4.jpg", "b/5.jpg"], &ctx);
        app.show_place(Place::Timeline);
        for _ in 0..500 {
            step(&mut app, &ctx, 0.5, vec![]);
            if app.dates.is_none() && app.folders.iter().flat_map(|f| &f.photos).all(|p| p.date.is_some()) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let dates = ["2020:05:01", "2020:05:01", "2020:05:02", "2020:05:01", "2019:01:01"];
        for (photo, date) in app.folders.iter_mut().flat_map(|f| &mut f.photos).zip(dates) {
            photo.date = Some(Date { text: format!("{date} 10:00:00"), taken: true });
        }
        let names = |app: &App| {
            let mut all: Vec<_> = app.targets(&app.list()).into_iter().map(|at| file_name(&app.path(at))).collect();
            all.sort();
            all.join(" ")
        };
        app.show_place(Place::Timeline);
        let month = format!("Выбрать всё: {}", library::month_title("2020:05"));
        press(&mut app, &ctx, 1.0, &month);
        assert_eq!(names(&app), "1.jpg 2.jpg 3.jpg 4.jpg");
        press(&mut app, &ctx, 2.0, &month);
        assert!(app.picked.is_empty(), "{:?}", app.picked);
        let at = |app: &App, name: &str| app.list().into_iter().find(|&at| file_name(&app.path(at)) == name).unwrap();
        app.pick_like(at(&app, "2.jpg"), true);
        assert_eq!(names(&app), "1.jpg 2.jpg 4.jpg");
        app.pick_like(at(&app, "2.jpg"), false);
        assert_eq!(names(&app), "2.jpg 3.jpg");
        app.pick_like(at(&app, "4.jpg"), false);
        step(&mut app, &ctx, 2.5, vec![]);
        assert_eq!(names(&app), "4.jpg");

        app.go_home(at(&app, "4.jpg"));
        assert!(app.at_home(app.list()[0].0) && !app.viewing);
        assert_eq!(app.selected_path(), Some(dir.join("a/x/4.jpg")));
        app.show_place(Place::Timeline);
        app.select(Some(dir.join("a/3.jpg")));
        app.view(true);
        press(&mut app, &ctx, 2.7, "a");
        assert_eq!((app.viewing, app.selected_path()), (false, Some(dir.join("a/3.jpg"))));

        app.show_place(Place::Folder(app.folders.iter().position(|f| f.path.ends_with("b")).unwrap()));
        app.hide_folder(dir.join("a"), &ctx);
        step(&mut app, &ctx, 4.0, vec![]);
        assert_eq!((app.folders.len(), names(&app).as_str()), (2, "5.jpg"));
        app.rescan(&ctx);
        while app.scan.is_some() {
            step(&mut app, &ctx, 5.0, vec![]);
        }
        assert_eq!(app.folders.len(), 2);
        app.unhide_folder(&dir.join("a"), &ctx);
        assert_eq!((app.folders.len(), names(&app).as_str()), (4, "1.jpg"));
        press(&mut app, &ctx, 6.0, "Скрыть папку «a»");
        assert_eq!(app.folders.len(), 2);
        press(&mut app, &ctx, 7.0, "Вернуть");
        assert_eq!((app.folders.len(), app.reach.hidden.len()), (4, 0));
        press(&mut app, &ctx, 8.0, "Скрыть папку «a»");
        assert!(!app.reach.covers(&dir.join("a/x")) && dir.join("a/2.jpg").exists());
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn cloud_files_stay_in_the_cloud() {
        let ctx = Context::default();
        let (dir, app) = library("cloud", &["1.jpg"], &ctx);
        let path = dir.join("1.unknown");
        std::fs::copy(dir.join("1.jpg"), &path).unwrap();
        let decoder = image::Decoder::new().unwrap();
        assert!(decoder.thumbnail(&path, 256).is_ok());
        assert!(std::process::Command::new("attrib").arg("+O").arg(&path).status().unwrap().success());
        assert!(files::in_cloud(&path) && decoder.thumbnail(&path, 256).is_err());
        assert!(files::cloud_app(&path).is_none() && formats::why(&path).starts_with("Файл в облаке"));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn busy_photo_is_read_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let ctx = Context::default();
        let (dir, mut app) = library("busy", &["1.jpg", "2.jpg"], &ctx);
        app.store = Some(dir.join("photos.tsv"));
        let log = |dir: &Path| std::fs::read_to_string(dir.join("text.tsv")).unwrap_or_default();
        let mut time = 0.0;
        let mut read = |app: &mut App| {
            app.switch_words(true);
            for _ in 0..2000 {
                time += 0.02;
                step(app, &ctx, time, vec![]);
                if !app.words.on || app.folders[0].photos.iter().all(|p| p.words.is_some()) {
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("1.jpg")).unwrap();
        read(&mut app);
        if app.words.on {
            assert!(log(&dir).contains("2.jpg") && !log(&dir).contains("1.jpg"));
            drop(lock);
            read(&mut app);
            assert!(log(&dir).contains("1.jpg"));
        }
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn video_stays_video() {
        let ctx = Context::default();
        let (dir, mut app) = library("video", &["1.jpg", "2.mp4", "3.jpg"], &ctx);
        assert_eq!(app.folders[0].photos.len(), 3);
        app.active = true;
        app.selected = 1;
        app.start_edit((0, 1), &ctx);
        assert!(app.edit.is_none() && app.error.take().is_some());
        press(&mut app, &ctx, 1.0, "Ещё");
        let menu = labels(&mut app, &ctx, 1.5);
        assert!(menu.iter().any(|l| l == "Переименовать") && !menu.iter().any(|l| l == "Печать" || l == "Убрать фон" || l == "Править"), "{menu:?}");
        step(&mut app, &ctx, 2.0, key(Key::Escape, Modifiers::NONE));
        app.selected = 0;
        app.start_show(&ctx);
        step(&mut app, &ctx, 2.5, vec![]);
        step(&mut app, &ctx, 3.0, key(Key::ArrowRight, Modifiers::NONE));
        assert_eq!(app.selected, 2);
        files::keep_awake(false);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn this_day_and_words() {
        let ctx = Context::default();
        let (dir, mut app) = library("day", &["1.jpg", "2.jpg", "3.jpg"], &ctx);
        let wait = |app: &mut App, time: f64| for _ in 0..1000 {
            step(app, &ctx, time, vec![]);
            if app.dates.is_none() && app.words.left == 0 && app.folders[0].photos.iter().all(|p| p.date.is_some() && (!app.words.on || p.words.is_some())) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        app.show_place(Place::Timeline);
        wait(&mut app, 0.5);
        assert!(app.day.is_empty());
        let today = safety::today();
        let year: i32 = today[..4].parse().unwrap();
        for (p, back) in [(0, 4), (1, 0), (2, 8)] {
            app.folders[0].photos[p].fixed = Some(format!("{:04}{}", year - back, &today[4..]));
            app.folders[0].photos[p].index();
        }
        app.restack();
        press(&mut app, &ctx, 1.0, "Посмотреть");
        assert!(app.place == Place::Day);
        assert_eq!(app.list(), [(0, 0), (0, 2)]);
        press(&mut app, &ctx, 2.0, "Все фото");
        press(&mut app, &ctx, 2.5, "Скрыть до завтра");
        assert!(!labels(&mut app, &ctx, 3.0).iter().any(|l| l == "Посмотреть"));
        app.switch_words(true);
        wait(&mut app, 3.5);
        assert!(app.words.seen.len() == 3 && app.folders[0].photos.iter().all(|p| p.words.is_some()));
        app.folders[0].photos[1].words = Some("Кассовый чек".into());
        app.folders[0].photos[1].index();
        app.query = "чек".into();
        assert_eq!(app.list(), [(0, 1)]);
        app.switch_words(false);
        assert!(app.list().is_empty());
        app.query.clear();
        app.copy_words((0, 0), &ctx);
        for _ in 0..1000 {
            step(&mut app, &ctx, 4.0, vec![]);
            if !app.words.copying() {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.info.is_some() && app.error.is_none());
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn import_backup_and_check() {
        let ctx = Context::default();
        let (dir, mut app) = library("safety", &["архив/1.jpg", "card/DCIM/2.jpg", "disk/x.jpg"], &ctx);
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        overwrite(&dir.join("card/DCIM/2.jpg"), &std::fs::read(data.join("dated.jpg")).unwrap());
        let photo = std::fs::read(data.join("photo.jpg")).unwrap();
        overwrite(&dir.join("архив/1.jpg"), &photo[..photo.len() / 2]);
        app.root = dir.join("архив");
        app.rescan(&ctx);
        let wait = |app: &mut App, time: f64| for _ in 0..1000 {
            step(app, &ctx, time, vec![]);
            if app.job.is_none() && app.scan.is_none() && app.check.is_none() && app.import.as_ref().is_none_or(|i| i.ready()) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        wait(&mut app, 0.5);
        app.devices.found = Some(vec![import::Source { id: dir.join("card").to_string_lossy().into_owned(), name: "CANON".into(), phone: false }]);
        press(&mut app, &ctx, 1.0, "CANON");
        wait(&mut app, 1.5);
        press(&mut app, &ctx, 2.0, "Импортировать");
        wait(&mut app, 2.5);
        assert!(app.error.is_none() && app.info.is_some(), "{:?}", app.error);
        assert!(dir.join("архив/2019/2019-02-03/2.jpg").exists());
        app.backup = Some(dir.join("disk"));
        press(&mut app, &ctx, 3.0, "Настройки");
        press(&mut app, &ctx, 3.5, "Скопировать");
        wait(&mut app, 4.0);
        assert!(!app.settings && app.error.is_none() && app.backup_done.is_some());
        assert!(dir.join("disk/архив/2019/2019-02-03/2.jpg").exists() && dir.join("disk/архив/1.jpg").exists());
        app.rescan(&ctx);
        wait(&mut app, 4.5);
        press(&mut app, &ctx, 5.0, "Настройки");
        press(&mut app, &ctx, 5.5, "Проверить");
        wait(&mut app, 6.0);
        press(&mut app, &ctx, 6.5, "Показать");
        assert!(app.place == Place::Damaged);
        assert_eq!(app.list().iter().map(|&at| file_name(&app.path(at))).collect::<Vec<_>>(), ["1.jpg"]);
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn fixes_dates() {
        let ctx = Context::default();
        let (dir, mut app) = library("dates-fix", &["1.jpg", "2.jpg", "3.jpg"], &ctx);
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        for name in ["1.jpg", "2.jpg"] {
            overwrite(&dir.join(name), &std::fs::read(data.join("dated.jpg")).unwrap());
        }
        app.rescan(&ctx);
        let read = |app: &mut App, time| for _ in 0..500 {
            step(app, &ctx, time, vec![]);
            if app.scan.is_none() && app.dates.is_none() && app.folders[0].photos.iter().all(|p| p.date.is_some()) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        let texts = |app: &App| app.folders[0].photos[..2].iter().map(|p| p.date.as_ref().unwrap().text.clone()).collect::<Vec<_>>().join(", ");
        read(&mut app, 0.5);
        assert_eq!(texts(&app), "2019:02:03 04:05:06, 2019:02:03 04:05:06");
        let fix = |app: &mut App, time: f64, group: &[(usize, usize)], text: &str, one: bool| {
            app.ask_date(group);
            step(app, &ctx, time, vec![]);
            step(app, &ctx, time + 0.1, vec![Event::Text(text.into())]);
            if one {
                press(app, &ctx, time + 0.3, "Поставить всем одну дату");
            }
            press(app, &ctx, time + 0.5, "Исправить");
            assert!(app.date_dialog.is_none() && app.error.is_none());
        };
        fix(&mut app, 1.0, &[(0, 0)], "03.02.2019 05:05:06", false);
        fix(&mut app, 2.0, &[(0, 0), (0, 1)], "04.02.2019 05:05:06", false);
        assert_eq!(texts(&app), "2019:02:04 05:05:06, 2019:02:04 04:05:06");
        app.undo(false, &ctx);
        assert_eq!(texts(&app), "2019:02:03 05:05:06, 2019:02:03 04:05:06");
        fix(&mut app, 3.0, &[(0, 1), (0, 2)], "1985", true);
        app.query = "1985".into();
        assert_eq!(app.list().len(), 2);
        app.query.clear();
        app.rescan(&ctx);
        read(&mut app, 4.0);
        assert_eq!(texts(&app), "2019:02:03 05:05:06, 1985:01:01 00:00:00");
        app.ask_date(&[(0, 0), (0, 1)]);
        press(&mut app, &ctx, 5.0, "Вернуть дату из файла");
        assert_eq!(texts(&app), "2019:02:03 04:05:06, 2019:02:03 04:05:06");
        assert_eq!(std::fs::read(dir.join("1.jpg")).unwrap(), std::fs::read(data.join("dated.jpg")).unwrap());
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn tags_and_search() {
        let ctx = Context::default();
        let (dir, mut app) = library("tags", &["a/1.jpg", "a/2.jpg", "b/3.jpg"], &ctx);
        let names = |app: &App| app.list().iter().map(|&at| file_name(&app.path(at))).collect::<Vec<_>>().join(" ");
        let read = |app: &mut App, time| for _ in 0..500 {
            step(app, &ctx, time, vec![]);
            if app.dates.is_none() && app.folders.iter().flat_map(|f| &f.photos).all(|p| p.date.is_some()) {
                break;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        app.show_place(Place::Timeline);
        app.details_open = true;
        read(&mut app, 0.5);
        app.change_tags(&[(0, 0), (1, 0)], &tags::split(" Море ; лето,море"), "");
        press(&mut app, &ctx, 1.0, "Добавить метку");
        step(&mut app, &ctx, 1.2, vec![Event::Text("Дом у реки".into())]);
        step(&mut app, &ctx, 1.3, key(Key::Enter, Modifiers::NONE));
        assert!(!app.viewing && app.tag.is_empty() && app.error.is_none());
        app.query = "море лето".into();
        assert_eq!(names(&app), "1.jpg 3.jpg");
        app.query = "у реки".into();
        assert_eq!(app.list().len(), 1);
        app.query.clear();
        app.change_tags(&[(1, 0)], &[], "лето");
        assert_eq!(app.folders[1].photos[0].tags(), "Море");
        app.undo(false, &ctx);
        assert_eq!(app.folders[1].photos[0].tags(), "Море,лето");
        app.rescan(&ctx);
        while app.scan.is_some() {
            step(&mut app, &ctx, 2.0, vec![]);
        }
        app.query = "ЛЕТО".into();
        read(&mut app, 3.0);
        assert_eq!(names(&app), "1.jpg 3.jpg");
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn caption_is_typed_and_kept() {
        let ctx = Context::default();
        let (dir, mut app) = library("caption", &["1.jpg", "2.jpg"], &ctx);
        app.details_open = true;
        let ready = |app: &mut App, time| while !labels(app, &ctx, time).iter().any(|l| l == "Подпись") {
            thread::sleep(std::time::Duration::from_millis(5));
        };
        ready(&mut app, 0.5);
        press(&mut app, &ctx, 1.0, "Подпись");
        step(&mut app, &ctx, 1.2, vec![Event::Text("Дом  у реки".into())]);
        step(&mut app, &ctx, 1.3, key(Key::Enter, Modifiers::NONE));
        assert_eq!((app.caption_of((0, 0)).as_str(), app.viewing, app.caption.is_none()), ("Дом у реки", false, true));
        step(&mut app, &ctx, 1.4, key(Key::Enter, Modifiers::NONE));
        assert!(app.viewing);
        press(&mut app, &ctx, 2.0, "Подпись");
        step(&mut app, &ctx, 2.2, vec![Event::Text(" лишнее".into())]);
        step(&mut app, &ctx, 2.3, key(Key::Escape, Modifiers::NONE));
        assert_eq!((app.viewing, app.caption_of((0, 0)).as_str(), app.caption.as_ref().map(|c| c.text.clone())), (true, "Дом у реки", None));
        press(&mut app, &ctx, 3.0, "Подпись");
        step(&mut app, &ctx, 3.2, vec![Event::Text("!".into())]);
        app.selected = 1;
        step(&mut app, &ctx, 3.3, vec![]);
        app.rescan(&ctx);
        while app.scan.is_some() {
            step(&mut app, &ctx, 4.0, vec![]);
        }
        let caption = app.caption_of((0, 0));
        assert!(caption.contains('!') && caption.contains("реки") && app.caption_of((0, 1)).is_empty(), "{caption}");
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn albums_across_folders() {
        let ctx = Context::default();
        let (dir, mut app) = library("album", &["a/1.jpg", "a/2.jpg", "b/3.jpg"], &ctx);
        let names = |app: &App| app.list().iter().map(|&at| file_name(&app.path(at))).collect::<Vec<_>>().join(" ");
        assert!(!labels(&mut app, &ctx, 0.5).iter().any(|l| l == "Альбомы"));
        app.ask_album(&[(0, 1), (1, 0)]);
        step(&mut app, &ctx, 1.0, vec![]);
        step(&mut app, &ctx, 1.1, vec![Event::Text("Крым".into())]);
        press(&mut app, &ctx, 2.0, "Создать");
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("В альбоме «Крым» новых фото: 2")));
        let list = app.album_list();
        assert_eq!((list.len(), list[0].1.as_str(), list[0].2), (1, "Крым", 2));
        press(&mut app, &ctx, 3.0, "Крым");
        assert!(app.place == Place::Album(albums::id(&list[0].0)) && names(&app) == "2.jpg 3.jpg");
        app.ask_album(&[(0, 0)]);
        step(&mut app, &ctx, 4.0, vec![]);
        step(&mut app, &ctx, 4.1, vec![Event::Text("крым".into())]);
        press(&mut app, &ctx, 5.0, "Создать");
        assert_eq!((names(&app).as_str(), app.album_list().len()), ("1.jpg 2.jpg 3.jpg", 1));
        app.remove_from_album(&[(1, 0)], &list[0].0);
        assert_eq!(names(&app), "1.jpg 2.jpg");
        app.undo(false, &ctx);
        assert_eq!(names(&app), "1.jpg 2.jpg 3.jpg");
        app.ask_album_name(&list[0].0);
        step(&mut app, &ctx, 6.0, vec![]);
        step(&mut app, &ctx, 6.1, vec![Event::Text("Море".into())]);
        press(&mut app, &ctx, 7.0, "Сохранить");
        app.rescan(&ctx);
        while app.scan.is_some() {
            step(&mut app, &ctx, 8.0, vec![]);
        }
        assert_eq!((app.album_list()[0].1.as_str(), names(&app).as_str()), ("Море", "1.jpg 2.jpg 3.jpg"));
        app.delete_album(&list[0].0);
        assert!(app.album_list().is_empty() && app.place == Place::Timeline && dir.join("a/1.jpg").exists());
        app.undo(false, &ctx);
        assert_eq!((app.album_list()[0].1.as_str(), app.album_list()[0].2), ("Море", 3));
        drop(app);
        clean_up(&dir);
    }

    #[test]
    fn cuts_out_and_saves_png() {
        let ctx = Context::default();
        let (dir, mut app) = library("cut", &["1.png"], &ctx);
        let path = dir.join("1.png");
        let mut photo = ColorImage::filled([300, 200], Color32::from_rgb(60, 120, 170));
        for (x, y) in (120..180).flat_map(|x| (70..130).map(move |y| (x, y))) {
            photo[(x, y)] = Color32::from_rgb(200, 90, 40);
        }
        overwrite(&path, &image::encode(&photo, false, &path).unwrap());
        app.images.cache.clear();
        step(&mut app, &ctx, 1.0, key(Key::ArrowRight, Modifiers::NONE));
        app.start_cutout((0, 0), &ctx);
        while !labels(&mut app, &ctx, 1.5).iter().any(|l| l == "Фото без фона") {
            thread::sleep(std::time::Duration::from_millis(10));
        }
        let center = pos2(600.0, 48.0 + 16.0 + (800.0 - 48.0 - 32.0 - 60.0) / 2.0);
        let button = |pos, pressed| vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }];
        let (from, to) = (center - vec2(60.0, 60.0), center + vec2(60.0, 60.0));
        step(&mut app, &ctx, 2.0, vec![Event::PointerMoved(from)]);
        step(&mut app, &ctx, 2.1, button(from, true));
        step(&mut app, &ctx, 2.2, vec![Event::PointerMoved(center)]);
        step(&mut app, &ctx, 2.3, vec![Event::PointerMoved(to)]);
        step(&mut app, &ctx, 2.4, button(to, false));
        for _ in 0..1000 {
            step(&mut app, &ctx, 3.0, vec![]);
            thread::sleep(std::time::Duration::from_millis(10));
            if app.cutout.as_ref().unwrap().ready() {
                break;
            }
        }
        assert!(app.cutout.as_ref().unwrap().ready());
        press(&mut app, &ctx, 4.0, "Сохранить");
        while app.cutout.is_some() {
            step(&mut app, &ctx, 5.0, vec![]);
            thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!((app.error.as_deref(), app.info.as_deref()), (None, Some("Сохранено: 1 (без фона).png")));
        let saved = image::full(&app.selected_path().unwrap(), 0, None).unwrap();
        assert_eq!((saved.size, saved[(150, 100)], saved[(10, 10)].a(), saved[(110, 100)].a()), ([300, 200], photo[(150, 100)], 0, 0));
        app.start_cutout((0, 0), &ctx);
        step(&mut app, &ctx, 6.0, key(Key::Escape, Modifiers::NONE));
        assert!(app.cutout.is_none(), "без рамки выходит сразу");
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
        app.active = true;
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
            let canvas = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
            shell::above_pill(canvas).center()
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
        press(&mut app, &ctx, 2.2, "Цвет");
        press(&mut app, &ctx, 2.5, "Чёрный");
        drag(&mut app, 3.0, vec2(-100.0, -50.0), vec2(100.0, -50.0));
        press(&mut app, &ctx, 4.0, "Фигуры");
        press(&mut app, &ctx, 4.2, "Прямоугольник");
        press(&mut app, &ctx, 4.4, "Цвет");
        press(&mut app, &ctx, 4.6, "Белый");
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
        let ini = std::fs::read_to_string(dir.join(".viewer.ini")).unwrap();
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
        app.active = true;
        checked(&mut app, 4);
        assert!(!labels(&mut app, &ctx, 0.1).iter().any(|l| l.starts_with("Починить")));
        checked(&mut app, 1);
        step(&mut app, &ctx, 0.2, vec![]);
        assert!(labels(&mut app, &ctx, 0.2).iter().any(|l| l == "Починить"));
        app.selected = 4;
        let run = |app: &mut App, time: f64| {
            step(app, &ctx, time, vec![]);
            step(app, &ctx, time + 0.1, vec![]);
            app.start_repair(0, None, &ctx);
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

        let second = pos2(530.0, 150.0);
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

        for (i, turns) in [1, 2, 3].into_iter().enumerate() {
            press(&mut app, &ctx, 9.0 + i as f64 * 0.15, "Повернуть вправо");
            assert_eq!(app.folders[0].photos[1].turns, turns, "нажатие {i}");
        }
        press(&mut app, &ctx, 10.0, "Ещё");
        press(&mut app, &ctx, 10.3, "Повернуть влево");
        assert_eq!(app.folders[0].photos[1].turns, 2);
        app.rotate(&[(0, 1)], 1);
        for (modifiers, turns) in [(Modifiers::COMMAND, 0), (Modifiers::COMMAND | Modifiers::SHIFT, 3)] {
            let event = Event::Key { key: Key::R, physical_key: None, pressed: true, repeat: false, modifiers };
            let input = RawInput { time: Some(11.0), events: vec![event], modifiers, ..Default::default() };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
            assert_eq!(app.folders[0].photos[1].turns, turns);
        }
        let ini = std::fs::read_to_string(dir.join(".viewer.ini")).unwrap();
        assert!(ini.contains("[1.bmp]\r\nrotate=rotate(3)\r\n"), "{ini}");
        clean_up(&dir);
    }
}
