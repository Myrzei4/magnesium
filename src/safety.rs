use crate::{
    formats,
    file_name, files,
    image::{self, file_size, Decoder},
    import::Item,
    lang::{tf, tr},
    repair, App, Offer,
};
use eframe::egui::Context;
use std::{
    collections::HashSet,
    fs::{self, File, FileTimes, Metadata, OpenOptions},
    hash::{DefaultHasher, Hasher},
    io::{self, ErrorKind, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, SystemTime},
};
use windows::{
    core::HSTRING,
    Win32::{
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW, FILE_FLAG_NO_BUFFERING},
        System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED},
    },
};

const BLOCK: usize = 1 << 20;
const MARKER: &str = ".viewer-backup";
const OLD: &str = ".viewer-old";
pub const DRAFTS: &str = ".viewer-import";

#[derive(Clone, Copy, PartialEq)]
pub enum Work {
    Import,
    Backup,
    Check,
}

enum Step {
    Total(usize),
    One,
    Checked(PathBuf, bool),
    End(End),
}

pub struct End {
    pub text: Result<String, String>,
    pub lines: Vec<String>,
}

impl End {
    pub fn fail(text: impl Into<String>) -> Self {
        Self { text: Err(text.into()), lines: vec![] }
    }
}

pub struct Tell {
    tx: mpsc::Sender<Step>,
    ctx: Context,
    pub stop: Arc<AtomicBool>,
}

impl Tell {
    fn send(&self, step: Step) {
        let _ = self.tx.send(step);
        self.ctx.request_repaint();
    }

    pub fn total(&self, count: usize) {
        self.send(Step::Total(count));
    }

    pub fn one(&self) {
        self.send(Step::One);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }
}

pub struct Job {
    work: Work,
    rx: mpsc::Receiver<Step>,
    pub stop: Arc<AtomicBool>,
    done: usize,
    total: usize,
}

impl Job {
    pub fn progress(&self) -> String {
        match self.work {
            _ if self.total == 0 => tr("Готовлюсь…").into(),
            Work::Import => tf!("Импортирую: {} из {}", self.done, self.total),
            Work::Backup => tf!("Делаю резервную копию: {} из {}", self.done, self.total),
            Work::Check => tf!("Проверяю архив: {} из {}", self.done, self.total),
        }
    }
}

pub fn walk(dir: &Path, skip: &dyn Fn(&str) -> bool, each: &mut dyn FnMut(PathBuf, Metadata), trouble: &mut Vec<String>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => return trouble.push(format!("{}: {e}", dir.display())),
    };
    let mut dirs = vec![];
    for entry in entries {
        let found = entry.and_then(|e| Ok((e.path(), e.file_type()?, e.metadata()?)));
        match found {
            Err(e) => trouble.push(format!("{}: {e}", dir.display())),
            Ok((path, ..)) if skip(&file_name(&path)) => {}
            Ok((path, kind, _)) if kind.is_dir() => dirs.push(path),
            Ok((path, kind, about)) if kind.is_file() => each(path, about),
            _ => {}
        }
    }
    dirs.iter().for_each(|d| walk(d, skip, each, trouble));
}

pub fn copy_checked(from: &mut dyn Read, to: &Path, time: u64, stop: &AtomicBool) -> io::Result<(u64, u64)> {
    let (mut file, mut hash, mut size) = (File::create(to)?, DefaultHasher::new(), 0);
    let mut block = vec![0; BLOCK];
    loop {
        if stop.load(Relaxed) {
            return Err(ErrorKind::Interrupted.into());
        }
        let n = match from.read(&mut block) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        file.write_all(&block[..n])?;
        hash.write(&block[..n]);
        size += n as u64;
    }
    if time > 0 {
        file.set_times(FileTimes::new().set_modified(SystemTime::UNIX_EPOCH - Duration::from_secs(11_644_473_600) + Duration::from_nanos(time.saturating_mul(100))))?;
    }
    file.sync_all()?;
    drop(file);
    let hash = hash.finish();
    if digest(to)? != hash {
        return Err(io::Error::other(tr("записанный файл не совпал с исходным, проверьте диск")));
    }
    Ok((size, hash))
}

