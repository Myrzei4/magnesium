use crate::{
    file_name, files, image,
    lang::{tf, tr},
    library::{self, Folder, Photo},
    timeline::Shelf,
    App, Place,
};
use eframe::egui::{Context, Modifiers, ViewportCommand};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

fn low(path: &Path) -> PathBuf {
    path.to_string_lossy().to_lowercase().into()
}

type At = (usize, usize);
type Moved = (Vec<(PathBuf, PathBuf)>, Option<String>);

pub struct Transfer {
    rx: mpsc::Receiver<Moved>,
    files: Vec<(PathBuf, PathBuf)>,
    pub moving: bool,
    back: bool,
}

pub enum Undo {
    Marks { star: bool, marks: Vec<(PathBuf, u8, u8)> },
    Moved(Vec<(PathBuf, PathBuf)>),
}

pub fn named(paths: &[PathBuf]) -> String {
    if let [one] = paths { file_name(one) } else { tf!("{} фото", paths.len()) }
}

fn shown(photo: &Photo, star: bool) -> u8 {
    if star { photo.starred as u8 } else { photo.turns }
}

impl App {
    pub fn path(&self, (f, p): At) -> PathBuf {
        self.folders[f].photos[p].path.clone()
    }

    pub fn targets(&self, list: &[At]) -> Vec<At> {
        if self.viewing || self.picked.is_empty() {
            return list.get(self.selected).copied().into_iter().collect();
        }
        list.iter().copied().filter(|&(f, p)| self.picked.contains(&self.folders[f].photos[p].path)).collect()
    }

    pub fn drop_group(&mut self) {
        self.picked.clear();
        self.anchor = None;
    }

    pub fn settle(&mut self, list: &[At]) {
        if self.picked.is_empty() || self.viewing {
            return;
        }
        let group = self.targets(list);
        if group.len() < 2 {
            if let Some(i) = group.first().and_then(|one| list.iter().position(|x| x == one)) {
                self.selected = i;
            }
            self.drop_group();
        }
    }

    pub fn pick(&mut self, list: &[At], i: usize, keys: Modifiers) {
        self.active = true;
        let here = self.path(list[i]);
        let current = self.path(list[self.selected.min(list.len() - 1)]);
        if keys.shift {
            let from = self.anchor.take().unwrap_or(current);
            let a = list.iter().position(|&at| self.folders[at.0].photos[at.1].path == from).unwrap_or(i);
            self.picked = list[a.min(i)..=a.max(i)].iter().map(|&at| self.path(at)).collect();
            self.anchor = Some(from);
        } else if keys.command {
            self.anchor = None;
            if self.picked.is_empty() {
                self.picked.insert(current);
            }
            if !self.picked.remove(&here) {
                self.picked.insert(here);
            }
        } else {
            self.drop_group();
        }
        self.selected = i;
    }

    pub fn pick_inside(&mut self, list: &[At], hits: &[usize], base: &HashSet<PathBuf>) {
        self.anchor = None;
        self.picked = hits.iter().map(|&i| self.path(list[i])).chain(base.iter().cloned()).collect();
        if let Some(&i) = hits.last() {
            self.selected = i;
        }
    }

    fn mark(&mut self, group: &[At], star: bool, next: impl Fn(&Photo) -> u8) -> (Vec<(PathBuf, u8, u8)>, std::io::Result<()>) {
        let mut group = group.to_vec();
        group.sort_unstable();
        let mut done = vec![];
        for part in group.chunk_by(|a, b| a.0 == b.0) {
            let folder = &mut self.folders[part[0].0];
            let marks: Vec<_> = part.iter().map(|&(_, p)| (p, next(&folder.photos[p]))).collect();
            let text = |v| if star { (v > 0).then(|| "yes".into()) } else { library::turns_text(v) };
            let values: Vec<_> = marks.iter().map(|&(p, v)| (file_name(&folder.photos[p].path), text(v))).collect();
            if let Err(e) = library::set_values(&folder.path, if star { "star" } else { "rotate" }, &values) {
                return (done, Err(e));
            }
            for (p, v) in marks {
                let photo = &mut folder.photos[p];
                done.push((photo.path.clone(), shown(photo, star), v));
                if star { photo.starred = v > 0 } else { photo.turns = v }
            }
        }
        (done, Ok(()))
    }

