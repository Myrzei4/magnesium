use crate::{
    file_name, files,
    image::{self, file_size, Decoder},
    lang::{tf, tr},
    look::{self, icon},
    library, repair,
    safety::{self, copy_checked, digest, walk, End, Tell, DRAFTS},
    App,
};
use eframe::egui::*;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use windows::{
    core::{Result, GUID, HSTRING, PWSTR},
    Win32::{
        Devices::PortableDevices::*,
        Foundation::{FILETIME, GENERIC_READ, PROPERTYKEY, SYSTEMTIME},
        Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW},
        System::{
            Com::*,
            Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS},
            Time::{FileTimeToSystemTime, SystemTimeToFileTime, TzSpecificLocalTimeToSystemTime},
            Variant::VT_DATE,
        },
    },
};

const VIDEO: [&str; 10] = ["mp4", "mov", "m4v", "avi", "mts", "m2ts", "3gp", "mpg", "mpeg", "mkv"];

#[derive(Clone, PartialEq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub phone: bool,
}

#[derive(Clone, Debug)]
pub struct Item {
    name: String,
    at: String,
    size: u64,
    time: u64,
}

type Mark = (u64, u64, String);

impl Item {
    fn key(&self) -> Mark {
        key(&self.name, self.size, self.time)
    }
}

fn key(name: &str, size: u64, time: u64) -> Mark {
    (time / 10_000_000 % 3600, size, name.to_lowercase())
}

pub struct Found {
    new: Vec<Item>,
    old: Vec<Item>,
    free: u64,
    trouble: Vec<String>,
}

pub struct Dialog {
    source: Source,
    rx: Option<mpsc::Receiver<std::result::Result<Found, String>>>,
    found: std::result::Result<Found, String>,
    all: bool,
}

#[cfg(test)]
impl Dialog {
    pub fn ready(&self) -> bool {
        self.rx.is_none()
    }
}

fn is_media(name: &str) -> bool {
    let path = Path::new(name);
    !name.starts_with('.') && (library::is_photo(path) || path.extension().is_some_and(|e| VIDEO.iter().any(|v| e.eq_ignore_ascii_case(v))))
}

pub fn sources(root: &Path) -> Vec<Source> {
    let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, None) };
    let mut all = cards(root);
    all.extend(phones().unwrap_or_default());
    all
}

fn cards(root: &Path) -> Vec<Source> {
    const REMOVABLE: u32 = 2;
    let mask = unsafe { GetLogicalDrives() };
    (0..26).filter(|i| mask & 1 << i != 0).filter_map(|i| {
        let drive = format!("{}:\\", (b'A' + i) as char);
        let place = HSTRING::from(&drive);
        if safety::one_disk(root, Path::new(&drive)) || unsafe { GetDriveTypeW(&place) } != REMOVABLE || !Path::new(&drive).join("DCIM").is_dir() {
            return None;
        }
        let mut label = [0; 64];
        let _ = unsafe { GetVolumeInformationW(&place, Some(&mut label), None, None, None, None) };
        let label = String::from_utf16_lossy(&label).trim_matches(['\0', ' ']).to_owned();
        let name = if label.is_empty() { tf!("Карта памяти ({})", &drive[..2]) } else { format!("{label} ({})", &drive[..2]) };
        Some(Source { id: drive, name, phone: false })
    }).collect()
}

unsafe fn taken(text: PWSTR) -> String {
    let string = if text.is_null() { String::new() } else { String::from_utf16_lossy(text.as_wide()) };
    CoTaskMemFree(Some(text.0 as _));
    string
}

