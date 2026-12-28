use crate::lang::tr;
use std::{
    collections::HashMap,
    fs, io,
    io::Write,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows::{core::HSTRING, Win32::UI::Shell::StrCmpLogicalW};

pub const INI: &str = ".viewer.ini";
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
const FILE_ATTRIBUTE_HIDDEN: u32 = 2;
pub const EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "tif", "tiff", "webp", "heic", "heif",
    "avif", "jxl", "cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "raf", "ora", "svg", "svgz", "ai",
    "psd", "psb", "ico", "tga", "3fr", "crw", "dcr", "erf", "fff", "iiq", "kdc", "mef", "mos", "mrw",
    "nrw", "pef", "rwl", "sr2", "srf", "srw", "x3f",
];
pub const RAW: &[&str] = &[
    "cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "raf", "3fr", "crw", "dcr", "erf", "fff", "iiq",
    "kdc", "mef", "mos", "mrw", "nrw", "pef", "rwl", "sr2", "srf", "srw", "x3f",
];

const VIDEO: [&str; 10] = ["mp4", "mov", "m4v", "avi", "mts", "m2ts", "3gp", "mpg", "mpeg", "mkv"];
pub static NO_CLOUD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static NO_VIDEO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Date {
    pub text: String,
    pub taken: bool,
}

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.when() {
            Some(when) => write!(f, "{}{when}", if self.taken { tr("снято ") } else { tr("файл от ") }),
            None => f.write_str(tr("дата неизвестна")),
        }
    }
}

impl Date {
    pub fn when(&self) -> Option<String> {
        let t = |r: std::ops::Range<usize>| self.text.get(r);
        if crate::lang::english() {
            return Some(format!("{}-{}-{} {}", t(0..4)?, t(5..7)?, t(8..10)?, t(11..16)?));
        }
        Some(format!("{}.{}.{} {}", t(8..10)?, t(5..7)?, t(0..4)?, t(11..16)?))
    }

    fn within(&self, when: &When) -> bool {
        let compare = |mask: &str| {
            let known = std::iter::zip(self.text.bytes(), mask.bytes()).filter(|(_, m)| *m != b'?');
            known.map(|(c, m)| c.cmp(&m)).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal)
        };
        let (after, before) = (compare(&when.from).is_ge(), compare(&when.to).is_le());
        !self.text.is_empty() && if when.wraps { after || before } else { after && before }
    }
}

#[derive(Debug)]
pub struct When {
    from: String,
    to: String,
    wraps: bool,
}

#[derive(Debug)]
pub struct Term {
    pub text: String,
    pub when: Option<When>,
    size: Option<Size>,
}

#[derive(Debug)]
enum Size {
    Pixels([u32; 2]),
    Big { file: bool, from: f64, to: f64 },
}

impl Term {
    pub fn fits(&self, photo: &Photo) -> bool {
        photo.key.contains(&self.text) || self.when.as_ref().is_some_and(|w| photo.date.as_ref().is_some_and(|d| d.within(w)))
            || self.size.as_ref().is_some_and(|s| s.fits(photo))
    }
}

impl Size {
    fn fits(&self, photo: &Photo) -> bool {
        let [w, h] = photo.inside.size;
        match *self {
            Self::Pixels([a, b]) => [w, h] == [a, b] || [w, h] == [b, a],
            Self::Big { file, from, to } => {
                let big = if file { photo.stamp.1 as f64 / 1048576.0 } else { w as f64 * h as f64 / 1e6 };
                big > 0.0 && big > from && big < to
            }
        }
    }
}

fn size_word(word: &str) -> Option<Size> {
    if let Some((a, b)) = word.split_once(['x', 'х', '×', '*']) {
        let side = |t: &str| t.parse::<u32>().ok().filter(|n| *n >= 100);
        return Some(Size::Pixels([side(a)?, side(b)?]));
    }
    let more = ["больше", "более", "more", "over", "більше", "больш", "ponad", "powyżej", ">"];
    let less = ["меньше", "менее", "less", "under", "менше", "менш", "poniżej", "<"];
    let cut = |list: &[&str]| list.iter().find_map(|w| word.strip_prefix(w));
    let (sign, rest) = cut(&more).map(|r| (1, r)).or_else(|| cut(&less).map(|r| (-1, r))).unwrap_or((0, word));
    let units = [("мп", false, 1.0), ("mpx", false, 1.0), ("mp", false, 1.0), ("мб", true, 1.0), ("mb", true, 1.0), ("кб", true, 1.0 / 1024.0), ("kb", true, 1.0 / 1024.0)];
    let (number, file, unit) = units.iter().find_map(|(name, file, unit)| Some((rest.strip_suffix(name)?, *file, *unit)))?;
    let n = number.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.0)?;
    let (from, to) = match sign {
        1 => (n, f64::INFINITY),
        -1 => (0.0, n),
        _ => (n - 0.5, n + 0.5),
    };
    Some(Size::Big { file, from: from * unit, to: to * unit })
}

type Parts = [Option<u32>; 3];

const MONTHS: [[[&str; 2]; 12]; crate::lang::LANGS.len()] = [RU, EN, UK, BE, PL];

const RU: [[&str; 2]; 12] = [
    ["январь", "января"], ["февраль", "февраля"], ["март", "марта"], ["апрель", "апреля"],
    ["май", "мая"], ["июнь", "июня"], ["июль", "июля"], ["август", "августа"],
    ["сентябрь", "сентября"], ["октябрь", "октября"], ["ноябрь", "ноября"], ["декабрь", "декабря"],
];

const EN: [[&str; 2]; 12] = [
    ["january"; 2], ["february"; 2], ["march"; 2], ["april"; 2], ["may"; 2], ["june"; 2],
    ["july"; 2], ["august"; 2], ["september"; 2], ["october"; 2], ["november"; 2], ["december"; 2],
];

const UK: [[&str; 2]; 12] = [
    ["січень", "січня"], ["лютий", "лютого"], ["березень", "березня"], ["квітень", "квітня"],
    ["травень", "травня"], ["червень", "червня"], ["липень", "липня"], ["серпень", "серпня"],
    ["вересень", "вересня"], ["жовтень", "жовтня"], ["листопад", "листопада"], ["грудень", "грудня"],
];