    pub fn rotate(&mut self, group: &[At], by: u8) {
        let (marks, result) = self.mark(group, false, |p| (p.turns + by) % 4);
        self.push_undo(Undo::Marks { star: false, marks });
        self.error = result.err().map(|e| tf!("Поворот не сохранён: {}", e));
        self.zoom = 1.0;
        self.pan = Default::default();
    }

    pub fn toggle_star(&mut self, group: &[At]) {
        let on = !group.iter().all(|&(f, p)| self.folders[f].photos[p].starred);
        let (marks, result) = self.mark(group, true, |_| on as u8);
        self.push_undo(Undo::Marks { star: true, marks });
        self.error = result.err().map(|e| tf!("Звёздочка не сохранена: {}", e));
    }

    fn push_undo(&mut self, step: Undo) {
        let empty = match &step {
            Undo::Marks { marks, .. } => marks.is_empty(),
            Undo::Moved(files) => files.is_empty(),
        };
        if !empty {
            self.undo.push(step);
        }
    }

    pub fn undo(&mut self, ctx: &Context) {
        if !self.can_transfer() {
            return;
        }
        match self.undo.pop() {
            None => self.say(Err(tr("Отменять нечего. Удалённые фото можно вернуть из корзины Windows").into())),
            Some(Undo::Moved(files)) => self.run_transfer(files, true, true, ctx),
            Some(Undo::Marks { star, marks }) => {
                let old: HashMap<_, _> = marks.iter().map(|(path, old, new)| (path, (*old, *new))).collect();
                let group: Vec<At> = self.folders.iter().enumerate().flat_map(|(f, x)| x.photos.iter().enumerate().map(move |(p, x)| ((f, p), x)))
                    .filter(|(_, x)| old.get(&x.path).is_some_and(|o| o.1 == shown(x, star))).map(|(at, _)| at).collect();
                let (done, result) = self.mark(&group, star, |p| old[&p.path].0);
                self.zoom = 1.0;
                self.pan = Default::default();
                self.say(match result {
                    Err(e) => Err(if star { tf!("Звёздочка не сохранена: {}", e) } else { tf!("Поворот не сохранён: {}", e) }),
                    Ok(()) if done.len() < marks.len() => Err(tf!("Отменено не всё, фото: {} из {}. Остальные с тех пор изменились", done.len(), marks.len())),
                    Ok(()) => Ok(if star { tr("Звёздочки как прежде") } else { tr("Поворот отменён") }.into()),
                });
            }
        }
    }

    pub fn copy(&mut self, group: &[At]) {
        let paths: Vec<_> = group.iter().map(|&at| self.path(at)).collect();
        let result = files::copy(&paths, self.window).map(|_| match paths.len() {
            1 => tr("Файл скопирован, вставьте его через Ctrl+V").into(),
            n => tf!("Скопировано фото: {}. Вставьте их через Ctrl+V", n),
        });
        self.say(result.map_err(|e| tf!("Не скопировано: {}", e)));
    }

