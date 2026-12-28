use crate::{
    device::Held,
    library::{self, Folder, Reach},
    App, Place,
};
use eframe::egui::Context;
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::Ordering::SeqCst,
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::Storage::FileSystem::*;

const QUIET: Duration = Duration::from_millis(300);
const LONGEST: Duration = Duration::from_secs(1);

enum Event {
    File(PathBuf),
    Folder(PathBuf),
    Gone(PathBuf),
    Everything,
}

enum News {
    Fresh(Folder, HashSet<PathBuf>),
    Gone(PathBuf),
}

pub struct Watch {
    root: PathBuf,
    deep: bool,
    reach: Reach,
    rx: mpsc::Receiver<News>,
    held: Arc<Held>,
    thread: thread::JoinHandle<()>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.held.cancel();
        self.held.forget();
    }
}

impl Watch {
    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn new(root: &Path, deep: bool, reach: &Reach, ctx: &Context) -> Option<Self> {
        let mut options = OpenOptions::new();
        let options = options.access_mode(FILE_LIST_DIRECTORY.0).share_mode(7).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0);
        let held = Held::new(options.open(root).ok()?);
        let ((to_reader, events), (tx, rx)) = (mpsc::channel(), mpsc::channel());
        let thread = {
            let (root, held) = (root.to_owned(), held.clone());
            thread::spawn(move || {
                listen(&root, deep, &held, &to_reader);
                held.ended.store(true, SeqCst);
            })
        };
        let (place, near, ctx) = (root.to_owned(), reach.clone(), ctx.clone());
        thread::spawn(move || read_changed(&place, deep, &near, &events, |news| {
            let sent = tx.send(news).is_ok();
            ctx.request_repaint();
            sent
        }));
        Some(Self { root: root.to_owned(), deep, reach: reach.clone(), rx, held, thread })
    }
}

fn listen(root: &Path, deep: bool, held: &Held, tx: &mpsc::Sender<Event>) {
    let mut buffer = vec![0u32; 16 * 1024];
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
    while !held.stop.load(SeqCst) {
        let mut len = 0;
        let size = (buffer.len() * 4) as u32;
        let read = unsafe { ReadDirectoryChangesW(held.handle(), buffer.as_mut_ptr() as _, size, deep, filter, Some(&mut len), None, None) };
        if read.is_err() {
            return;
        }
        if len == 0 && tx.send(Event::Everything).is_err() {
            return;
        }
        let bytes: Vec<u8> = buffer[..(len as usize).div_ceil(4)].iter().flat_map(|w| w.to_le_bytes()).collect();
        for (action, name) in entries(&bytes) {
            if let Some(event) = event(root, action, &name) {
                if tx.send(event).is_err() {
                    return;
                }
            }
        }
    }
}

fn entries(bytes: &[u8]) -> Vec<(FILE_ACTION, PathBuf)> {
    let (mut at, mut out) = (0, vec![]);
    let word = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    while let (Some(next), Some(action), Some(len)) = (word(at), word(at + 4), word(at + 8)) {
        let Some(name) = bytes.get(at + 12..at + 12 + len as usize) else { break };
        let name: Vec<u16> = name.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        out.push((FILE_ACTION(action), std::ffi::OsString::from_wide(&name).into()));
        if next == 0 {
            break;
        }
        at += next as usize;
    }
    out
}

fn event(root: &Path, action: FILE_ACTION, name: &Path) -> Option<Event> {
    let path = root.join(name);
    if name.parent().is_some_and(library::hidden) {
        return None;
    }
    if library::is_shown(name) || name.file_name().is_some_and(|n| n.eq_ignore_ascii_case(library::INI)) {
        return Some(Event::File(path));
    }
    if library::hidden(name) {
        return None;
    }
    match action {
        FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME if path.is_dir() => Some(Event::Folder(path)),
        FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => Some(Event::Gone(path)),
        _ => None,
    }
}

fn busy(path: &Path) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    const READ: u32 = 1;
    OpenOptions::new().read(true).share_mode(READ).open(path).is_err_and(|e| e.raw_os_error() == Some(SHARING_VIOLATION))
}