const BE: [[&str; 2]; 12] = [
    ["студзень", "студзеня"], ["люты", "лютага"], ["сакавік", "сакавіка"], ["красавік", "красавіка"],
    ["май", "мая"], ["чэрвень", "чэрвеня"], ["ліпень", "ліпеня"], ["жнівень", "жніўня"],
    ["верасень", "верасня"], ["кастрычнік", "кастрычніка"], ["лістапад", "лістапада"], ["снежань", "снежня"],
];

const PL: [[&str; 2]; 12] = [
    ["styczeń", "stycznia"], ["luty", "lutego"], ["marzec", "marca"], ["kwiecień", "kwietnia"],
    ["maj", "maja"], ["czerwiec", "czerwca"], ["lipiec", "lipca"], ["sierpień", "sierpnia"],
    ["wrzesień", "września"], ["październik", "października"], ["listopad", "listopada"], ["grudzień", "grudnia"],
];

pub fn month_title(month: &str) -> String {
    let names = MONTHS[crate::lang::now()].map(|m| m[0]);
    let name = month.get(5..7).and_then(|m| names.get(m.parse::<usize>().ok()?.checked_sub(1)?));
    let Some(name) = name else { return tr("Без даты").into() };
    let first = name.chars().next().unwrap();
    format!("{}{} {}", first.to_uppercase(), &name[first.len_utf8()..], &month[..4])
}

fn month(word: &str) -> Option<u32> {
    let plain = |w: &str| w.replace('ń', "n").replace('ś', "s").replace('ź', "z");
    let word = plain(word);
    let i = (0..12).find(|&i| word.chars().count() >= 3 && [crate::lang::now(), 0, 1].iter().any(|&l| MONTHS[l][i].iter().any(|m| plain(m).starts_with(&word))))?;
    Some(i as u32 + 1)
}

fn date_word(word: &str) -> Option<Parts> {
    let word = word.trim_end_matches(',');
    if let Some(m) = month(word) {
        return Some([None, Some(m), None]);
    }
    let parts: Vec<&str> = word.trim_end_matches('.').split(['.', '-', '/']).collect();
    if !parts.iter().all(|p| [1, 2, 4].contains(&p.len()) && p.bytes().all(|c| c.is_ascii_digit())) {
        return None;
    }
    let n: Vec<_> = parts.iter().map(|p| p.parse::<u32>().ok()).collect();
    let years: Vec<bool> = parts.iter().map(|p| p.len() == 4).collect();
    let [y, m, d] = match years[..] {
        [true] => [n[0], None, None],
        [false] => [None, None, n[0]],
        [true, false] => [n[0], n[1], None],
        [false, true] => [n[1], n[0], None],
        [false, false] => [None, n[1], n[0]],
        [true, false, false] => [n[0], n[1], n[2]],
        [false, false, true] => [n[2], n[1], n[0]],
        _ => return None,
    };
    let good = y.is_none_or(|y| (1900..2100).contains(&y)) && m.is_none_or(|m| (1..=12).contains(&m)) && d.is_none_or(|d| (1..=31).contains(&d));
    good.then_some([y, m, d])
}

fn date_words(words: &[&str]) -> Option<Parts> {
    let parts: Vec<Parts> = words.iter().map(|w| date_word(w)).collect::<Option<_>>()?;
    let kinds: Vec<_> = parts.iter().map(|p| p.map(|v| v.is_some())).collect();
    const Y: [bool; 3] = [true, false, false];
    const M: [bool; 3] = [false, true, false];
    const D: [bool; 3] = [false, false, true];
    let known = kinds.len() == 1 || [&[D, M][..], &[M, D], &[M, Y], &[D, M, Y], &[M, D, Y]].contains(&&kinds[..]);
    known.then(|| std::array::from_fn(|i| parts.iter().find_map(|p| p[i])))
}

fn mask([y, m, d]: Parts) -> String {
    let part = |v: Option<u32>, width| v.map_or("?".repeat(width), |v| format!("{v:0width$}"));
    format!("{}:{}:{}", part(y, 4), part(m, 2), part(d, 2))
}

fn between(mut a: Parts, mut b: Parts) -> Option<When> {
    let (year_a, year_b) = (a[0], b[0]);
    a[0] = year_a.or(year_b);
    b[0] = year_b.or(year_a);
    if a[0].is_none() || year_a.is_none() {
        a[1] = a[1].or(b[1]);
    }
    let vague = |p: Parts| p[1].is_none() && (p[2].is_some() || p[0].is_none());
    if vague(a) || vague(b) {
        return None;
    }
    let edge = |p: Parts, m, d| (p[0], p[1].unwrap_or(m), p[2].unwrap_or(d));
    let mut wraps = false;
    if edge(a, 1, 1) > edge(b, 12, 31) {
        match (year_a, year_b) {
            (None, None) => wraps = true,
            (None, Some(y)) => a[0] = Some(y - 1),
            (Some(y), None) => b[0] = Some(y + 1),
            _ => std::mem::swap(&mut a, &mut b),
        }
    }
    Some(When { from: mask(a), to: mask(b), wraps })
}