    pub fn pick_folder(&mut self, title: &'static str, ctx: &Context) {
        let (tx, rx) = mpsc::channel();
        self.picker = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            if let Some(path) = image::pick_folder(title) {
                let _ = tx.send(path);
            }
            drop(tx);
            ctx.request_repaint();
        });
    }

    pub fn can_transfer(&self) -> bool {
        self.transfer.is_none() && self.picker.is_none() && self.scan.is_none()
    }

    pub fn ask_where(&mut self, group: &[At], moving: bool, ctx: &Context) {
        self.bring = Some((group.iter().map(|&at| self.path(at)).collect(), moving));
        self.pick_folder(if moving { tr("Куда переместить фото") } else { tr("Куда скопировать фото") }, ctx);
    }

    pub fn start_transfer(&mut self, mut paths: Vec<PathBuf>, moving: bool, to: PathBuf, ctx: &Context) {
        if moving {
            paths.retain(|p| p.parent() != Some(&to));
        }
        if paths.is_empty() {
            return self.say(Err(tr("Фото уже лежат в этой папке").into()));
        }
        let files = paths.into_iter().map(|p| (p.clone(), to.join(p.file_name().unwrap_or_default()))).collect();
        self.run_transfer(files, moving, false, ctx);
    }

    fn run_transfer(&mut self, files: Vec<(PathBuf, PathBuf)>, moving: bool, back: bool, ctx: &Context) {
        (self.error, self.info) = (None, None);
        let (tx, rx) = mpsc::channel();
        self.transfer = Some(Transfer { rx, files: files.clone(), moving, back });
        let (window, ctx) = (self.window, ctx.clone());
        thread::spawn(move || {
            if back {
                files.iter().filter_map(|f| f.1.parent()).for_each(|dir| drop(std::fs::create_dir_all(dir)));
            }
            let (done, trouble) = files::transfer(&files, moving, window);
            let marks = library::carry(&done).err().map(|e| tf!("прежние отметки не перенесены: {}", e));
            let _ = tx.send((done, trouble.or(marks)));
            ctx.request_repaint();
        });
    }

    pub fn receive_transfer(&mut self, ctx: &Context) {
        let Some(job) = self.transfer.take() else { return };
        let (done, trouble) = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Disconnected) => (vec![], Some(tr("ошибка в программе").into())),
            Err(mpsc::TryRecvError::Empty) => {
                if ctx.input(|i| i.viewport().close_requested()) {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.say(Err(tr("Дождитесь конца переноса, потом закройте окно").into()));
                }
                return self.transfer = Some(job);
            }
        };
        let new: HashMap<_, _> = done.iter().cloned().collect();
        let mut photos: Vec<Photo> = self.folders.iter().flat_map(|f| &f.photos).filter_map(|p| {
            let path = new.get(&p.path)?.clone();
            Some(Photo { key: file_name(&path).to_lowercase(), path, ..p.clone() })
        }).collect();
        let dirs: HashSet<_> = done.iter().filter_map(|d| Some(d.1.parent()?.to_owned())).collect();
        if photos.len() < done.len() {
            let known: HashSet<_> = photos.iter().map(|p| p.path.clone()).collect();
            let back: HashSet<_> = done.iter().map(|d| &d.1).filter(|p| !known.contains(*p)).collect();
            photos.extend(dirs.iter().filter_map(|d| library::read_folder(d)).flat_map(|f| f.0.photos).filter(|p| back.contains(&p.path)));
        }
        if job.moving {
            self.forget(&done.iter().map(|d| d.0.clone()).collect());
        }
        if self.scan.is_some() {
            self.rescan(ctx);
        } else {
            for dir in &dirs {
                self.add(dir, photos.iter().filter(|p| p.path.parent() == Some(dir)).cloned().collect());
            }
        }
        let (count, total) = (done.len(), job.files.len());
        let place = job.files[0].1.parent().map(file_name).unwrap_or_default();
        let left = trouble.map_or(String::new(), |t| format!(": {t}"));
        self.say(match (count == total && left.is_empty(), job.moving) {
            (true, _) if job.back => Ok(tf!("Перенос отменён, вернулось фото: {}", count)),
            (false, _) if job.back => Err(tf!("Вернулось фото: {} из {}", count, total) + &left),
            (true, true) => Ok(tf!("Перемещено фото: {}, папка «{}»", count, place)),
            (true, false) => Ok(tf!("Скопировано фото: {}, папка «{}»", count, place)),
            (false, true) => Err(tf!("Перемещено фото: {} из {}", count, total) + &left),
            (false, false) => Err(tf!("Скопировано фото: {} из {}", count, total) + &left),
        });
        if job.back {
            self.push_undo(Undo::Moved(job.files.into_iter().filter(|f| !new.contains_key(&f.0) && f.0.exists()).collect()));
        } else if job.moving {
            self.push_undo(Undo::Moved(done.into_iter().map(|(old, new)| (new, old)).collect()));
            self.undo_offer = self.info.clone().or_else(|| self.error.clone());
        } else if count > 0 {
            self.undo.clear();
        }
    }

    pub fn folder_at(&mut self, dir: &Path) -> usize {
        self.folders.iter().position(|x| low(&x.path) == low(dir)).unwrap_or_else(|| {
            let at = self.folders.iter().position(|x| library::folder_order(dir, &x.path).is_lt()).unwrap_or(self.folders.len());
            self.folders.insert(at, Folder { path: dir.to_owned(), photos: vec![] });
            if let Place::Folder(i) = &mut self.place {
                *i += (*i >= at) as usize;
            }
            at
        })
    }

    fn add(&mut self, dir: &Path, photos: Vec<Photo>) {
        let (place, root) = (low(dir), low(&self.root));
        let Ok(inside) = place.strip_prefix(&root) else { return };
        if photos.is_empty() || library::hidden(inside) {
            return;
        }
        let keep = self.selected_path();
        let f = self.folder_at(dir);
        let folder = &mut self.folders[f];
        let known: HashSet<_> = folder.photos.iter().map(|p| p.path.clone()).collect();
        folder.photos.extend(photos.into_iter().filter(|p| !known.contains(&p.path)));
        folder.arrange(self.order);
        self.restack();
        self.select(keep);
    }

    pub fn forget(&mut self, gone: &HashSet<PathBuf>) {
        self.images.cache.retain(|k, _| !gone.contains(&k.0));
        let list = self.list();
        let stays = |at: &At| !gone.contains(&self.folders[at.0].photos[at.1].path);
        let selected = self.selected.min(list.len());
        let moved = list.get(selected).is_some_and(|at| !stays(at));
        self.selected = list[..selected].iter().filter(|at| stays(at)).count();
        for folder in &mut self.folders {
            folder.photos.retain(|p| !gone.contains(&p.path));
        }
        self.picked.retain(|p| !gone.contains(p));
        self.restack();
        if moved {
            self.view(self.viewing);
        }
    }
}