pub fn digest(path: &Path) -> io::Result<u64> {
    let direct = || {
        let mut file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_NO_BUFFERING.0).open(path)?;
        let size = file.metadata()?.len();
        let mut block = vec![0; BLOCK + 4096];
        let at = block.as_ptr().align_offset(4096);
        let (mut hash, mut done) = (DefaultHasher::new(), 0);
        while done < size {
            let n = file.read(&mut block[at..at + BLOCK])?;
            hash.write(&block[at..at + n]);
            done += n as u64;
            if n < BLOCK && done < size {
                return Err(ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(hash.finish())
    };
    let usual = |_: io::Error| {
        let (mut file, mut hash, mut block) = (File::open(path)?, DefaultHasher::new(), vec![0; BLOCK]);
        loop {
            match file.read(&mut block)? {
                0 => return Ok(hash.finish()),
                n => hash.write(&block[..n]),
            }
        }
    };
    direct().or_else(usual)
}

pub fn free_space(dir: &Path) -> u64 {
    let mut free = u64::MAX;
    let _ = unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir), Some(&mut free), None, None) };
    free
}

pub fn no_room(needed: u64, dir: &Path) -> Option<String> {
    let free = free_space(dir);
    (free < needed.saturating_add(64 << 20)).then(|| tf!("На диске не хватает места: нужно {}, свободно {}", file_size(needed), file_size(free)))
}

fn place_id(root: &Path) -> String {
    let (mut volume, mut serial) = ([0; 512], 0);
    unsafe {
        let _ = GetVolumePathNameW(&HSTRING::from(root), &mut volume);
        let _ = GetVolumeInformationW(windows::core::PCWSTR(volume.as_ptr()), None, Some(&mut serial), None, None, None);
    }
    let inner = root.components().filter(|c| !matches!(c, std::path::Component::Prefix(_))).collect::<PathBuf>();
    format!("{serial:08x} {}", inner.display())
}