pub fn terms(query: &str) -> Vec<Term> {
    let query = query.to_lowercase();
    let all: Vec<&str> = query.split_whitespace().collect();
    let (mut words, mut sizes, mut next) = (vec![], vec![], 0);
    while next < all.len() {
        let found = (1..=3).rev().filter_map(|n| Some((n, size_word(&all.get(next..next + n)?.concat())?))).next();
        let count = found.as_ref().map_or(1, |f| f.0);
        match found {
            Some((_, size)) => sizes.push(Term { text: all[next..next + count].join(" "), when: None, size: Some(size) }),
            None => words.push(all[next]),
        }
        next += count;
    }
    let mut bits: Vec<(&str, usize)> = vec![];
    for (i, word) in words.iter().enumerate() {
        let hyphen = word.split_once('-').is_some_and(|(a, b)| {
            let clear = |w: &str| w.contains('.') || month(w).is_some();
            let year = |w: &str| w.len() == 4;
            date_word(a).is_some() && date_word(b).is_some() && !b.contains('-')
                && (clear(a) || clear(b) || (year(a) && year(b)) || words.get(i + 1).is_some_and(|w| month(w).is_some()))
        });
        let dash = |c: char| c == '–' || c == '—' || (c == '-' && (hyphen || *word == "-"));
        for (n, bit) in word.split(dash).enumerate() {
            if n > 0 {
                bits.push(("–", i));
            }
            if !bit.is_empty() {
                bits.push((bit, i));
            }
        }
    }
    let phrase = |from: usize, to: usize| date_words(&bits.get(from..to)?.iter().map(|b| b.0).collect::<Vec<_>>());
    let mut out = vec![];
    let mut done = 0;
    for i in 0..bits.len() {
        let left = (1..=3).rev().filter(|n| *n <= i).find_map(|n| Some((i - n, phrase(i - n, i)?)));
        let right = (1..=3).rev().find_map(|n| Some((i + n, phrase(i + 1, i + 1 + n)?)));
        let (Some((mut first, a)), Some((last, b))) = (left, right) else { continue };
        let since = first > 0 && ["с", "со", "from", "з", "із", "са", "od"].contains(&bits[first - 1].0);
        if bits[i].0 != "–" && !(["по", "to", "до", "па", "да", "do"].contains(&bits[i].0) && since) {
            continue;
        }
        first -= since as usize;
        let (first, last) = (bits[first].1, bits[last].1);
        let Some(when) = between(a, b).filter(|_| first >= done) else { continue };
        out.extend(single(&words, done..first));
        out.push(Term { text: words[first..=last].join(" "), when: Some(when), size: None });
        done = last + 1;
    }
    out.extend(single(&words, done..words.len()));
    out.extend(sizes);
    out
}