fn phones() -> Result<Vec<Source>> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let manager: IPortableDeviceManager = CoCreateInstance(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER)?;
        manager.RefreshDeviceList()?;
        let mut count = 0;
        manager.GetDevices(std::ptr::null_mut(), &mut count)?;
        let mut ids = vec![PWSTR::null(); count as usize];
        if count > 0 {
            manager.GetDevices(ids.as_mut_ptr(), &mut count)?;
        }
        let ids = ids.into_iter().take(count as usize).map(|id| taken(id)).filter(|id| !id.to_lowercase().contains("wpdbusenum"));
        Ok(ids.map(|id| {
            let mut name = [0; 256];
            let mut len = name.len() as u32;
            let read = manager.GetDeviceFriendlyName(&HSTRING::from(&id), PWSTR(name.as_mut_ptr()), &mut len);
            let name = read.map(|_| String::from_utf16_lossy(&name[..len as usize]).trim_matches(['\0', ' ']).to_owned()).unwrap_or_default();
            Source { id, name: if name.is_empty() { tr("Телефон или камера").into() } else { name }, phone: true }
        }).collect())
    }
}

struct Phone {
    content: IPortableDeviceContent,
    values: IPortableDeviceProperties,
    keys: IPortableDeviceKeyCollection,
}

struct Stream(IStream);

impl Read for Stream {
    fn read(&mut self, block: &mut [u8]) -> io::Result<usize> {
        let mut n = 0;
        unsafe { self.0.Read(block.as_mut_ptr().cast(), block.len() as u32, Some(&mut n)) }.ok()?;
        Ok(n as usize)
    }
}

impl Phone {
    fn open(id: &str) -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let about: IPortableDeviceValues = CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)?;
            about.SetUnsignedIntegerValue(&WPD_CLIENT_DESIRED_ACCESS, GENERIC_READ.0)?;
            let device: IPortableDevice = CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER)?;
            device.Open(&HSTRING::from(id), &about)?;
            let keys: IPortableDeviceKeyCollection = CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)?;
            for key in [WPD_OBJECT_ORIGINAL_FILE_NAME, WPD_OBJECT_NAME, WPD_OBJECT_SIZE, WPD_OBJECT_DATE_MODIFIED, WPD_OBJECT_CONTENT_TYPE] {
                keys.Add(&key)?;
            }
            let content = device.Content()?;
            Ok(Self { values: content.Properties()?, content, keys })
        }
    }

    fn inner(&self, id: &str) -> Result<Vec<(bool, Item)>> {
        let mut all = vec![];
        unsafe {
            let list = self.content.EnumObjects(0, &HSTRING::from(id), None)?;
            loop {
                let (mut ids, mut count) = ([PWSTR::null(); 64], 0);
                list.Next(&mut ids, &mut count).ok()?;
                if count == 0 {
                    return Ok(all);
                }
                for at in ids.into_iter().take(count as usize).map(|id| taken(id)) {
                    let Ok(about) = self.values.GetValues(&HSTRING::from(&at), &self.keys) else { continue };
                    let text = |key: &PROPERTYKEY| about.GetStringValue(key).map(|t| taken(t)).ok().filter(|t| !t.is_empty());
                    let name = text(&WPD_OBJECT_ORIGINAL_FILE_NAME).or_else(|| text(&WPD_OBJECT_NAME)).unwrap_or_default();
                    let mut kind = GUID::zeroed();
                    if let Ok(found) = about.GetGuidValue(&WPD_OBJECT_CONTENT_TYPE) {
                        kind = found;
                    }
                    let time = about.GetValue(&WPD_OBJECT_DATE_MODIFIED).ok().and_then(|v| {
                        let v = &v.Anonymous.Anonymous;
                        (v.vt == VT_DATE).then(|| from_days(v.Anonymous.date)).flatten()
                    });
                    let size = about.GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE).unwrap_or(0);
                    all.push(([WPD_CONTENT_TYPE_FOLDER, WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT].contains(&kind), Item { name, at, size, time: time.unwrap_or(0) }));
                }
            }
        }
    }

    fn walk(&self, id: &str, out: &mut Vec<Item>, trouble: &mut Vec<String>) {
        match self.inner(id) {
            Err(e) => trouble.push(e.message()),
            Ok(all) => for (folder, item) in all {
                if folder && !item.name.starts_with('.') {
                    self.walk(&item.at, out, trouble);
                } else if !folder && is_media(&item.name) {
                    out.push(item);
                }
            },
        }
    }

    fn list(&self, trouble: &mut Vec<String>) -> Result<Vec<Item>> {
        let mut out = vec![];
        for (_, store) in self.inner("DEVICE")?.into_iter().filter(|s| s.0) {
            for (_, place) in self.inner(&store.at)?.into_iter().filter(|p| p.0 && is_camera_folder(&p.1.name)) {
                self.walk(&place.at, &mut out, trouble);
            }
        }
        Ok(out)
    }

    fn read(&self, id: &str) -> Result<Stream> {
        let (mut size, mut stream) = (0, None);
        unsafe { self.content.Transfer()?.GetStream(&HSTRING::from(id), &WPD_RESOURCE_DEFAULT, STGM_READ.0, &mut size, &mut stream)? };
        stream.map(Stream).ok_or_else(|| windows::Win32::Foundation::E_POINTER.into())
    }
}