impl Shelf {
    pub fn inside(&self, area: eframe::egui::Rect) -> Vec<usize> {
        let column = |x: f32| (x / self.tile).floor().clamp(-1.0, self.columns as f32) as isize;
        let (left, right) = (column(area.left() + 2.0), column(area.right() - 2.0));
        let mut out = vec![];
        if self.count == 0 {
            return out;
        }
        for section in self.section_at(area.top())..=self.section_at(area.bottom()) {
            let photos = self.photos(section);
            let row = |y: f32| ((y - self.top(section) - self.head) / self.tile).floor() as isize;
            let (top, bottom) = (row(area.top() + 2.0).max(0), row(area.bottom() - 2.0).min(photos.len().div_ceil(self.columns) as isize - 1));
            for row in top..=bottom {
                for column in left.max(0)..=right.min(self.columns as isize - 1) {
                    out.extend(Some(photos.start + (row * self.columns as isize + column) as usize).filter(|i| *i < photos.end));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{pos2, Rect};

    #[test]
    fn frame_hits() {
        let shelf = Shelf::new([0, 4].into_iter(), 6, 3, 100.0, 40.0);
        let hits = |a: f32, b: f32, c: f32, d: f32| shelf.inside(Rect::from_min_max(pos2(a, b), pos2(c, d)));
        assert_eq!(hits(110.0, 50.0, 290.0, 60.0), [1, 2]);
        assert_eq!(hits(10.0, 50.0, 90.0, 300.0), [0, 3, 4]);
        assert_eq!(hits(10.0, 50.0, 101.0, 141.0), [0], "поля соседних клеток не в счёт");
        assert_eq!(hits(-50.0, -50.0, 900.0, 900.0), [0, 1, 2, 3, 4, 5]);
        assert!(hits(10.0, 5.0, 290.0, 35.0).is_empty() && hits(150.0, 150.0, 290.0, 200.0).is_empty() && hits(310.0, 50.0, 400.0, 60.0).is_empty());
        assert!(Shelf::new([0].into_iter(), 0, 3, 100.0, 0.0).inside(Rect::EVERYTHING).is_empty());
    }
}