fn single(words: &[&str], range: std::ops::Range<usize>) -> Vec<Term> {
    let range_start = range.start;
    let term = |i: usize| {
        let near = |w: Option<&&str>| w.is_some_and(|w| month(w).is_some());
        let day = near(words.get(i + 1)) || (i > range_start && near(words.get(i - 1)));
        let parts = date_word(words[i]).filter(|p| day || p[0].is_some() || p[1].is_some());
        Term { text: words[i].to_owned(), when: parts.map(|p| When { from: mask(p), to: mask(p), wraps: false }), size: None }
    };
    range.map(term).collect()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Order {
    Name,
    OldFirst,
    NewFirst,
}

impl Order {
    pub fn compare(self, a: &Photo, b: &Photo) -> std::cmp::Ordering {
        fn key(p: &Photo) -> Option<&str> {
            Some(&p.date.as_ref()?.text)
        }
        let unread = a.date.is_none().cmp(&b.date.is_none());
        match self {
            Self::Name => std::cmp::Ordering::Equal,
            Self::OldFirst => unread.then_with(|| key(a).cmp(&key(b))),
            Self::NewFirst => unread.then_with(|| key(b).cmp(&key(a))),
        }
    }
}

#[derive(Clone)]
pub struct Photo {
    pub path: PathBuf,
    pub key: String,
    pub starred: bool,
    pub turns: u8,
    pub date: Option<Date>,
    pub stamp: Stamp,
    pub albums: Vec<String>,
    pub caption: Option<String>,
    pub tags: Option<String>,
    pub fixed: Option<String>,
    pub words: Option<String>,
    pub inside: Inside,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inside {
    pub date: Option<Date>,
    pub tags: String,
    pub caption: String,
    pub gear: String,
    pub size: [u32; 2],
}

impl Photo {
    pub fn tags(&self) -> &str {
        self.tags.as_deref().unwrap_or(&self.inside.tags)
    }

    pub fn index(&mut self) {
        let fixed = |date: &Date| self.fixed.clone().map_or_else(|| date.clone(), |text| Date { text, taken: true });
        self.date = self.inside.date.as_ref().map(fixed);
        let mut key = file_name(&self.path);
        for more in [self.tags(), self.caption.as_deref().unwrap_or(&self.inside.caption), &self.inside.gear, self.words.as_deref().unwrap_or("")] {
            if !more.is_empty() {
                key += "\n";
                key += more;
            }
        }
        self.key = key.to_lowercase();
    }

    pub fn recall_words(&mut self, seen: &crate::words::Seen) {
        if let Some((_, words)) = seen.get(&self.path).filter(|s| s.0 == self.stamp && s.0 != (0, 0)) {
            self.words = Some(words.clone());
        }
    }

    pub fn recall(&mut self, known: &crate::timeline::Known) {
        if let Some((_, inside)) = known.get(&self.path).filter(|k| k.0 == self.stamp && k.0 != (0, 0)) {
            self.inside = inside.clone();
            self.index();
        }
    }
}

pub type Stamp = (u64, u64);

pub struct Folder {
    pub path: PathBuf,
    pub photos: Vec<Photo>,
    pub albums: Vec<(String, String)>,
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

impl Folder {
    pub fn arrange(&mut self, order: Order) {
        let name = |p: &Photo| HSTRING::from(p.path.file_name().unwrap_or_default());
        let mut keyed: Vec<_> = self.photos.drain(..).map(|p| (name(&p), p)).collect();
        keyed.sort_by(|a, b| order.compare(&a.1, &b.1).then_with(|| unsafe { StrCmpLogicalW(&a.0, &b.0) }.cmp(&0)));
        self.photos.extend(keyed.into_iter().map(|k| k.1));
    }
}

#[derive(Clone, Default, PartialEq)]
pub struct Reach {
    pub whole: bool,
    pub hidden: Vec<PathBuf>,
}

const SYSTEM: [&str; 13] = ["windows", "windows.old", "program files", "program files (x86)", "recovery", "perflogs", "msocache", "config.msi", "esd", "inetpub", "onedrivetemp", "msi", "amd"];
const NOISE: [&str; 7] = ["appdata", "programdata", "node_modules", "site-packages", "steamapps", "system volume information", "__pycache__"];
const PERSONAL: [&str; 5] = ["desktop", "downloads", "documents", "pictures", "videos"];
const TINY: u64 = 10_000;

pub fn profile() -> PathBuf {
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default()
}

impl Reach {
    fn skips(&self, dir: &Path) -> bool {
        let name = file_name(dir).to_lowercase();
        let top = dir.parent().is_some_and(|p| p.parent().is_none());
        self.hidden.iter().any(|h| h == dir) || self.whole && (NOISE.contains(&&name[..]) || top && SYSTEM.contains(&&name[..]))
    }

    // ponytail: три и больше DLL рядом считаются папкой программы, фото из неё видны только через «Выбрать другую папку».
    fn program(&self, dir: &Path) -> bool {
        let (mut libraries, own) = (0, dir.parent().is_none() || PERSONAL.contains(&&file_name(dir).to_lowercase()[..]));
        self.whole && fs::read_dir(dir).is_ok_and(|all| all.flatten().any(|e| {
            let name = e.file_name();
            libraries += Path::new(&name).extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) as usize;
            libraries >= 3 && !own || name == ".git"
        }))
    }

    pub fn covers(&self, dir: &Path) -> bool {
        !dir.ancestors().any(|d| self.skips(d) || self.program(d))
    }
}

pub fn scan(dir: &Path, deep: bool, reach: &Reach, seen: &[PathBuf], found: &mut dyn FnMut(Folder) -> bool) -> bool {
    if reach.skips(dir) || seen.iter().any(|s| s == dir) || reach.program(dir) {
        return true;
    }
    let Some((folder, dirs)) = read_folder(dir, reach.whole) else { return true };
    (folder.photos.is_empty() || found(folder)) && (!deep || dirs.iter().all(|d| scan(d, deep, reach, seen, found)))
}

pub fn drives() -> Vec<PathBuf> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    const FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    let all = (0..26).filter(|n| mask >> n & 1 == 1).map(|n| format!("{}:\\", (b'A' + n) as char));
    all.filter(|d| unsafe { GetDriveTypeW(&HSTRING::from(&d[..])) } == FIXED).map(PathBuf::from).collect()
}

pub fn is_video(path: &Path) -> bool {
    path.extension().is_some_and(|e| VIDEO.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn is_shown(path: &Path) -> bool {
    is_photo(path) || is_video(path) && !NO_VIDEO.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn is_photo(path: &Path) -> bool {
    path.extension().is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

pub fn hidden(path: &Path) -> bool {
    path.iter().any(|n| n.to_string_lossy().starts_with(['.', '$']))
}

pub fn read_folder(dir: &Path, whole: bool) -> Option<(Folder, Vec<PathBuf>)> {
    use std::os::windows::fs::MetadataExt;
    let entries = fs::read_dir(dir).ok()?;
    let (mut dirs, mut files) = (vec![], vec![]);
    let mut stamps = std::collections::HashMap::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        let name = file_name(&path);
        if hidden(Path::new(&name)) {
            continue;
        }
        if whole {
            const UNSEEN: u32 = 2;
            let Ok(about) = entry.metadata() else { continue };
            let picture = ["ico", "tga", "svg", "svgz"].iter().any(|x| path.extension().is_some_and(|e| e.eq_ignore_ascii_case(x)));
            if about.file_attributes() & UNSEEN != 0 || kind.is_file() && (picture || about.file_size() < TINY) {
                continue;
            }
        }
        if kind.is_dir() {
            dirs.push(path);
        } else if is_shown(&path) {
            let about = entry.metadata().ok();
            let cloud = about.as_ref().is_some_and(crate::files::cloud_only);
            if cloud && NO_CLOUD.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            let stamp = about.filter(|_| !cloud).map(|m| (m.last_write_time(), m.file_size()));
            stamps.insert(path.clone(), stamp.unwrap_or_default());
            files.push(path);
        }
    }
    sort_naturally(&mut dirs);
    sort_naturally(&mut files);
    let ini = if files.is_empty() { String::new() } else { own_marks(dir) };
    let marks = marks(ini.as_bytes());
    let (mut members, names) = albums(&ini);
    let (mut captions, mut tags, mut dates) = (texts(&ini, "caption"), texts(&ini, "keywords"), texts(&ini, "date"));
    let photos = files
        .into_iter()
        .map(|path| {
            let key = file_name(&path).to_lowercase();
            let (starred, turns) = marks.get(&key).copied().unwrap_or_default();
            let stamp = stamps.get(&path).copied().unwrap_or_default();
            let albums = members.remove(&key).unwrap_or_default();
            let caption = captions.remove(&key);
            let tags = tags.remove(&key).map(|t| crate::tags::split(&t).join(","));
            let fixed = dates.remove(&key).filter(|d| crate::dates::seconds(d).is_some());
            let mut photo = Photo { path, key, starred, turns, date: None, stamp, albums, caption, tags, fixed, words: None, inside: Inside::default() };
            photo.index();
            photo
        })
        .collect();
    Some((Folder { path: dir.to_owned(), photos, albums: names }, dirs))
}

fn sort_naturally(paths: &mut Vec<PathBuf>) {
    let mut keyed: Vec<_> =
        paths.drain(..).map(|p| (HSTRING::from(p.file_name().unwrap_or_default()), p)).collect();
    keyed.sort_by(|a, b| unsafe { StrCmpLogicalW(&a.0, &b.0) }.cmp(&0));
    paths.extend(keyed.into_iter().map(|k| k.1));
}

fn section(line: &str) -> Option<String> {
    let line = line.trim_start_matches('\u{feff}').trim();
    Some(line.strip_prefix('[')?.strip_suffix(']')?.to_lowercase())
}

fn star_value(line: &str) -> Option<bool> {
    let (key, value) = line.split_once('=')?;
    key.trim().eq_ignore_ascii_case("star").then(|| value.trim().eq_ignore_ascii_case("yes"))
}

fn turns_value(line: &str) -> Option<u8> {
    let (key, value) = line.split_once('=')?;
    let turns = value.trim().strip_prefix("rotate(")?.strip_suffix(')')?.trim().parse::<i32>().ok()?;
    key.trim().eq_ignore_ascii_case("rotate").then_some(turns.rem_euclid(4) as u8)
}

fn marks(ini: &[u8]) -> HashMap<String, (bool, u8)> {
    let (mut current, mut out) = (String::new(), HashMap::<_, (bool, u8)>::new());
    for line in String::from_utf8_lossy(ini).lines() {
        if let Some(name) = section(line) {
            current = name;
        } else if let Some(starred) = star_value(line) {
            out.entry(current.clone()).or_default().0 = starred;
        } else if let Some(turns) = turns_value(line) {
            out.entry(current.clone()).or_default().1 = turns;
        }
    }
    out
}

fn texts(ini: &str, wanted: &str) -> HashMap<String, String> {
    let (mut current, mut out) = (String::new(), HashMap::new());
    for line in ini.lines() {
        if let Some(name) = section(line) {
            current = name;
        } else if let Some((_, text)) = line.split_once('=').filter(|(key, _)| key.trim().eq_ignore_ascii_case(wanted)) {
            out.insert(current.clone(), text.trim().to_owned());
        }
    }
    out
}

fn albums(ini: &str) -> (HashMap<String, Vec<String>>, Vec<(String, String)>) {
    let (mut current, mut members, mut names) = (String::new(), HashMap::new(), vec![]);
    for line in ini.lines() {
        if let Some(name) = section(line) {
            current = name;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim().to_lowercase();
        if let Some(token) = current.strip_prefix(".album:").filter(|_| key == "name") {
            names.push((token.to_owned(), value.trim().to_owned()));
        } else if key == "albums" {
            let tokens: Vec<_> = value.split(',').map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect();
            members.insert(current.clone(), tokens);
        }
    }
    (members, names)
}

pub fn set_albums(dir: &Path, values: &[(String, Vec<String>)], names: &HashMap<String, String>) -> io::Result<()> {
    let _guard = writing();
    let old = read_ini(dir)?;
    let lines: Vec<_> = values.iter().map(|(file, tokens)| (file.clone(), (!tokens.is_empty()).then(|| tokens.join(",")))).collect();
    let mut new = with_values(&old, "albums", &lines);
    let mut known: std::collections::HashSet<_> = albums(&new).1.into_iter().map(|a| a.0).collect();
    for token in values.iter().flat_map(|v| &v.1) {
        if let Some(name) = names.get(token).filter(|_| known.insert(token.clone())) {
            open_section(&mut new, &format!(".album:{token}"));
            new += &format!("name={name}\r\ntoken={token}\r\n");
        }
    }
    write_ini(dir, &old, &new)
}

fn with_values(ini: &str, key: &str, values: &[(String, Option<String>)]) -> String {
    let all: HashMap<String, &Option<String>> = values.iter().map(|(name, value)| (name.to_lowercase(), value)).collect();
    let mut left = all.clone();
    let (mut inside, mut out) = (false, String::new());
    for line in ini.split_inclusive('\n') {
        if let Some(s) = section(line) {
            inside = all.contains_key(&s);
            out += line;
            if let Some(Some(value)) = left.remove(&s) {
                if !line.ends_with('\n') {
                    out += "\r\n";
                }
                out += &format!("{key}={value}\r\n");
            }
        } else if !(inside && line.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))) {
            out += line;
        }
    }
    for (name, _) in values {
        if let Some(Some(value)) = left.remove(&name.to_lowercase()) {
            open_section(&mut out, name);
            out += &format!("{key}={value}\r\n");
        }
    }
    out
}

pub fn folder_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    let name = |n: &std::ffi::OsStr| HSTRING::from(n);
    let differ = a.iter().zip(b.iter()).map(|(a, b)| unsafe { StrCmpLogicalW(&name(a), &name(b)) }.cmp(&0)).find(|o| o.is_ne());
    differ.unwrap_or_else(|| a.iter().count().cmp(&b.iter().count()))
}

pub fn set_turns(photo: &Path, turns: u8) -> io::Result<()> {
    set_values(photo.parent().unwrap_or(photo), "rotate", &[(file_name(photo), turns_text(turns))])
}

#[cfg(test)]
pub fn set_star(photo: &Path, on: bool) -> io::Result<()> {
    set_values(photo.parent().unwrap_or(photo), "star", &[(file_name(photo), on.then(|| "yes".into()))])
}

pub fn set_text(photo: &Path, key: &str, text: &str) -> io::Result<()> {
    set_values(photo.parent().unwrap_or(photo), key, &[(file_name(photo), Some(text.into()))])
}

pub fn turns_text(turns: u8) -> Option<String> {
    (turns != 0).then(|| format!("rotate({turns})"))
}

pub fn set_values(dir: &Path, key: &str, values: &[(String, Option<String>)]) -> io::Result<()> {
    let _guard = writing();
    let old = read_ini(dir)?;
    write_ini(dir, &old, &with_values(&old, key, values))
}

fn writing() -> std::sync::MutexGuard<'static, ()> {
    WRITING.lock().unwrap_or_else(|e| e.into_inner())
}

fn own_marks(dir: &Path) -> String {
    match fs::read(dir.join(INI)) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let _guard = writing();
            let text = read_ini(dir).unwrap_or_default();
            if !text.is_empty() && !dir.join(INI).exists() {
                let _ = write_ini(dir, "", &text);
            }
            text
        }
        Err(_) => String::new(),
    }
}