fn is_camera_folder(name: &str) -> bool {
    name.eq_ignore_ascii_case("DCIM") || name.len() >= 6 && name.bytes().take(6).all(|c| c.is_ascii_digit())
}

fn from_days(days: f64) -> Option<u64> {
    let seconds = ((days + 109_205.0) * 86400.0).round();
    if !(seconds > 0.0 && seconds < 3e11) {
        return None;
    }
    let ticks = seconds as u64 * 10_000_000;
    let (mut local, mut utc, mut time) = (SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default());
    unsafe {
        FileTimeToSystemTime(&FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 }, &mut local).ok()?;
        TzSpecificLocalTimeToSystemTime(None, &local, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut time).ok()?;
    }
    Some((time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64)
}

fn list(source: &Source, root: &Path, journal: Option<&Path>) -> std::result::Result<Found, String> {
    let locked = tr("На устройстве не видно фото. Разблокируйте его, разрешите доступ к файлам и попробуйте ещё раз");
    let (mut trouble, mut items) = (vec![], vec![]);
    if source.phone {
        items = Phone::open(&source.id).and_then(|p| p.list(&mut trouble)).map_err(|e| format!("{locked}. {}", e.message()))?;
        if items.is_empty() {
            return Err(locked.into());
        }
    } else {
        walk(&Path::new(&source.id).join("DCIM"), &|name| name.starts_with(['.', '$']), &mut |path, about| {
            let name = file_name(&path);
            if is_media(&name) {
                items.push(Item { name, at: path.to_string_lossy().into_owned(), size: about.len(), time: about.last_write_time() });
            }
        }, &mut trouble);
    }
    let mut known = recall(journal);
    walk(root, &import_skip, &mut |path, about| {
        known.insert(key(&file_name(&path), about.len(), about.last_write_time()));
    }, &mut vec![]);
    let (old, new) = items.into_iter().partition(|i| i.time > 0 && known.contains(&i.key()));
    Ok(Found { new, old, free: safety::free_space(root), trouble })
}

fn import_skip(name: &str) -> bool {
    name.starts_with(['.', '$'])
}

fn recall(journal: Option<&Path>) -> HashSet<Mark> {
    let text = journal.and_then(|j| fs::read_to_string(j).ok()).unwrap_or_default();
    let line = |line: &str| {
        let mut parts = line.splitn(3, '\t');
        Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.to_owned()))
    };
    text.lines().filter_map(line).collect()
}

