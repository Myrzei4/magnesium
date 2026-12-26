use crate::{
    file_name, files, image,
    lang::{tf, tr},
    sketch::{self, Stamp},
    App, Place,
};
use eframe::egui::{ColorImage, Context};
use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc, Arc, Mutex,
    },
    thread,
};

const COLORS: usize = 4 * 4 * 3;
const SIDE: usize = 16;
const NEAR: (u32, u32) = (10, 20);
const SAME: (u32, u32) = (3, 60);

type Print = [u8; COLORS + SIDE * SIDE];

fn print(image: &ColorImage) -> Print {
    let [w, h] = image.size;
    let mean = |x: usize, y: usize, side: usize| {
        let span = |i: usize, len: usize| (i * len / side).min(len - 1)..((i + 1) * len / side).clamp(i * len / side + 1, len.max(i * len / side + 1));
        let (mut sum, mut n) = ([0u32; 3], 0);
        for y in span(y, h) {
            for p in &image.pixels[y.min(h - 1) * w..][span(x, w)] {
                sum = [sum[0] + p.r() as u32, sum[1] + p.g() as u32, sum[2] + p.b() as u32];
                n += 1;
            }
        }
        sum.map(|s| s as f32 / n.max(1) as f32)
    };
    let mut out = [0; COLORS + SIDE * SIDE];
    for i in 0..16 {
        for (c, v) in mean(i % 4, i / 4, 4).into_iter().enumerate() {
            out[i * 3 + c] = v as u8;
        }
    }
    let gray: Vec<f32> = (0..SIDE * SIDE).map(|i| mean(i % SIDE, i / SIDE, SIDE)).map(|[r, g, b]| r * 0.299 + g * 0.587 + b * 0.114).collect();
    let middle = gray.iter().sum::<f32>() / gray.len() as f32;
    let spread = (gray.iter().map(|v| (v - middle).powi(2)).sum::<f32>() / gray.len() as f32).sqrt();
    for (out, v) in out[COLORS..].iter_mut().zip(&gray) {
        *out = (128.0 + (v - middle) / spread.max(6.0) * 40.0) as u8;
    }
    out
}

fn near(a: &Print, b: &Print) -> bool {
    let differ = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b) as u32).sum::<u32>();
    let color = differ(&a[..COLORS], &b[..COLORS]);
    if color > SAME.1 * COLORS as u32 {
        return false;
    }
    let shape = differ(&a[COLORS..], &b[COLORS..]);
    [NEAR, SAME].iter().any(|n| shape <= n.0 * (SIDE * SIDE) as u32 && color <= n.1 * COLORS as u32)
}

#[derive(Clone)]
struct Known {
    stamp: Stamp,
    print: Option<Box<Print>>,
    pixels: u64,
    content: Option<u64>,
}

type Memory = Arc<Mutex<HashMap<PathBuf, Known>>>;

#[derive(Clone)]
struct Twin {
    path: PathBuf,
    class: usize,
    stamp: Stamp,
    pixels: u64,
}

enum News {
    Done(usize),
    Groups(Vec<Vec<Twin>>),
}

#[derive(Default)]
pub struct Twins {
    memory: Memory,
    wanted: bool,
    job: Option<(mpsc::Receiver<News>, usize, usize)>,
    groups: Vec<Vec<Twin>>,
    places: HashMap<PathBuf, (usize, usize)>,
}

fn bytes(stamp: Stamp) -> u64 {
    stamp.map_or(0, |s| s.1)
}

fn look(path: &Path, stamp: Stamp, decoder: Option<&image::Decoder>) -> Known {
    let small = decoder.and_then(|d| d.thumbnail(path, crate::THUMB_SIDE).ok()).filter(|i| !i.pixels.is_empty());
    let pixels = decoder.and_then(|d| d.size(path).ok()).map_or(0, |[w, h]| w as u64 * h as u64);
    Known { stamp, print: small.map(|i| Box::new(print(&i))), pixels, content: None }
}