fn from_old(dir: &Path) -> String {
    let source = fs::read(dir.join(".picasa.ini")).unwrap_or_default();
    let (mut current, mut opened, mut out) = (String::new(), false, String::new());
    for line in String::from_utf8_lossy(&source).lines() {
        if section(line).is_some() {
            (current, opened) = (line.trim_start_matches('\u{feff}').trim().to_owned(), false);
            continue;
        }
        let key = line.split_once('=').map_or("", |l| l.0).trim().to_lowercase();
        let ours: &[&str] = if current.to_lowercase().starts_with("[.album:") { &["name", "token"] } else { &["star", "rotate", "albums", "caption", "keywords"] };
        if ours.contains(&&key[..]) && !current.is_empty() {
            if !std::mem::replace(&mut opened, true) {
                out += &format!("{current}\r\n");
            }
            out += &format!("{}\r\n", line.trim());
        }
    }
    out
}

fn read_ini(dir: &Path) -> io::Result<String> {
    match fs::read(dir.join(INI)) {
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, tr(".viewer.ini не в UTF-8, файл не изменён"))
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(from_old(dir)),
        Err(e) => Err(e),
    }
}

pub fn carry(files: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    let _guard = writing();
    let mut groups = std::collections::BTreeMap::<_, HashMap<String, String>>::new();
    for (old, new) in files {
        let dirs = (old.parent().unwrap_or(old), new.parent().unwrap_or(new));
        groups.entry(dirs).or_default().insert(file_name(old).to_lowercase(), file_name(new));
    }
    for ((from, to), names) in groups {
        let mut found = HashMap::<&str, String>::new();
        let source = read_ini(from)?;
        let (members, titles) = albums(&source);
        let mut wanted: Vec<_> = names.keys().filter_map(|n| members.get(n)).flatten().cloned().collect();
        wanted.sort();
        wanted.dedup();
        let mut current = None;
        for line in source.lines() {
            if let Some(name) = section(line) {
                current = names.get(&name);
            } else if let Some(name) = current.filter(|_| !line.trim().is_empty()) {
                *found.entry(name).or_default() += &format!("{line}\r\n");
            }
        }
        let mut taken: std::collections::HashSet<_> = names.values().map(|n| n.to_lowercase()).collect();
        if from == to {
            taken.extend(names.keys().cloned());
        }
        let old = read_ini(to)?;
        let (mut new, mut skip) = (String::new(), false);
        for line in old.split_inclusive('\n') {
            skip = section(line).map_or(skip, |name| taken.contains(&name));
            if !skip {
                new += line;
            }
        }
        let mut found: Vec<_> = found.into_iter().collect();
        found.sort();
        for (name, text) in found {
            open_section(&mut new, name);
            new += &text;
        }
        let known = albums(&new).1;
        for (token, name) in titles.iter().filter(|t| wanted.contains(&t.0) && known.iter().all(|k| k.0 != t.0)) {
            open_section(&mut new, &format!(".album:{token}"));
            new += &format!("name={name}\r\ntoken={token}\r\n");
        }
        write_ini(to, &old, &new)?;
    }
    Ok(())
}