fn place(draft: &Path, root: &Path, name: &str, day: &str) -> io::Result<PathBuf> {
    let day = day.get(..10).filter(|d| crate::dates::seconds(&format!("{d} 00:00:00")).is_some()).ok_or_else(|| io::Error::other(tr("дата съёмки не читается")))?;
    let dir = root.join(&day[..4]).join(day.replace(':', "-"));
    fs::create_dir_all(&dir)?;
    let name: String = name.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let (stem, end) = name.rsplit_once('.').unwrap_or((&name, ""));
    for n in 1..10000 {
        let target = dir.join(if n == 1 { name.clone() } else { format!("{stem} ({n}).{end}") });
        if !target.exists() {
            fs::rename(draft, &target)?;
            return Ok(target);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

pub fn run(source: &Source, items: &[Item], root: &Path, journal: Option<&Path>, tell: &Tell) -> End {
    tell.total(items.len());
    let phone = if source.phone {
        match Phone::open(&source.id) {
            Ok(phone) => Some(phone),
            Err(e) => return End::fail(tf!("Устройство не открылось: {}", e.message())),
        }
    } else {
        None
    };
    let mut sizes = HashMap::<u64, Vec<PathBuf>>::new();
    walk(root, &import_skip, &mut |path, about| if !files::cloud_only(&about) { sizes.entry(about.len()).or_default().push(path) }, &mut vec![]);
    let decoder = Decoder::new().ok();
    let drafts = root.join(DRAFTS);
    let _ = fs::remove_dir_all(&drafts);
    let (mut count, mut same, mut bytes, mut lines, mut row) = (0, 0, 0, vec![], 0);
    for (n, item) in items.iter().enumerate() {
        if tell.stopped() || row >= 3 {
            break;
        }
        let end = Path::new(&item.name).extension().unwrap_or_default().to_string_lossy().into_owned();
        let draft = drafts.join(format!("{n}.{end}"));
        let mut run = || {
            fs::create_dir_all(&drafts)?;
            let mut from: Box<dyn Read> = match &phone {
                Some(phone) => Box::new(phone.read(&item.at)?),
                None => Box::new(File::open(&item.at)?),
            };
            let (size, hash) = copy_checked(&mut *from, &draft, item.time, &tell.stop)?;
            let whole = || phone.is_some() && size > 0 && crate::is_jpeg(&draft) && fs::read(&draft).is_ok_and(|d| !repair::damaged(&d));
            if size != item.size && !whole() {
                return Err(io::Error::other(tr("файл скопировался не полностью")));
            }
            if sizes.get(&size).is_some_and(|all| all.iter().any(|p| digest(p).is_ok_and(|h| h == hash))) {
                fs::remove_file(&draft)?;
                return Ok(None);
            }
            let target = place(&draft, root, &item.name, &image::date(decoder.as_ref(), &draft).text)?;
            sizes.entry(size).or_default().push(target);
            Ok(Some(size))
        };
        match run() {
            Ok(size) => {
                row = 0;
                (count, same, bytes) = (count + size.is_some() as usize, same + size.is_none() as usize, bytes + size.unwrap_or(0));
                if let Some(journal) = journal {
                    let (time, size, name) = item.key();
                    let _ = fs::OpenOptions::new().create(true).append(true).open(journal).and_then(|mut f| writeln!(f, "{time}\t{size}\t{name}"));
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => break,
            Err(e) if e.kind() == ErrorKind::StorageFull => {
                lines.push(tr("На диске кончилось место").into());
                break;
            }
            Err(e) => {
                row += 1;
                let _ = fs::remove_file(&draft);
                lines.push(format!("{}: {e}", item.name));
            }
        }
        tell.one();
    }
    let _ = fs::remove_dir_all(&drafts);
    let done = count + same;
    let text = match () {
        _ if tell.stopped() => Err(tf!("Остановлено. Импортировано: {} из {}", done, items.len())),
        _ if done < items.len() => Err(tf!("Импортировано: {} из {}. Наведите, чтобы увидеть, что не удалось", done, items.len())),
        _ if same > 0 => Ok(tf!("Импортировано и проверено: {}, {}. Уже были в архиве: {}", count, file_size(bytes), same)),
        _ => Ok(tf!("Импортировано и проверено: {}, {}", count, file_size(bytes))),
    };
    End { text, lines }
}

impl App {
    pub fn ask_import(&mut self, source: Source, ctx: &Context) {
        if self.job.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let (from, root, ctx) = (source.clone(), self.root.clone(), ctx.clone());
        let journal = self.store.as_ref().map(|s| s.with_file_name("imported.tsv"));
        thread::spawn(move || {
            let _ = tx.send(list(&from, &root, journal.as_deref()));
            ctx.request_repaint();
        });
        self.import = Some(Dialog { source, rx: Some(rx), found: Err(String::new()), all: false });
    }

    pub fn import_window(&mut self, ctx: &Context) {
        let Some(mut job) = self.import.take() else { return };
        match job.rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(found)) => (job.rx, job.found) = (None, found),
            Some(Err(mpsc::TryRecvError::Disconnected)) => (job.rx, job.found) = (None, Err(tr("Работа прервалась из-за ошибки в программе").into())),
            _ => {}
        }
        let (mut go, mut again, mut cancel) = (false, false, false);
        let modal = Modal::new(Id::new("import")).frame(look::dialog()).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.label(RichText::new(tr("Импорт фото и видео")).font(look::strong(18.0)));
            ui.add(Label::new(RichText::new(&job.source.name).color(look::secondary())).truncate());
            ui.add_space(8.0);
            let mut ready = false;
            match &job.found {
                _ if job.rx.is_some() => drop(ui.horizontal(|ui| {
                    ui.add(Spinner::new().size(14.0).color(look::secondary()));
                    ui.label(tr("Ищу фото и видео…"));
                })),
                Err(e) => drop(ui.add(Label::new(RichText::new(e).color(look::danger())).wrap())),
                Ok(found) => {
                    let bytes = |items: &[Item]| items.iter().map(|i| i.size).sum::<u64>();
                    let (new, old) = (bytes(&found.new), bytes(&found.old));
                    if found.old.is_empty() {
                        ui.label(if found.new.is_empty() { tr("Фото и видео нет").to_owned() } else { tf!("Новых: {}, {}", found.new.len(), file_size(new)) });
                    } else {
                        for (all, name, size, about) in [
                            (false, tf!("Только новые: {}", found.new.len()), new, tr("Остальные уже переносились или лежат в архиве")),
                            (true, tf!("Все: {}", found.new.len() + found.old.len()), new + old, tr("Вернёт и те, что вы удалили из архива. Одинаковые файлы дважды не появятся")),
                        ] {
                            if look::row(ui, if job.all == all { icon::CHECK } else { "" }, &name, &file_size(size), 0.0, job.all == all).on_hover_text(about).clicked() {
                                job.all = all;
                            }
                        }
                    }
                    let needed = new + if job.all { old } else { 0 };
                    let room = found.free > needed.saturating_add(64 << 20);
                    ready = room && (!found.new.is_empty() || job.all);
                    ui.add_space(8.0);
                    if !room {
                        let text = tf!("На диске не хватает места: нужно {}, свободно {}", file_size(needed), file_size(found.free));
                        ui.add(Label::new(RichText::new(text).color(look::danger())).wrap());
                    }
                    if !found.trouble.is_empty() {
                        let text = RichText::new(tf!("Не открылись папки: {}", found.trouble.len())).color(look::danger());
                        ui.label(text).on_hover_text(found.trouble[..found.trouble.len().min(20)].join("\n"));
                    }
                    let about = tf!("Лягут по датам в папку {}. На устройстве ничего не изменится", self.root.display());
                    ui.add(Label::new(RichText::new(about).small().color(look::secondary())).wrap());
                }
            }
            ui.add_space(12.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enter = ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(Key::Enter));
                if job.rx.is_none() && job.found.is_err() {
                    again = look::primary(ui, true, tr("Повторить")).clicked() || enter;
                } else {
                    go = look::primary(ui, ready, tr("Импортировать")).clicked() || enter && ready;
                }
                cancel = ui.button(tr("Отмена")).on_hover_text("Esc").clicked();
            });
        });
        if go {
            let Ok(found) = job.found else { return };
            let items = if job.all { [found.new, found.old].concat() } else { found.new };
            self.start_import(job.source, items, ctx);
        } else if again {
            self.ask_import(job.source, ctx);
        } else if !cancel && !modal.should_close() {
            self.import = Some(job);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::tests::quiet;

    #[test]
    fn card_goes_to_dated_folders_once() {
        let dir = std::env::temp_dir().join(format!("viewer-import-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (card, root, journal) = (dir.join("card"), dir.join("архив"), dir.join("imported.tsv"));
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        for d in ["DCIM/100", "DCIM/101", "DCIM/.thumbnails"] {
            fs::create_dir_all(card.join(d)).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        fs::copy(data.join("dated.jpg"), card.join("DCIM/100/1.JPG")).unwrap();
        fs::copy(data.join("dated.webp"), card.join("DCIM/101/1.JPG")).unwrap();
        fs::copy(data.join("plain.jpg"), card.join("DCIM/101/2.jpg")).unwrap();
        fs::write(card.join("DCIM/100/3.MP4"), b"video").unwrap();
        fs::write(card.join("DCIM/100/notes.txt"), b"x").unwrap();
        fs::write(card.join("DCIM/.thumbnails/9.jpg"), b"x").unwrap();
        fs::copy(data.join("plain.jpg"), root.join("другое имя.jpg")).unwrap();
        let source = Source { id: card.to_string_lossy().into_owned(), name: "card".into(), phone: false };
        let look = || list(&source, &root, Some(&journal)).unwrap();
        let go = |items: &[Item]| quiet(|t| run(&source, items, &root, Some(&journal), t)).0;
        let found = look();
        assert_eq!((found.new.len(), found.old.len(), found.trouble.len()), (4, 0, 0));
        let end = go(&found.new);
        assert_eq!(end.text, Ok(tf!("Импортировано и проверено: {}, {}. Уже были в архиве: {}", 3, file_size(fs::metadata(data.join("dated.jpg")).unwrap().len() + fs::metadata(data.join("dated.webp")).unwrap().len() + 5), 1)));
        let first = root.join("2019/2019-02-03/1.JPG");
        assert_eq!(fs::read(&first).unwrap(), fs::read(data.join("dated.jpg")).unwrap());
        assert_eq!(fs::metadata(&first).unwrap().modified().unwrap(), fs::metadata(card.join("DCIM/100/1.JPG")).unwrap().modified().unwrap());
        assert!(!root.join(DRAFTS).exists() && !root.join("2019/2019-02-03/2.jpg").exists());
        let found = look();
        assert_eq!((found.new.len(), found.old.len()), (0, 4));
        fs::remove_file(&first).unwrap();
        let found = look();
        assert_eq!((found.new.len(), found.old.len()), (0, 4));
        assert!(go(&found.old).text.is_ok_and(|t| t.contains(": 3")) && first.exists());
        fs::write(card.join("DCIM/100/1.JPG"), fs::read(data.join("shot.jpg")).unwrap()).unwrap();
        assert_eq!(look().new.len(), 1);
        let gone = Item { name: "4.jpg".into(), at: card.join("4.jpg").to_string_lossy().into_owned(), size: 1, time: 1 };
        let end = go(&[gone]);
        assert!(end.text.is_err() && end.lines.len() == 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn phone_details() {
        assert_eq!(from_days(25569.0 + 0.5).and_then(image::local_time).as_deref(), Some("1970:01:01 12:00:00"));
        assert_eq!((from_days(f64::NAN), from_days(-2e5)), (None, None));
        for (name, yes) in [("DCIM", true), ("202401__", true), ("Download", false), ("2024", false)] {
            assert_eq!(is_camera_folder(name), yes, "{name}");
        }
        assert!(phones().is_ok_and(|all| all.iter().all(|p| p.phone && !p.name.is_empty())));
        assert!(Phone::open("нет такого").is_err());
    }
}