fn content(path: &Path) -> Option<u64> {
    let mut hash = DefaultHasher::new();
    hash.write(&std::fs::read(path).ok()?);
    Some(hash.finish())
}

fn spread(count: usize, threads: usize, work: impl Fn(&mut dyn Iterator<Item = usize>) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| work(&mut std::iter::from_fn(|| Some(next.fetch_add(1, Relaxed)).filter(|i| *i < count))));
        }
    });
}

fn search(paths: &[PathBuf], memory: &Memory, tx: &mpsc::Sender<News>, ctx: &Context) -> Option<Vec<Vec<Twin>>> {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    let (done, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    let tell = |n| {
        if tx.send(News::Done(n)).is_err() {
            stop.store(true, Relaxed);
        }
        ctx.request_repaint();
    };
    let found = Mutex::new(vec![None; paths.len()]);
    spread(paths.len(), cores.min(4), |jobs| {
        let decoder = image::Decoder::new().ok();
        for i in jobs.take_while(|_| !stop.load(Relaxed)) {
            let path = &paths[i];
            if !files::in_cloud(path) {
                let stamp = sketch::stamp(path);
                let known = memory.lock().unwrap().get(path).filter(|k| k.stamp == stamp).cloned();
                let known = known.unwrap_or_else(|| look(path, stamp, decoder.as_ref()));
                memory.lock().unwrap().insert(path.clone(), known.clone());
                found.lock().unwrap()[i] = Some(known);
            }
            tell(done.fetch_add(1, Relaxed) + 1);
        }
    });
    let mut all: Vec<(&PathBuf, Known)> = paths.iter().zip(found.into_inner().unwrap()).filter_map(|(p, k)| Some((p, k?))).filter(|x| bytes(x.1.stamp) > 0).collect();

    let mut sizes = HashMap::<u64, usize>::new();
    all.iter().for_each(|x| *sizes.entry(bytes(x.1.stamp)).or_default() += 1);
    let read = Mutex::new(vec![]);
    spread(all.len(), cores.min(4), |jobs| {
        for i in jobs.take_while(|_| !stop.load(Relaxed)) {
            if sizes[&bytes(all[i].1.stamp)] > 1 && all[i].1.content.is_none() {
                let content = content(all[i].0);
                read.lock().unwrap().push((i, content));
                tell(paths.len());
            }
        }
    });
    for (i, content) in read.into_inner().unwrap() {
        all[i].1.content = content;
        memory.lock().unwrap().insert(all[i].0.clone(), all[i].1.clone());
    }
    let mut same = HashMap::new();
    let classes: Vec<usize> = all.iter().enumerate().map(|(i, x)| x.1.content.map_or(i, |c| *same.entry((bytes(x.1.stamp), c)).or_insert(i))).collect();

    // ponytail: сравнение каждого с каждым; 50 тысяч фото это секунды, на миллион нужен указатель.
    let firsts: Vec<usize> = (0..all.len()).filter(|&i| classes[i] == i).collect();
    let pairs = Mutex::new(vec![]);
    spread(firsts.len(), cores, |jobs| {
        let mut mine = vec![];
        for n in jobs.take_while(|_| !stop.load(Relaxed)) {
            let Some(a) = &all[firsts[n]].1.print else { continue };
            mine.extend(firsts[n + 1..].iter().filter(|&&j| all[j].1.print.as_ref().is_some_and(|b| near(a, b))).map(|&j| (firsts[n], j)));
            if n % 256 == 0 {
                tell(paths.len());
            }
        }
        pairs.lock().unwrap().extend(mine);
    });
    if stop.load(Relaxed) {
        return None;
    }
    let groups = gather(&classes, pairs.into_inner().unwrap());
    Some(groups.into_iter().map(|g| g.into_iter().map(|i| Twin { path: all[i].0.clone(), class: classes[i], stamp: all[i].1.stamp, pixels: all[i].1.pixels }).collect()).collect())
}

fn gather(classes: &[usize], mut pairs: Vec<(usize, usize)>) -> Vec<Vec<usize>> {
    pairs.sort_unstable();
    let mut members = HashMap::<usize, Vec<usize>>::new();
    classes.iter().enumerate().for_each(|(i, class)| members.entry(*class).or_default().push(i));
    let mut taken = HashSet::new();
    let mut groups = vec![];
    for first in (0..classes.len()).filter(|&i| classes[i] == i) {
        if !taken.insert(first) {
            continue;
        }
        let start = pairs.partition_point(|p| p.0 < first);
        let like = pairs[start..].iter().take_while(|p| p.0 == first).map(|p| p.1).filter(|j| taken.insert(*j));
        let group: Vec<usize> = std::iter::once(first).chain(like).flat_map(|c| members[&c].iter().copied()).collect();
        if group.len() > 1 {
            groups.push(group);
        }
    }
    groups
}

impl App {
    pub fn on_twins(&self) -> bool {
        self.place == Place::Twins && !self.searching()
    }

    pub fn want_twins(&mut self) {
        self.twins.wanted = true;
    }

    pub fn forget_twins(&mut self) {
        self.twins.job = None;
        (self.twins.groups, self.twins.places) = (vec![], HashMap::new());
        self.twins.wanted = self.place == Place::Twins;
    }

    pub fn run_twins(&mut self, ctx: &Context) {
        if self.twins.wanted && self.place == Place::Twins && self.scan.is_none() && self.twins.job.is_none() {
            self.twins.wanted = false;
            let paths: Vec<PathBuf> = self.folders.iter().flat_map(|f| &f.photos).map(|p| p.path.clone()).collect();
            let (tx, rx) = mpsc::channel();
            self.twins.job = Some((rx, 0, paths.len()));
            let (memory, ctx) = (self.twins.memory.clone(), ctx.clone());
            thread::spawn(move || {
                if let Some(groups) = search(&paths, &memory, &tx, &ctx) {
                    let _ = tx.send(News::Groups(groups));
                }
                drop(tx);
                ctx.request_repaint();
            });
        }
        let Some((rx, done, total)) = self.twins.job.take() else { return };
        let mut now = done;
        loop {
            match rx.try_recv() {
                Ok(News::Done(n)) => now = now.max(n),
                Ok(News::Groups(groups)) => {
                    let keep = self.selected_path();
                    self.set_groups(groups);
                    self.restack();
                    self.select(keep);
                }
                Err(mpsc::TryRecvError::Empty) => return self.twins.job = Some((rx, now, total)),
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }
    }

    fn set_groups(&mut self, mut groups: Vec<Vec<Twin>>) {
        for group in &mut groups {
            group.sort_by_cached_key(|t| (std::cmp::Reverse((t.pixels, bytes(t.stamp))), t.class, spare(&t.path)));
        }
        groups.sort_by_key(|g| !g.iter().all(|t| t.class == g[0].class));
        self.twins.places = groups.iter().enumerate().flat_map(|(g, group)| group.iter().enumerate().map(move |(i, t)| (t.path.clone(), (g, i)))).collect();
        self.twins.groups = groups;
    }

    pub fn twin_sections(&self) -> (Vec<(usize, usize)>, Vec<(usize, bool)>) {
        let mut at = HashMap::new();
        for (f, folder) in self.folders.iter().enumerate() {
            for (p, photo) in folder.photos.iter().enumerate() {
                if let Some(&(g, i)) = self.twins.places.get(&photo.path) {
                    at.insert((g, i), (f, p));
                }
            }
        }
        let (mut list, mut starts) = (vec![], vec![]);
        for (g, group) in self.twins.groups.iter().enumerate() {
            let here: Vec<_> = (0..group.len()).filter_map(|i| Some((i, *at.get(&(g, i))?))).collect();
            if here.len() > 1 {
                starts.push((list.len(), here.iter().all(|x| group[x.0].class == group[here[0].0].class)));
                list.extend(here.into_iter().map(|x| x.1));
            }
        }
        (list, starts)
    }

    pub fn extras(&self, list: &[(usize, usize)]) -> Vec<PathBuf> {
        let mut sets = HashMap::<usize, Vec<&crate::library::Photo>>::new();
        for &(f, p) in list {
            let photo = &self.folders[f].photos[p];
            if let Some(twin) = self.twin(&photo.path) {
                sets.entry(twin.class).or_default().push(photo);
            }
        }
        let mut out = vec![];
        for mut set in sets.into_values().filter(|s| s.len() > 1) {
            set.sort_by_cached_key(|p| (!p.starred, spare(&p.path)));
            out.extend(set[1..].iter().map(|p| p.path.clone()));
        }
        out
    }

    pub fn pick_extras(&mut self, list: &[(usize, usize)]) {
        let fresh: Vec<_> = list.iter().copied().filter(|&at| {
            let path = self.path(at);
            self.twin(&path).is_some_and(|t| sketch::stamp(&path) == t.stamp)
        }).collect();
        let extras = self.extras(&fresh);
        if extras.is_empty() {
            return self.say(Err(tr("Файлы изменились, нажмите F5").into()));
        }
        self.drop_group();
        self.picked = extras.into_iter().collect();
        self.settle(list);
        self.say(Ok(tr("От каждого набора одинаковых файлов один остаётся").into()));
    }

    fn twin(&self, path: &Path) -> Option<&Twin> {
        let &(g, i) = self.twins.places.get(path)?;
        Some(&self.twins.groups[g][i])
    }

    pub fn twin_label(&self, path: &Path) -> Option<String> {
        let twin = self.twin(path)?;
        let size = image::file_size(bytes(twin.stamp));
        Some(if twin.pixels == 0 { size } else { tf!("{} Мп, {}", image::number(twin.pixels as f64 / 1e6), size) })
    }

    pub fn twins_progress(&self) -> Option<(usize, usize)> {
        self.twins.job.as_ref().map(|j| (j.1, j.2))
    }

    pub fn twins_pending(&self) -> bool {
        self.twins.wanted || self.twins.job.is_some()
    }
}

fn spare(path: &Path) -> (usize, PathBuf) {
    (file_name(path).chars().count(), path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    fn picture(w: usize, h: usize, seed: f32, change: impl Fn(usize, usize, f32) -> f32) -> ColorImage {
        let pixels = (0..w * h).map(|i| {
            let (x, y) = (i % w, i / w);
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            let wave = |k: f32| 128.0 + 100.0 * ((u * (3.0 + seed * k) + seed).sin() * (v * (4.0 + seed * 2.0) + k).cos());
            let c = |k: f32| change(x, y, wave(k)).clamp(0.0, 255.0) as u8;
            Color32::from_rgb(c(1.0), c(1.3), c(1.6))
        });
        ColorImage::new([w, h], pixels.collect())
    }

    #[test]
    fn likeness() {
        let base = print(&picture(256, 192, 1.0, |_, _, v| v));
        assert!(near(&base, &print(&picture(120, 90, 1.0, |_, _, v| v))), "другой размер");
        assert!(near(&base, &print(&picture(256, 192, 1.0, |x, y, v| v + ((x * 7 + y * 13) % 17) as f32 - 8.0))), "шум");
        assert!(near(&base, &print(&picture(256, 192, 1.0, |_, _, v| v * 0.95 + 10.0))), "чуть светлее");
        assert!(near(&base, &print(&picture(256, 192, 1.0, |_, _, v| v * 0.6 + 70.0))), "бледный отпечаток");
        for seed in [2.0, 3.0, 5.0] {
            assert!(!near(&base, &print(&picture(256, 192, seed, |_, _, v| v))), "разные снимки: {seed}");
        }
        assert!(!near(&base, &print(&picture(256, 192, 1.0, |_, _, v| 255.0 - v))), "негатив");
        print(&ColorImage::filled([1, 1], Color32::RED));
        print(&ColorImage::filled([300, 3], Color32::RED));
    }

    #[test]
    fn groups_do_not_chain() {
        let groups = gather(&[0, 1, 2, 3, 3, 5, 1], vec![(1, 2), (0, 1)]);
        assert_eq!(groups, [vec![0, 1, 6], vec![3, 4]]);
    }
}