fn home(root: &Path, to: &Path) -> io::Result<PathBuf> {
    let id = place_id(root);
    let ours = |dir: &Path| fs::read_to_string(dir.join(MARKER)).is_ok_and(|t| t == id);
    if ours(to) {
        return Ok(to.to_owned());
    }
    let name: String = file_name(root).chars().filter(|c| !"\\/:".contains(*c)).collect();
    for n in 1..1000 {
        let dir = to.join(if n == 1 { name.clone() } else { format!("{name} ({n})") });
        if ours(&dir) {
            return Ok(dir);
        }
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
            fs::write(dir.join(MARKER), &id)?;
            return Ok(dir);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

pub fn overlap(root: &Path, to: &Path) -> bool {
    let [a, b] = [root, to].map(|p| PathBuf::from(p.to_string_lossy().to_lowercase()));
    b.starts_with(a)
}

pub fn one_disk(a: &Path, b: &Path) -> bool {
    let disk = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    disk(a) == disk(b)
}

fn fresh(a: &Metadata, b: &Metadata) -> bool {
    let apart = a.last_write_time().abs_diff(b.last_write_time()) / 10_000_000;
    a.len() == b.len() && (apart <= 2 || apart.abs_diff(3600) <= 2)
}

fn part(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".viewer-part");
    name.into()
}

pub fn backup(root: &Path, to: &Path, tell: &Tell) -> End {
    let away = || End::fail(tr("Папка для копии недоступна. Подключите диск и попробуйте ещё раз"));
    if !to.is_dir() {
        return away();
    }
    let dir = match home(root, to) {
        Ok(dir) => dir,
        Err(e) => return End::fail(tf!("Резервная копия не сделана: {}", e)),
    };
    let (mut lines, mut files, mut same) = (vec![], vec![], 0);
    let skip = |name: &str| name.starts_with('$') || name == DRAFTS || name == OLD || name == MARKER || name == "System Volume Information" || name.ends_with(".viewer-part");
    walk(root, &skip, &mut |path, about| {
        let target = dir.join(path.strip_prefix(root).unwrap_or(&path));
        match fs::metadata(&target) {
            Ok(old) if fresh(&about, &old) => same += 1,
            old => files.push((path, about, target, old.is_ok())),
        }
    }, &mut lines);
    if files.is_empty() && same == 0 {
        return End { text: Err(tr("Резервная копия не сделана: в папке с фото нет файлов").into()), lines };
    }
    if let Some(text) = no_room(files.iter().map(|f| f.1.len()).sum(), &dir) {
        return End::fail(text);
    }
    tell.total(files.len().max(1));
    let stamp = dir.join(MARKER);
    let _ = fs::write(&stamp, place_id(root));
    let old = dir.join(OLD).join(image::date(None, &stamp).text.replacen(':', "-", 2).replace(':', "-"));
    let (mut count, mut bytes) = (0, 0);
    for (path, about, target, replaces) in &files {
        if tell.stopped() {
            break;
        }
        let run = || {
            if files::cloud_only(about) {
                return Err(io::Error::other(tr("файл в облаке и не скачан")));
            }
            fs::create_dir_all(target.parent().unwrap_or(target))?;
            let draft = part(target);
            let copied = copy_checked(&mut File::open(path)?, &draft, about.last_write_time(), &tell.stop);
            if let Err(e) = copied {
                let _ = fs::remove_file(&draft);
                return Err(e);
            }
            if *replaces && file_name(target) != crate::library::INI {
                let kept = old.join(target.strip_prefix(&dir).unwrap_or(target));
                fs::create_dir_all(kept.parent().unwrap_or(&kept))?;
                fs::rename(target, kept)?;
            }
            fs::rename(&draft, target)
        };
        match run() {
            Ok(()) => (count, bytes) = (count + 1, bytes + about.len()),
            Err(e) if e.kind() == ErrorKind::Interrupted => break,
            Err(e) if e.kind() == ErrorKind::StorageFull => return End::fail(tf!("Резервная копия не закончена, на диске кончилось место. Скопировано файлов: {} из {}", count, files.len())),
            Err(_) if !to.is_dir() => return away(),
            Err(e) => lines.push(format!("{}: {e}", path.display())),
        }
        tell.one();
    }
    let text = match () {
        _ if tell.stopped() => Err(tf!("Остановлено. Скопировано файлов: {} из {}", count, files.len())),
        _ if !lines.is_empty() => Err(tf!("Скопировано файлов: {} из {}. Наведите, чтобы увидеть, что не удалось", count, files.len())),
        _ if count == 0 => Ok(tf!("В резервной копии уже всё есть, файлов: {}", same)),
        _ => Ok(tf!("Резервная копия готова и проверена. Новых файлов: {}, {}", count, file_size(bytes))),
    };
    End { text, lines }
}

const PLAIN: [&str; 5] = ["png", "gif", "bmp", "tif", "tiff"];

pub fn check(paths: &[PathBuf], tell: &Tell) -> End {
    tell.total(paths.len());
    let (next, damaged) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (good, bad, lines) = (Mutex::new(HashSet::new()), Mutex::new(vec![]), Mutex::new(vec![]));
    let found = |path: &Path, is: bool| {
        if is {
            damaged.fetch_add(1, Relaxed);
            lines.lock().unwrap().push(path.display().to_string());
        }
        tell.send(Step::Checked(path.to_owned(), is));
    };
    let kind = |path: &Path| path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let away = |path: &Path, why: &str| bad.lock().unwrap().push((path.to_owned(), Some(why.to_owned())));
    let work = || {
        let decoder = Decoder::new().ok();
        while let Some(path) = paths.get(next.fetch_add(1, Relaxed)).filter(|_| !tell.stopped()) {
            let test = || {
                if files::in_cloud(path) {
                    return away(path, tr("файл в облаке и не скачан"));
                }
                if crate::is_jpeg(path) {
                    return match fs::read(path) {
                        Ok(data) => found(path, repair::damaged(&data)),
                        Err(e) => away(path, &e.to_string()),
                    };
                }
                match decoder.as_ref().map(|d| d.load(path, 64)) {
                    Some(Ok(_)) => {
                        good.lock().unwrap().insert(kind(path));
                        found(path, false);
                    }
                    _ => bad.lock().unwrap().push((path.clone(), None)),
                }
            };
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)).is_err() {
                away(path, tr("проверка прервалась"));
            }
            tell.one();
        }
    };
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    thread::scope(|s| (0..workers).for_each(|_| drop(s.spawn(work))));
    let (good, mut skipped) = (good.into_inner().unwrap(), vec![]);
    for (path, why) in std::mem::take(&mut *bad.lock().unwrap()) {
        match why {
            None if formats::own(&path) => skipped.push(format!("{}: {}", path.display(), formats::why(&path))),
            None if PLAIN.contains(&&kind(&path)[..]) || good.contains(&kind(&path)) => found(&path, true),
            None => skipped.push(format!("{}: {}", path.display(), tr("Windows не открывает такие файлы"))),
            Some(why) => skipped.push(format!("{}: {why}", path.display())),
        }
    }
    let (count, seen) = (damaged.load(Relaxed), next.load(Relaxed).min(paths.len()));
    let mut text = if count > 0 { tf!("Повреждённых фото: {}, проверено: {}", count, seen - skipped.len().min(seen)) } else { tf!("Повреждений не найдено, проверено фото: {}", seen - skipped.len().min(seen)) };
    if !skipped.is_empty() {
        text += &tf!(", не удалось проверить: {}", skipped.len());
    }
    if tell.stopped() {
        text += tr(", остановлено");
    }
    let mut lines = std::mem::take(&mut *lines.lock().unwrap());
    lines.sort();
    lines.extend(skipped);
    End { text: Ok(text), lines }
}