fn open_section(ini: &mut String, name: &str) {
    if !ini.is_empty() && !ini.ends_with('\n') {
        *ini += "\r\n";
    }
    *ini += &format!("[{name}]\r\n");
}

fn write_ini(dir: &Path, old: &str, new: &str) -> io::Result<()> {
    if new == old {
        return Ok(());
    }
    // Через временный файл: сбой посреди записи не испортит отметки.
    let tmp = dir.join(".viewer.ini.tmp");
    let write = || {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .attributes(FILE_ATTRIBUTE_HIDDEN)
            .open(&tmp)?;
        file.write_all(new.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dir.join(INI))
    };
    let _ = fs::remove_file(&tmp);
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_value(ini: &str, name: &str, key: &str, value: Option<&str>) -> String {
        with_values(ini, key, &[(name.into(), value.map(Into::into))])
    }

    #[test]
    fn marks_travel_with_files() {
        let dir = std::env::temp_dir().join(format!("viewer-carry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let source = "[Folder]\r\nname=x\r\n[IMG_1.jpg]\r\nstar=yes\r\ncaption=Море\r\n[img_2.jpg]\r\nrotate=rotate(1)\r\n";
        fs::write(a.join(INI), source).unwrap();
        fs::write(b.join(INI), "[old.jpg]\r\nstar=yes\r\n[img_1 (2).jpg]\r\nrotate=rotate(3)\r\n").unwrap();
        let files = [("img_1.jpg", "IMG_1 (2).jpg"), ("IMG_2.JPG", "IMG_2.JPG"), ("3.jpg", "3.jpg")];
        carry(&files.map(|(old, new)| (a.join(old), b.join(new)))).unwrap();
        let text = fs::read_to_string(b.join(INI)).unwrap();
        assert_eq!(text, "[old.jpg]\r\nstar=yes\r\n[IMG_1 (2).jpg]\r\nstar=yes\r\ncaption=Море\r\n[IMG_2.JPG]\r\nrotate=rotate(1)\r\n");
        assert_eq!(fs::read_to_string(a.join(INI)).unwrap(), source);
        carry(&[(b.join("9.jpg"), dir.join("9.jpg"))]).unwrap();
        assert!(!dir.join(INI).exists());
        set_values(&b, "star", &[("old.jpg".into(), None), ("new.jpg".into(), Some("yes".into())), ("img_2.jpg".into(), Some("yes".into()))]).unwrap();
        let marks = marks(&fs::read(b.join(INI)).unwrap());
        assert_eq!((marks.get("old.jpg"), marks["new.jpg"], marks["img_2.jpg"]), (None, (true, 0), (true, 1)));
        fs::remove_dir_all(&dir).unwrap();
        let mut order = ["C:\\p\\b10", "C:\\p\\b2\\x", "C:\\p", "C:\\p\\b2"].map(PathBuf::from);
        order.sort_by(|a, b| folder_order(a, b));
        assert_eq!(order, ["C:\\p", "C:\\p\\b2", "C:\\p\\b2\\x", "C:\\p\\b10"].map(PathBuf::from));
    }

    #[test]
    fn albums_of_old_marks() {
        let ini = "[encoding]\r\nutf8=1\r\n[.album:0A1b]\r\nname=Крым 2010\r\ntoken=0A1b\r\ndate=2010-07-26T21:05:58+02:00\r\n[IMG_1.jpg]\r\nalbums=0A1b,77\r\nstar=yes\r\n[2.jpg]\r\nalbums=\r\n";
        let (members, names) = albums(ini);
        assert_eq!((&members["img_1.jpg"][..], members["2.jpg"].len(), &names[..]), (&["0a1b".into(), "77".into()][..], 0, &[("0a1b".into(), "Крым 2010".into())][..]));
        let dir = std::env::temp_dir().join(format!("viewer-albums-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join(INI), ini).unwrap();
        let text = |d: &Path| fs::read_to_string(d.join(INI)).unwrap();
        let known = HashMap::from([("77".to_owned(), "Дом".to_owned()), ("0a1b".into(), "Крым 2010".into())]);
        set_albums(&a, &[("2.jpg".into(), vec!["77".into(), "0a1b".into()])], &known).unwrap();
        assert_eq!(text(&a), ini.replace("albums=\r\n", "albums=77,0a1b\r\n") + "[.album:77]\r\nname=Дом\r\ntoken=77\r\n");
        set_albums(&a, &[("2.jpg".into(), vec!["77".into()])], &known).unwrap();
        carry(&[(a.join("2.jpg"), b.join("2.jpg"))]).unwrap();
        assert_eq!(text(&b), "[2.jpg]\r\nalbums=77\r\n[.album:77]\r\nname=Дом\r\ntoken=77\r\n");
        set_albums(&b, &[("2.jpg".into(), vec![])], &known).unwrap();
        assert!(albums(&text(&b)).0.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_marks_are_read_once_and_never_changed() {
        let dir = std::env::temp_dir().join(format!("viewer-own-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("1.jpg"), "").unwrap();
        fs::write(dir.join("2.jpg"), "").unwrap();
        let old = "\u{feff}[Folder]\r\nname=x\r\n[.album:0a]\r\nname=Дом\r\ntoken=0a\r\ndate=1\r\n[1.jpg]\r\nfaces=rect64(1),2\r\nstar=yes\r\nalbums=0a\r\ncaption=Море\r\n[2.jpg]\r\ncrop=1\r\n";
        fs::write(dir.join(".picasa.ini"), old).unwrap();
        let read = || { let f = read_folder(&dir, false).unwrap().0; (f.photos[0].starred, f.photos[0].albums.clone(), f.photos[1].starred, f.albums) };
        let first = (true, vec!["0a".to_owned()], false, vec![("0a".to_owned(), "Дом".to_owned())]);
        assert_eq!(read(), first);
        assert_eq!(fs::read_to_string(dir.join(INI)).unwrap(), "[.album:0a]\r\nname=Дом\r\ntoken=0a\r\n[1.jpg]\r\nstar=yes\r\nalbums=0a\r\ncaption=Море\r\n");
        set_star(&dir.join("2.jpg"), true).unwrap();
        assert_eq!(fs::read_to_string(dir.join(".picasa.ini")).unwrap(), old);
        fs::remove_file(dir.join(".picasa.ini")).unwrap();
        assert_eq!(read(), (true, first.1, true, first.3));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sizes_in_search() {
        let mut photo = Photo { path: "C:\\1.jpg".into(), key: String::new(), starred: false, turns: 0, date: None, stamp: (1, 6 << 20), albums: vec![], caption: None, tags: None, fixed: None, words: None, inside: Inside::default() };
        photo.inside = Inside { size: [4000, 3000], gear: "Canon EOS 5D\nEF 50mm f/1.8".into(), caption: "Дом у реки".into(), ..Default::default() };
        photo.index();
        let fits = |query: &str| terms(query).iter().all(|t| t.fits(&photo));
        for yes in ["12 мп", "больше 10 мп", ">10мп", "< 12,5 Mp", "больше 5 МБ меньше 7 мб", "3000x4000", "4000 × 3000", "canon 50mm 12мп", "у реки", "> 900 кб", "canon больше 5мб дом"] {
            assert!(fits(yes), "{yes}");
        }
        for no in ["больше 12 мп", "меньше 6 мб", "8 мп", "4000x3001", "nikon", "больше", "12 мп nikon"] {
            assert!(!fits(no), "{no}");
        }
        assert_eq!(terms("10x15 больше 2019").len(), 3);
    }

    #[test]
    fn dates_in_search() {
        let show = |t: Term| match t.when {
            None => "-".to_owned(),
            Some(w) if w.from == w.to => w.from,
            Some(w) => format!("{}..{}{}", w.from, w.to, if w.wraps { " через год" } else { "" }),
        };
        for (query, expected) in [
            ("2019", "2019:??:??"),
            ("июль 2019", "????:07:?? 2019:??:??"),
            ("3 июля", "????:??:03 ????:07:??"),
            ("мая", "????:05:??"),
            ("07.2019", "2019:07:??"),
            ("03.07.", "????:07:03"),
            ("3.7.2019 2019-07-03 2019-07", "2019:07:03 2019:07:03 2019:07:??"),
            ("3 img_2019 13.2019 32.01 1850 ма марина 2019- - по", "- - - - - - - - - -"),
            ("2018-2020", "2018:??:??..2020:??:??"),
            ("крым 2018 – 2020 img", "- 2018:??:??..2020:??:?? -"),
            ("с 2018 по 2020", "2018:??:??..2020:??:??"),
            ("2020—2018", "2018:??:??..2020:??:??"),
            ("июнь-август", "????:06:??..????:08:??"),
            ("июнь - август 2019", "2019:06:??..2019:08:??"),
            ("декабрь-февраль", "????:12:??..????:02:?? через год"),
            ("декабрь-февраль 2020", "2019:12:??..2020:02:??"),
            ("декабрь 2019 – февраль", "2019:12:??..2020:02:??"),
            ("3-15 июля 2019", "2019:07:03..2019:07:15"),
            ("3 июля – 15 августа", "????:07:03..????:08:15"),
            ("с 3 по 15 июля", "????:07:03..????:07:15"),
            ("from 3 to 15 july", "????:07:03..????:07:15"),
            ("july 3, 2019 – august", "2019:07:03..2019:08:??"),
            ("03.07-15.08.2019", "2019:07:03..2019:08:15"),
            ("03.2018-15.08.2019", "2018:03:??..2019:08:15"),
            ("2019-07-03 – 2019-07-10", "2019:07:03..2019:07:10"),
            ("с 3 июля 2018 по 2020 дача", "2018:07:03..2020:??:?? -"),
            ("3 – 15", "- - -"),
            ("img-2019 по 2020", "- - 2020:??:??"),
        ] {
            let found: Vec<_> = terms(query).into_iter().map(show).collect();
            assert_eq!(found.join(" "), expected, "{query}");
        }
        assert_eq!((month_title("2019:07").as_str(), month_title("").as_str()), ("Июль 2019", "Без даты"));
        for (lang, query, expected) in [
            (2, "3 липня 2019", "????:??:03 ????:07:?? 2019:??:??"),
            (2, "з 3 по 15 серпня", "????:08:03..????:08:15"),
            (3, "чэрвень–жнівень 2019", "2019:06:??..2019:08:??"),
            (3, "з 3 па 15 жніўня", "????:08:03..????:08:15"),
            (4, "od 3 do 15 lipca", "????:07:03..????:07:15"),
            (4, "wrzesien 2019 – październik", "2019:09:??..2019:10:??"),
            (4, "липень 3 июля", "- ????:??:03 ????:07:??"),
        ] {
            crate::lang::set(lang);
            let found: Vec<_> = terms(query).into_iter().map(show).collect();
            assert_eq!(found.join(" "), expected, "{query}");
        }
        assert_eq!(month_title("2019:09"), "Wrzesień 2019");
        crate::lang::set(0);
        assert_eq!(terms("2018-2020 дача")[0].text, "2018-2020");
        let fits = |query: &str, date: &str| {
            let date = Date { text: format!("{date} 10:00:00"), taken: true };
            terms(query).iter().all(|t| date.within(t.when.as_ref().unwrap()))
        };
        for (query, date, expected) in [
            ("2018-2020", "2018:01:01", true),
            ("2018-2020", "2020:12:31", true),
            ("2018-2020", "2021:01:01", false),
            ("декабрь-февраль", "2015:01:20", true),
            ("декабрь-февраль", "2015:03:01", false),
            ("3 июля – 15 августа", "2011:07:02", false),
            ("3 июля – 15 августа", "2011:08:15", true),
            ("03.2018-15.08.2019", "2018:03:01", true),
            ("03.2018-15.08.2019", "2019:08:16", false),
            ("3 июля", "2019:07:03", true),
            ("3 июля", "2019:08:03", false),
        ] {
            assert_eq!(fits(query, date), expected, "{query}, {date}");
        }
    }

    #[test]
    fn star_edit_keeps_everything_else() {
        let ini = "[Folder]\r\nname=Море\r\n[a.JPG]\r\nrotate=rotate(1)\r\nstar=yes\r\n[b.jpg]\r\ncrop=1";
        assert_eq!(marks(ini.as_bytes())["a.jpg"], (true, 1));
        assert_eq!(marks(b"[a]\nrotate=rotate(-1)\n[b]\nrotate=x")["a"], (false, 3));
        assert_eq!(with_value(ini, "a.jpg", "star", None), ini.replace("star=yes\r\n", ""));
        assert_eq!(with_value(ini, "A.jpg", "star", Some("yes")).matches("star=yes").count(), 1);
        let both = with_value(ini, "b.jpg", "star", Some("yes"));
        assert_eq!(marks(both.as_bytes())["b.jpg"], (true, 0));
        assert!(both.contains("crop=1") && both.contains("rotate=rotate(1)"));
        let added = with_value(ini, "Фото.jpg", "star", Some("yes"));
        assert!(added.starts_with(ini) && marks(added.as_bytes())["фото.jpg"].0);
        assert_eq!(with_value("", "x.jpg", "star", None), "");
    }

    #[test]
    fn disk_roundtrip() {
        let dir = std::env::temp_dir().join(format!("viewer-test-{}", std::process::id()));
        fs::create_dir_all(dir.join("пусто")).unwrap();
        for name in ["f10.jpg", "f2.jpg", "note.txt"] {
            fs::write(dir.join(name), "").unwrap();
        }
        let read = || {
            let mut all = vec![];
            scan(&dir, true, &Reach::default(), &[], &mut |f| {
                all.push(f);
                true
            });
            assert_eq!(all.len(), 1);
            all.remove(0).photos.iter().map(|p| (file_name(&p.path), p.starred)).collect::<Vec<_>>()
        };
        set_star(&dir.join("f2.jpg"), true).unwrap();
        set_star(&dir.join("f10.jpg"), true).unwrap();
        assert_eq!(read(), [("f2.jpg".into(), true), ("f10.jpg".into(), true)]);
        set_star(&dir.join("f2.jpg"), false).unwrap();
        assert_eq!(read(), [("f2.jpg".into(), false), ("f10.jpg".into(), true)]);
        let ini = || marks(&fs::read(dir.join(INI)).unwrap());
        set_turns(&dir.join("f10.jpg"), 3).unwrap();
        assert_eq!(ini()["f10.jpg"], (true, 3));
        set_turns(&dir.join("f10.jpg"), 0).unwrap();
        assert_eq!(ini()["f10.jpg"], (true, 0));
        fs::remove_file(dir.join(INI)).unwrap();
        fs::write(dir.join(INI), b"[\xd4.jpg]\r\n").unwrap();
        assert!(set_star(&dir.join("f2.jpg"), true).is_err());
        assert_eq!(fs::read(dir.join(INI)).unwrap(), b"[\xd4.jpg]\r\n");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn whole_computer_skips_programs() {
        let dir = std::env::temp_dir().join(format!("viewer-whole-{}", std::process::id()));
        for (name, size) in [("фото/1.jpg", 20_000), ("фото/icon.jpg", 500), ("фото/2.svg", 20_000), ("игра/a.dll", 1), ("игра/b.dll", 1), ("игра/c.dll", 1), ("игра/data/3.jpg", 20_000), ("код/.git/x", 1), ("код/4.jpg", 20_000), ("node_modules/5.jpg", 20_000), ("спрятано/внутри/6.jpg", 20_000), ("архив/7.mp4", 20_000)] {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0; size]).unwrap();
        }
        let look = |reach: &Reach, seen: &[PathBuf]| {
            let mut names = vec![];
            scan(&dir, true, reach, seen, &mut |f| { names.extend(f.photos.iter().map(|p| file_name(&p.path))); true });
            names.sort();
            names.join(" ")
        };
        assert_eq!(look(&Reach::default(), &[]).split(' ').count(), 8);
        let reach = Reach { whole: true, hidden: vec![dir.join("спрятано")] };
        assert_eq!(look(&reach, &[]), "1.jpg 7.mp4");
        assert_eq!(look(&reach, &[dir.join("архив")]), "1.jpg");
        assert!(!reach.covers(&dir.join("код")) && !reach.covers(&dir.join("спрятано/внутри")));
        assert!(Reach::default().covers(&dir.join("код")) && !drives().is_empty());
        assert!(reach.skips(Path::new("C:\\Windows")) && !reach.skips(Path::new("D:\\Фото\\Windows")));
        fs::remove_dir_all(&dir).unwrap();
    }
}
