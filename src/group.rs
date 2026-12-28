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
    back: Option<bool>,
}

pub enum Undo {
    Marks { star: bool, marks: Vec<(PathBuf, u8, u8)> },
    Moved(Vec<(PathBuf, PathBuf)>),
    Albums(Vec<crate::albums::Change>),
    Text(&'static str, Vec<crate::tags::Change>),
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

    pub fn toggle_many(&mut self, list: &[At]) {
        let paths: Vec<_> = list.iter().map(|&at| self.path(at)).collect();
        (self.anchor, self.active) = (None, true);
        if !paths.is_empty() && paths.iter().all(|p| self.picked.contains(p)) {
            self.picked.retain(|p| !paths.contains(p));
        } else {
            self.picked.extend(paths);
        }
    }

    pub fn at_home(&self, f: usize) -> bool {
        self.place == Place::Folder(f) && !self.searching()
    }

    pub fn go_home(&mut self, at: At) {
        let path = self.path(at);
        self.show_place(Place::Folder(at.0));
        self.select(Some(path));
        (self.reveal, self.track, self.active) = (true, true, true);
    }

    pub fn pick_like(&mut self, (f, p): At, day: bool) {
        let date = |photo: &Photo| photo.date.as_ref().and_then(|d| d.text.get(..10)).map(str::to_owned);
        let mine = date(&self.folders[f].photos[p]);
        let list: Vec<_> = self.list().into_iter().filter(|&at| if day { date(&self.folders[at.0].photos[at.1]) == mine } else { at.0 == f }).collect();
        self.drop_group();
        self.toggle_many(&list);
    }

    pub fn unhide_folder(&mut self, dir: &Path, ctx: &Context) {
        self.reach.hidden.retain(|h| h != dir);
        self.watch(ctx);
        if self.scan.is_some() {
            return self.rescan(ctx);
        }
        let mut found = vec![];
        library::scan(dir, true, &self.reach, &[], &mut |folder| {
            found.push(folder);
            true
        });
        let keep = self.selected_path();
        for folder in found {
            self.refresh_folder(folder, &HashSet::new());
        }
        self.restack();
        self.select(keep);
    }

    pub fn hide_folder(&mut self, dir: PathBuf, ctx: &Context) {
        let inside: Vec<_> = self.folders.iter().filter(|f| f.path.starts_with(&dir)).flat_map(|f| &f.photos).map(|p| p.path.clone()).collect();
        self.remember();
        self.drop_group();
        self.active = false;
        self.reach.hidden.retain(|h| !h.starts_with(&dir));
        self.forget(&inside.into_iter().collect());
        let keep = self.selected_path();
        self.drop_folders(&dir, false);
        self.restack();
        self.select(keep);
        let text = tf!("Папка скрыта: {}", file_name(&dir));
        self.say(Ok(text.clone()));
        self.offer = Some((text, crate::Offer::Hidden(dir.clone())));
        self.reach.hidden.push(dir);
        self.watch(ctx);
        if self.scan.is_some() {
            self.rescan(ctx);
        }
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
                if star { photo.starred = v > 0 } else { (photo.turns, photo.words) = (v, None) }
            }
        }
        (done, Ok(()))
    }

    pub fn has_video(&self, group: &[At]) -> bool {
        group.iter().any(|&(f, p)| library::is_video(&self.folders[f].photos[p].path))
    }

    pub fn no_video(&mut self, group: &[At]) -> bool {
        let video = self.has_video(group);
        if video {
            self.say(Err(tr("С видео так нельзя, выберите только фото").into()));
        }
        video
    }

    pub fn rotate(&mut self, group: &[At], by: u8) {
        if self.no_video(group) {
            return;
        }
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

    pub fn push_undo(&mut self, step: Undo) {
        self.redo.clear();
        self.push_step(step, false);
    }

    pub fn forget_undo(&mut self) {
        (self.undo, self.redo) = (vec![], vec![]);
    }

    pub fn push_step(&mut self, step: Undo, redo: bool) {
        let empty = match &step {
            Undo::Marks { marks, .. } => marks.is_empty(),
            Undo::Moved(files) => files.is_empty(),
            Undo::Albums(files) => files.is_empty(),
            Undo::Text(_, files) => files.is_empty(),
        };
        if !empty {
            if redo { &mut self.redo } else { &mut self.undo }.push(step);
        }
    }

    pub fn undo(&mut self, again: bool, ctx: &Context) {
        if !self.can_transfer() {
            return;
        }
        match if again { &mut self.redo } else { &mut self.undo }.pop() {
            None if again => self.say(Err(tr("Повторять нечего").into())),
            None => self.say(Err(tr("Отменять нечего. Удалённые фото можно вернуть из корзины Windows").into())),
            Some(Undo::Moved(files)) => self.run_transfer(files, true, Some(again), ctx),
            Some(Undo::Text(key, files)) => self.undo_text(key, files, again),
            Some(Undo::Albums(files)) => {
                let old: HashMap<_, _> = files.iter().map(|(path, old, new)| (path, (old, new))).collect();
                let group: Vec<At> = self.folders.iter().enumerate().flat_map(|(f, x)| x.photos.iter().enumerate().map(move |(p, x)| ((f, p), x)))
                    .filter(|(_, x)| old.get(&x.path).is_some_and(|o| *o.1 == x.albums)).map(|(at, _)| at).collect();
                let (done, result) = self.put_albums(&group, |p| old[&p.path].0.clone());
                let count = done.len();
                self.push_step(Undo::Albums(done), !again);
                self.say(match result {
                    Err(e) => Err(tf!("Альбом не сохранён: {}", e)),
                    Ok(()) if count < files.len() => Err(tf!("Получилось не для всех фото: {} из {}. Остальные с тех пор изменились", count, files.len())),
                    Ok(()) => Ok(if again { tr("Сделано снова") } else { tr("Альбомы как прежде") }.into()),
                });
            }
            Some(Undo::Marks { star, marks }) => {
                let old: HashMap<_, _> = marks.iter().map(|(path, old, new)| (path, (*old, *new))).collect();
                let group: Vec<At> = self.folders.iter().enumerate().flat_map(|(f, x)| x.photos.iter().enumerate().map(move |(p, x)| ((f, p), x)))
                    .filter(|(_, x)| old.get(&x.path).is_some_and(|o| o.1 == shown(x, star))).map(|(at, _)| at).collect();
                let (done, result) = self.mark(&group, star, |p| old[&p.path].0);
                self.zoom = 1.0;
                self.pan = Default::default();
                let count = done.len();
                self.push_step(Undo::Marks { star, marks: done }, !again);
                self.say(match result {
                    Err(e) => Err(if star { tf!("Звёздочка не сохранена: {}", e) } else { tf!("Поворот не сохранён: {}", e) }),
                    Ok(()) if count < marks.len() => Err(tf!("Получилось не для всех фото: {} из {}. Остальные с тех пор изменились", count, marks.len())),
                    Ok(()) if again => Ok(tr("Сделано снова").into()),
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
        self.run_transfer(files, moving, None, ctx);
    }

    pub fn run_transfer(&mut self, files: Vec<(PathBuf, PathBuf)>, moving: bool, back: Option<bool>, ctx: &Context) {
        (self.error, self.info) = (None, None);
        let (tx, rx) = mpsc::channel();
        self.transfer = Some(Transfer { rx, files: files.clone(), moving, back });
        let (window, ctx) = (self.window, ctx.clone());
        thread::spawn(move || {
            if back.is_some() {
                files.iter().filter_map(|f| f.1.parent()).for_each(|dir| drop(std::fs::create_dir_all(dir)));
            }
            let (done, trouble) = files::transfer(&files, moving, window);
            let marks = library::carry(&done).err().map(|e| tf!("отметки не перенесены: {}", e));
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
            let mut photo = Photo { path, ..p.clone() };
            photo.index();
            Some(photo)
        }).collect();
        let dirs: HashSet<_> = done.iter().filter_map(|d| Some(d.1.parent()?.to_owned())).collect();
        if photos.len() < done.len() {
            let known: HashSet<_> = photos.iter().map(|p| p.path.clone()).collect();
            let back: HashSet<_> = done.iter().map(|d| &d.1).filter(|p| !known.contains(*p)).collect();
            photos.extend(dirs.iter().filter_map(|d| library::read_folder(d, self.reach.whole)).flat_map(|f| f.0.photos).filter(|p| back.contains(&p.path)));
        }
        let renamed = job.moving && job.files.iter().all(|f| f.0.parent() == f.1.parent());
        let now = |path: PathBuf| new.get(&path).cloned().unwrap_or(path);
        let keep = self.selected_path().map(now).filter(|_| renamed);
        let picked: HashSet<_> = if renamed { self.picked.iter().cloned().map(now).collect() } else { HashSet::new() };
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
        if renamed && self.scan.is_none() {
            self.picked = picked;
            self.select(keep);
        }
        let (count, total) = (done.len(), job.files.len());
        let place = job.files[0].1.parent().map(file_name).unwrap_or_default();
        let left = trouble.map_or(String::new(), |t| format!(": {t}"));
        self.say(match (count == total && left.is_empty(), job.moving) {
            (true, _) if renamed && job.back == Some(false) => Ok(tf!("Прежние имена вернулись, фото: {}", count)),
            (true, _) if renamed => Ok(tf!("Переименовано фото: {}", count)),
            (false, _) if renamed => Err(tf!("Переименовано фото: {} из {}", count, total) + &left),
            (true, _) if job.back == Some(false) => Ok(tf!("Перенос отменён, вернулось фото: {}", count)),
            (false, _) if job.back == Some(false) => Err(tf!("Вернулось фото: {} из {}", count, total) + &left),
            (true, true) => Ok(tf!("Перемещено фото: {}, папка «{}»", count, place)),
            (true, false) => Ok(tf!("Скопировано фото: {}, папка «{}»", count, place)),
            (false, true) => Err(tf!("Перемещено фото: {} из {}", count, total) + &left),
            (false, false) => Err(tf!("Скопировано фото: {} из {}", count, total) + &left),
        });
        if let Some(again) = job.back {
            self.push_step(Undo::Moved(job.files.into_iter().filter(|f| !new.contains_key(&f.0) && f.0.exists()).collect()), again);
            self.push_step(Undo::Moved(done.into_iter().map(|(old, new)| (new, old)).collect()), !again);
        } else if job.moving {
            self.push_undo(Undo::Moved(done.into_iter().map(|(old, new)| (new, old)).collect()));
            self.undo_offer = self.info.clone().or_else(|| self.error.clone());
        } else if count > 0 {
            self.forget_undo();
        }
    }

    pub fn folder_at(&mut self, dir: &Path) -> usize {
        self.folders.iter().position(|x| low(&x.path) == low(dir)).unwrap_or_else(|| {
            let at = self.folders.iter().position(|x| library::folder_order(dir, &x.path).is_lt()).unwrap_or(self.folders.len());
            self.folders.insert(at, Folder { path: dir.to_owned(), photos: vec![], albums: vec![] });
            if let Place::Folder(i) = &mut self.place {
                *i += (*i >= at) as usize;
            }
            at
        })
    }

    fn add(&mut self, dir: &Path, photos: Vec<Photo>) {
        let place = low(dir);
        let Some(inside) = self.places().iter().find_map(|r| Some(place.strip_prefix(low(r)).ok()?.to_owned())) else { return };
        if photos.is_empty() || library::hidden(&inside) || !self.reach.covers(dir) {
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