impl App {
    pub fn start_job(&mut self, work: Work, ctx: &Context, run: impl FnOnce(&Tell) -> End + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { work, rx, stop: stop.clone(), done: 0, total: 0 });
        (self.error, self.info, self.offer) = (None, None, None);
        self.report.clear();
        let tell = Tell { tx, ctx: ctx.clone(), stop };
        thread::spawn(move || {
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            let end = run(&tell);
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            tell.send(Step::End(end));
        });
    }

    pub fn start_backup(&mut self, ctx: &Context) {
        let Some(to) = self.backup.clone() else { return };
        let root = self.root.clone();
        self.start_job(Work::Backup, ctx, move |tell| backup(&root, &to, tell));
    }

    pub fn start_check(&mut self, ctx: &Context) {
        let paths: Vec<_> = self.folders.iter().flat_map(|f| &f.photos).map(|p| p.path.clone()).filter(|p| !crate::ora::is_ora(p) && !crate::library::is_video(p)).collect();
        self.start_job(Work::Check, ctx, move |tell| check(&paths, tell));
    }

    pub fn start_import(&mut self, source: crate::import::Source, items: Vec<Item>, ctx: &Context) {
        let root = self.root.clone();
        let journal = self.store.as_ref().map(|s| s.with_file_name("imported.tsv"));
        self.start_job(Work::Import, ctx, move |tell| crate::import::run(&source, &items, &root, journal.as_deref(), tell));
    }

    pub fn receive_job(&mut self) {
        let Some(mut job) = self.job.take() else { return };
        let end = loop {
            match job.rx.try_recv() {
                Ok(Step::Total(n)) => job.total = n,
                Ok(Step::One) => job.done += 1,
                Ok(Step::Checked(path, damaged)) => drop(self.damage.insert(path, damaged)),
                Ok(Step::End(end)) => break end,
                Err(mpsc::TryRecvError::Empty) => return self.job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => break End::fail(tr("Работа прервалась из-за ошибки в программе")),
            }
        };
        if job.work == Work::Backup && end.text.is_ok() {
            self.backup_done = Some((self.root.clone(), today()));
        }
        self.say(end.text);
        self.report = end.lines[..end.lines.len().min(30)].join("\n");
        if end.lines.len() > 30 {
            self.report += &tf!("\n…и ещё {}", end.lines.len() - 30);
        }
        if job.work == Work::Check && self.damaged_count() > 0 {
            self.offer = self.info.clone().map(|text| (text, Offer::Damaged));
        }
    }

    pub fn damaged_count(&self) -> usize {
        self.damage.values().filter(|d| **d).count()
    }
}