fn read_changed(root: &Path, deep: bool, reach: &Reach, events: &mpsc::Receiver<Event>, send: impl Fn(News) -> bool) {
    let mut waiting = HashSet::<PathBuf>::new();
    loop {
        let mut touched = HashSet::<PathBuf>::new();
        let (mut whole, mut gone, mut all) = (vec![], vec![], false);
        let first = if waiting.is_empty() { events.recv().map_err(|_| RecvTimeoutError::Disconnected) } else { events.recv_timeout(LONGEST) };
        let start = Instant::now();
        let mut next = first;
        loop {
            match next {
                Ok(Event::File(path)) => drop(touched.insert(path)),
                Ok(Event::Folder(path)) => whole.push(path),
                Ok(Event::Gone(path)) => gone.push(path),
                Ok(Event::Everything) => all = true,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if start.elapsed() > LONGEST {
                break;
            }
            next = events.recv_timeout(QUIET);
        }
        waiting.retain(|path| busy(path) || !touched.insert(path.clone()));
        for path in gone {
            if !path.exists() && !send(News::Gone(path)) {
                return;
            }
        }
        // ponytail: после переполнения удалённые целиком папки останутся до F5.
        // На целом диске переполнения часты, а обход долог: там пропуски доберёт F5.
        if all && !reach.whole {
            whole = vec![root.to_owned()];
        }
        if !deep {
            whole.retain(|path| path == root);
        }
        let mut folders = HashMap::<PathBuf, Folder>::new();
        for path in whole {
            if !reach.covers(&path) {
                continue;
            }
            library::scan(&path, deep, reach, &[], &mut |folder| {
                touched.extend(folder.photos.iter().map(|p| p.path.clone()));
                folders.insert(folder.path.clone(), folder);
                true
            });
        }
        let dirs: HashSet<PathBuf> = touched.iter().filter_map(|p| Some(p.parent()?.to_owned())).collect();
        for dir in dirs {
            if !folders.contains_key(&dir) && !reach.covers(&dir) {
                continue;
            }
            let Some(folder) = folders.remove(&dir).or_else(|| library::read_folder(&dir, reach.whole).map(|f| f.0)) else {
                if !send(News::Gone(dir)) {
                    return;
                }
                continue;
            };
            let writing: HashSet<PathBuf> = folder.photos.iter().map(|p| &p.path).filter(|p| waiting.contains(*p) || (touched.contains(*p) && busy(p))).cloned().collect();
            waiting.extend(writing.iter().cloned());
            if !send(News::Fresh(folder, writing)) {
                return;
            }
        }
    }
}

impl App {
    pub fn watch(&mut self, ctx: &Context) {
        if !self.watching {
            return;
        }
        let places = self.places();
        self.watch.retain(|w| places.contains(&w.root) && w.deep != self.alone && w.reach == self.reach && !w.finished());
        for place in places {
            if !self.watch.iter().any(|w| w.root == place) {
                self.watch.extend(Watch::new(&place, !self.alone, &self.reach, ctx));
            }
        }
    }

    pub fn receive_changes(&mut self, ctx: &Context) {
        if self.scan.is_some() || self.transfer.is_some() {
            return;
        }
        let news: Vec<News> = self.watch.iter().flat_map(|w| w.rx.try_iter().take(8)).collect();
        if news.is_empty() {
            return;
        }
        ctx.request_repaint();
        let mut gone = HashSet::new();
        for photo in self.folders.iter().flat_map(|f| &f.photos) {
            let path = &photo.path;
            let missing = news.iter().any(|n| match n {
                News::Gone(place) => path.starts_with(place),
                News::Fresh(folder, _) => path.parent() == Some(&folder.path),
            });
            if missing {
                gone.insert(path.clone());
            }
        }
        for news in &news {
            if let News::Fresh(folder, _) = news {
                folder.photos.iter().for_each(|p| { gone.remove(&p.path); });
            }
        }
        gone.retain(|p| !p.exists());
        if !gone.is_empty() {
            self.forget(&gone);
        }

        let (keep, reveal) = (self.selected_path(), self.reveal);
        let mut changed = false;
        for news in news {
            match news {
                News::Fresh(folder, writing) => changed |= self.refresh_folder(folder, &writing),
                News::Gone(place) => changed |= self.drop_folders(&place, true),
            }
        }
        if changed {
            self.restack();
            self.select(keep);
            self.reveal = reveal;
        }
    }

    pub fn drop_folders(&mut self, place: &Path, gone: bool) -> bool {
        let mut changed = false;
        for f in (0..self.folders.len()).rev() {
            if !self.folders[f].path.starts_with(place) || gone && self.folders[f].path.is_dir() {
                continue;
            }
            self.folders.remove(f);
            changed = true;
            match &mut self.place {
                Place::Folder(i) if *i > f => *i -= 1,
                Place::Folder(i) if *i == f => {
                    *i = 0;
                    self.selected = 0;
                    self.view(false);
                }
                _ => {}
            }
        }
        changed
    }

    pub fn refresh_folder(&mut self, fresh: Folder, writing: &HashSet<PathBuf>) -> bool {
        let renamed = self.learn_albums(fresh.albums);
        let new: Vec<_> = fresh.photos.into_iter().filter(|p| !writing.contains(&p.path)).collect();
        if new.is_empty() {
            return renamed;
        }
        let f = self.folder_at(&fresh.path);
        let photos = &mut self.folders[f].photos;
        let places: HashMap<PathBuf, usize> = photos.iter().enumerate().map(|(i, p)| (p.path.clone(), i)).collect();
        let (mut changed, mut added, mut rewritten) = (renamed, false, HashSet::new());
        for mut new in new {
            let Some(&i) = places.get(&new.path) else {
                new.recall_words(&self.words.seen);
                new.index();
                new.recall(&self.known);
                photos.push(new);
                added = true;
                continue;
            };
            let old = &mut photos[i];
            changed |= (old.starred, old.turns, &old.albums, &old.caption, &old.tags, &old.fixed) != (new.starred, new.turns, &new.albums, &new.caption, &new.tags, &new.fixed);
            (old.starred, old.turns, old.albums, old.caption, old.tags, old.fixed) = (new.starred, new.turns, new.albums, new.caption, new.tags, new.fixed);
            old.index();
            if old.stamp != new.stamp && new.stamp != (0, 0) {
                if old.stamp != (0, 0) {
                    (old.date, old.inside.date, old.words) = (None, None, None);
                    old.index();
                    rewritten.insert(new.path);
                }
                old.stamp = new.stamp;
            }
        }
        if added {
            self.folders[f].arrange(self.order);
        }
        if !rewritten.is_empty() {
            self.images.cache.retain(|k, _| !rewritten.contains(&k.0));
            self.damage.retain(|k, _| !rewritten.contains(k));
            self.details = None;
        }
        if (added || !rewritten.is_empty()) && self.place == Place::Twins {
            self.want_twins();
        }
        changed || added || !rewritten.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_messages() {
        let mut bytes = vec![];
        for (next, action, name) in [(20u32, 1u32, "a.j"), (0, 4, "б\\IMG.jpg")] {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            [next, action, name.len() as u32].iter().for_each(|v| bytes.extend(v.to_le_bytes()));
            bytes.extend(&name);
            bytes.resize(bytes.len().next_multiple_of(4), 0);
        }
        assert_eq!(entries(&bytes), [(FILE_ACTION_ADDED, "a.j".into()), (FILE_ACTION_RENAMED_OLD_NAME, "б\\IMG.jpg".into())]);
        assert!(entries(&bytes[..25]).len() == 1 && entries(&[]).is_empty());
        let root = Path::new("C:\\p");
        let kind = |action, name: &str| match event(root, action, Path::new(name)) {
            Some(Event::File(p)) if p == root.join(name) => "file",
            Some(Event::Gone(_)) => "gone",
            Some(_) => "other",
            None => "",
        };
        for (action, name, want) in [
            (FILE_ACTION_MODIFIED, "a\\1.JPG", "file"),
            (FILE_ACTION_MODIFIED, "a\\.viewer.ini", "file"),
            (FILE_ACTION_REMOVED, "a", "gone"),
            (FILE_ACTION_MODIFIED, "a", ""),
            (FILE_ACTION_ADDED, ".originals\\1.jpg", ""),
            (FILE_ACTION_ADDED, "a\\1.jpg.crdownload", ""),
        ] {
            assert_eq!(kind(action, name), want, "{name}");
        }
    }
}