pub fn today() -> String {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos() / 100;
    image::local_time(now as u64 + 116_444_736_000_000_000).unwrap_or_default()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn quiet(run: impl FnOnce(&Tell) -> End) -> (End, Vec<(String, bool)>) {
        let (tx, rx) = mpsc::channel();
        let end = run(&Tell { tx, ctx: Context::default(), stop: Default::default() });
        (end, rx.try_iter().filter_map(|s| if let Step::Checked(p, d) = s { Some((file_name(&p), d)) } else { None }).collect())
    }

    #[test]
    fn backup_copies_checks_and_never_loses() {
        let dir = std::env::temp_dir().join(format!("viewer-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (root, to) = (dir.join("Фото"), dir.join("disk"));
        fs::create_dir_all(root.join("a/$bin")).unwrap();
        fs::create_dir_all(&to).unwrap();
        let big: Vec<u8> = (0..BLOCK * 2 + 777).map(|i| (i * 31 >> 3) as u8).collect();
        for (name, data) in [("a/1.jpg", &big[..]), ("a/.viewer.ini", b"[1.jpg]\nstar=yes\n"), ("a/$bin/x", b"x"), ("empty.txt", b"")] {
            fs::write(root.join(name), data).unwrap();
        }
        let copy = to.join("Фото");
        let run = |to: &Path| quiet(|t| backup(&root, to, t)).0;
        let end = run(&to);
        assert!(end.text.as_ref().is_ok_and(|t| t.contains(": 3,")) && end.lines.is_empty(), "{:?}", end.text);
        assert_eq!(fs::read(copy.join("a/1.jpg")).unwrap(), big);
        assert_eq!(fs::metadata(copy.join("a/1.jpg")).unwrap().modified().unwrap(), fs::metadata(root.join("a/1.jpg")).unwrap().modified().unwrap());
        assert!(!copy.join("a/$bin").exists());
        assert_eq!(run(&to).text, Ok(tf!("В резервной копии уже всё есть, файлов: {}", 3)));
        fs::write(root.join("a/1.jpg"), b"new").unwrap();
        fs::write(root.join("a/.viewer.ini"), b"").unwrap();
        fs::remove_file(root.join("empty.txt")).unwrap();
        assert!(run(&copy).text.is_ok_and(|t| t.contains(": 2,")));
        assert_eq!((fs::read(copy.join("a/1.jpg")).unwrap(), copy.join("empty.txt").exists()), (b"new".to_vec(), true));
        let old: Vec<_> = fs::read_dir(copy.join(OLD)).unwrap().flatten().map(|e| e.path()).collect();
        assert_eq!((old.len(), fs::read(old[0].join("a/1.jpg")).unwrap() == big, old[0].join("a/.viewer.ini").exists()), (1, true, false));
        let other = dir.join("other/Фото");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("2.jpg"), b"2").unwrap();
        assert!(quiet(|t| backup(&other, &to, t)).0.text.is_ok());
        assert!(to.join("Фото (2)/2.jpg").exists() && !copy.join("2.jpg").exists());
        assert!(run(&dir.join("нет")).text.is_err());
        for (to, bad) in [("C:\\Фото", true), ("c:\\фото\\x", true), ("C:\\", false), ("C:\\Фото 2", false), ("D:\\", false)] {
            assert_eq!(overlap(Path::new("C:\\Фото"), Path::new(to)), bad, "{to}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_damaged_files() {
        let dir = std::env::temp_dir().join(format!("viewer-check-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let cut = |name: &str, to: &str| {
            let bytes = fs::read(data.join(name)).unwrap();
            fs::write(dir.join(to), &bytes[..bytes.len() * 2 / 3]).unwrap();
        };
        for name in ["photo.jpg", "photo-progressive.jpg", "p3.png", "dated.webp"] {
            fs::copy(data.join(name), dir.join(name)).unwrap();
        }
        cut("photo.jpg", "bad.jpg");
        cut("p3.png", "bad.png");
        fs::write(dir.join("x.nef"), b"not a photo").unwrap();
        let mut paths: Vec<_> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        paths.sort();
        let (end, mut seen) = quiet(|t| check(&paths, t));
        seen.retain(|s| s.1);
        seen.sort();
        assert_eq!(seen, [("bad.jpg".to_owned(), true), ("bad.png".into(), true)]);
        assert_eq!(end.lines.len(), 3, "{:?}", end.lines);
        assert!(end.lines[2].contains("x.nef"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
