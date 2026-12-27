use crate::{files, image, lang, lang::{tf, tr}, library::{Order, Stamp}, App, Date, Place};
use eframe::egui::{ColorImage, Context};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc, Arc,
    },
    thread,
};
use windows::{
    core::{Result, HSTRING},
    Foundation::Rect,
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN},
};

pub type Seen = HashMap<PathBuf, (Stamp, String)>;
type Line = (f32, f32, f32, String);

pub struct Reader(Vec<OcrEngine>);

fn cyrillic(c: char) -> bool {
    ('\u{400}'..='\u{52f}').contains(&c)
}

fn mostly_cyrillic(text: &str) -> bool {
    let count = |test: &dyn Fn(char) -> bool| text.chars().filter(|c| test(*c)).count();
    count(&cyrillic) >= count(&|c| c.is_alphabetic() && !cyrillic(c))
}

fn choose(all: &[String], first: &str) -> Vec<String> {
    let low = |tag: &str| tag.split('-').next().unwrap_or("").to_lowercase();
    let best = |known: &[&str]| {
        let own = known.contains(&first).then_some(first);
        own.into_iter().chain(known.iter().copied()).find_map(|k| all.iter().find(|t| low(t) == k)).cloned()
    };
    let slavic = best(&["ru", "uk", "be", "bg", "sr", "mk"]);
    let latin = best(&["pl", "de", "fr", "es", "it", "pt", "cs", "sk", "hu", "ro", "tr", "nl", "sv", "da", "nb", "fi", "en"]);
    slavic.into_iter().chain(latin).collect()
}

impl Reader {
    pub fn new() -> Result<Self> {
        let all: Vec<_> = OcrEngine::AvailableRecognizerLanguages()?.into_iter().filter_map(|l| Some(l.LanguageTag().ok()?.to_string())).collect();
        let tags = choose(&all, lang::LANGS[lang::now()].0);
        let mut engines: Vec<_> = tags.iter().filter_map(|t| OcrEngine::TryCreateFromLanguage(&Language::CreateLanguage(&HSTRING::from(t)).ok()?).ok()).collect();
        if engines.is_empty() {
            engines.push(OcrEngine::TryCreateFromUserProfileLanguages()?);
        }
        Ok(Self(engines))
    }

    pub fn read(&self, photo: &ColorImage) -> Result<String> {
        let gray: Vec<u8> = photo.pixels.iter().map(|p| ((p.r() as u32 * 77 + p.g() as u32 * 150 + p.b() as u32 * 29) >> 8) as u8).collect();
        let writer = DataWriter::new()?;
        writer.WriteBytes(&gray)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&writer.DetachBuffer()?, BitmapPixelFormat::Gray8, photo.size[0] as i32, photo.size[1] as i32)?;
        let mut found = vec![];
        for engine in &self.0 {
            let mut lines: Vec<Line> = vec![];
            for line in engine.RecognizeAsync(&bitmap)?.join()?.Lines()? {
                let mut area: Option<Rect> = None;
                for word in line.Words()? {
                    let (r, a) = (word.BoundingRect()?, area.unwrap_or(word.BoundingRect()?));
                    let (left, top) = (r.X.min(a.X), r.Y.min(a.Y));
                    area = Some(Rect { X: left, Y: top, Width: (r.X + r.Width).max(a.X + a.Width) - left, Height: (r.Y + r.Height).max(a.Y + a.Height) - top });
                }
                let area = area.unwrap_or_default();
                lines.push((area.X, area.X + area.Width, area.Y + area.Height / 2.0, line.Text()?.to_string()));
            }
            found.push(lines);
        }
        Ok(merge(found, photo.size[1] as f32 * 0.01).join("\n"))
    }
}

fn merge(mut found: Vec<Vec<Line>>, near: f32) -> Vec<String> {
    let Some(latin) = (found.len() > 1).then(|| found.pop()).flatten() else {
        return found.into_iter().flatten().map(|l| l.3).collect();
    };
    let mut slavic = found.pop().unwrap_or_default();
    slavic.retain(|l| mostly_cyrillic(&l.3) && l.3.chars().any(cyrillic));
    let covered = |l: &Line| slavic.iter().any(|s| (s.2 - l.2).abs() <= near && s.0 < l.1 && l.0 < s.1);
    let mut all: Vec<Line> = latin.into_iter().filter(|l| !covered(l)).collect();
    all.extend(slavic.iter().cloned());
    all.sort_by(|a, b| a.2.total_cmp(&b.2));
    all.into_iter().map(|l| l.3).collect()
}

fn read_photo(decoder: &image::Decoder, reader: &Reader, path: &Path, turns: u8, side: u32) -> Result<String> {
    reader.read(&image::turn(decoder.load(path, side)?, turns))
}

#[derive(Default)]
pub struct Words {
    pub on: bool,
    pub seen: Seen,
    rx: Option<mpsc::Receiver<(PathBuf, Stamp, Option<String>)>>,
    stop: Arc<AtomicBool>,
    pub left: usize,
    copy: Option<mpsc::Receiver<std::result::Result<String, String>>>,
}

impl Words {
    pub fn halt(&mut self) {
        self.stop.store(true, Relaxed);
        self.rx = None;
        self.left = 0;
    }

    pub fn copying(&self) -> bool {
        self.copy.is_some()
    }
}

pub fn load(file: &Path) -> Seen {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let line = |line: &str| {
        let mut parts = line.splitn(4, '\t');
        let stamp = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
        let words = parts.next()?.to_owned();
        Some((PathBuf::from(parts.next()?), (stamp, words)))
    };
    text.lines().filter_map(line).collect()
}

fn add(file: &Path, fresh: &[(PathBuf, Stamp, String)]) -> std::io::Result<()> {
    let mut out = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    let text: String = fresh.iter().filter_map(|(path, stamp, words)| Some(format!("{}\t{}\t{words}\t{}\n", stamp.0, stamp.1, path.to_str()?))).collect();
    out.write_all(text.as_bytes())
}

impl App {
    pub fn words_file(&self) -> Option<PathBuf> {
        self.store.as_ref().map(|s| s.with_file_name("text.tsv"))
    }

    pub fn switch_words(&mut self, on: bool) {
        self.words.on = on;
        self.words.halt();
        self.words.seen = if on { self.words_file().map(|f| load(&f)).unwrap_or_default() } else { Seen::new() };
        for photo in self.folders.iter_mut().flat_map(|f| &mut f.photos) {
            photo.words = None;
            photo.recall_words(&self.words.seen);
            photo.index();
        }
    }

    pub fn run_words(&mut self, ctx: &Context) {
        if let Some(result) = self.words.copy.as_ref().map(|rx| rx.try_recv()).filter(|r| *r != Err(mpsc::TryRecvError::Empty)) {
            self.words.copy = None;
            match result.unwrap_or_else(|_| Err(tr("Работа прервалась из-за ошибки в программе").into())) {
                Ok(text) if text.is_empty() => self.say(Ok(tr("Текста на снимке не видно").into())),
                Ok(text) => {
                    self.say(Ok(tf!("Текст скопирован: {}", text.split_whitespace().collect::<Vec<_>>().join(" "))));
                    ctx.copy_text(text.replace('\n', "\r\n"));
                }
                Err(e) => self.say(Err(tf!("Текст не прочитан: {}", e))),
            }
        }
        if !self.words.on {
            return;
        }
        if let Some(rx) = self.words.rx.take() {
            let (mut fresh, mut failed) = (vec![], std::collections::HashSet::new());
            let end = loop {
                match rx.try_recv() {
                    Ok((path, stamp, Some(words))) => fresh.push((path, stamp, words)),
                    Ok((path, ..)) => drop(failed.insert(path)),
                    Err(e) => break e == mpsc::TryRecvError::Disconnected,
                }
            };
            self.words.left = self.words.left.saturating_sub(fresh.len() + failed.len());
            if !failed.is_empty() {
                self.folders.iter_mut().flat_map(|f| &mut f.photos).filter(|p| failed.contains(&p.path)).for_each(|p| p.words = Some(String::new()));
            }
            if !fresh.is_empty() {
                if let Some(file) = self.words_file() {
                    let _ = add(&file, &fresh);
                }
                let mut fresh: Seen = fresh.into_iter().map(|(path, stamp, words)| (path, (stamp, words))).collect();
                for photo in self.folders.iter_mut().flat_map(|f| &mut f.photos).filter(|p| fresh.contains_key(&p.path)) {
                    photo.recall_words(&fresh);
                    photo.index();
                }
                self.words.seen.extend(fresh.drain());
            }
            if !end {
                self.words.rx = Some(rx);
                return;
            }
            if std::mem::take(&mut self.words.left) > 0 {
                self.words.on = false;
                return self.say(Err(tr("Поиск по тексту выключен: распознавание текста в Windows не запустилось").into()));
            }
        }
        if self.scan.is_some() {
            return;
        }
        let unread = |p: &&crate::library::Photo| p.words.is_none() && p.stamp != (0, 0) && !crate::ora::is_ora(&p.path) && !crate::library::is_video(&p.path);
        let jobs: Vec<_> = self.folders.iter().flat_map(|f| &f.photos).filter(unread).map(|p| (p.path.clone(), p.stamp, p.turns)).collect();
        if jobs.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        (self.words.rx, self.words.stop, self.words.left) = (Some(rx), stop.clone(), jobs.len());
        let ctx = ctx.clone();
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            let work = || {
                let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
                let Ok((decoder, reader)) = image::Decoder::new().and_then(|d| Ok((d, Reader::new()?))) else { return };
                while let Some((path, stamp, turns)) = jobs.get(next.fetch_add(1, Relaxed)).filter(|_| !stop.load(Relaxed)) {
                    let text = if files::in_cloud(path) { None } else { read_photo(&decoder, &reader, path, *turns, 2400).ok() };
                    let text = text.map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "));
                    if tx.send((path.clone(), *stamp, text)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            };
            thread::scope(|s| (0..2).for_each(|_| drop(s.spawn(work))));
            drop(tx);
            ctx.request_repaint();
        });
    }

    pub fn copy_words(&mut self, (f, p): (usize, usize), ctx: &Context) {
        let photo = &self.folders[f].photos[p];
        let (path, turns, ctx) = (photo.path.clone(), photo.turns, ctx.clone());
        let (tx, rx) = mpsc::channel();
        self.words.copy = Some(rx);
        (self.error, self.info) = (None, None);
        thread::spawn(move || {
            let read = image::Decoder::new().and_then(|d| read_photo(&d, &Reader::new()?, &path, turns, 5000));
            let _ = tx.send(read.map_err(|e| e.message()));
            ctx.request_repaint();
        });
    }

    pub fn this_day(&self) -> Vec<(usize, usize)> {
        let today = crate::safety::today();
        let fits = |d: &Date| d.taken && d.text.get(5..10) == today.get(5..10) && d.text.get(..4) < today.get(..4);
        let all = self.folders.iter().enumerate().flat_map(|(f, x)| x.photos.iter().enumerate().map(move |(p, x)| ((f, p), x)));
        let mut list: Vec<_> = all.filter(|(_, x)| x.date.as_ref().is_some_and(fits)).collect();
        list.sort_by(|a, b| Order::NewFirst.compare(a.1, b.1));
        list.into_iter().map(|x| x.0).collect()
    }

    pub fn day_line(&mut self, ctx: &Context) {
        use crate::look::{self, icon};
        use eframe::egui::{Frame, Margin, RichText, TopBottomPanel};
        if !self.on_timeline() || self.day.is_empty() || self.day_hidden == crate::safety::today()[..10] {
            return;
        }
        let (mut open, mut close) = (false, false);
        let frame = Frame::NONE.fill(look::page()).inner_margin(Margin { left: 16, right: 12, top: 0, bottom: 8 });
        TopBottomPanel::top("this day").frame(frame).show_separator_line(false).show(ctx, |ui| {
            Frame::NONE.fill(look::card()).corner_radius(10.0).inner_margin(Margin { left: 12, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(icon::TIMELINE).font(look::icons(16.0)).color(look::secondary()));
                    ui.label(tr("В этот день"));
                    ui.label(RichText::new(&self.day).color(look::secondary()));
                    ui.with_layout(eframe::egui::Layout::right_to_left(eframe::egui::Align::Center), |ui| {
                        close = look::icon_button(ui, icon::CLOSE, tr("Скрыть до завтра"), "").clicked();
                        open = ui.button(tr("Посмотреть")).clicked();
                    });
                });
            });
        });
        if open {
            self.show_place(Place::Day);
        }
        if close {
            self.day_hidden = crate::safety::today()[..10].to_owned();
        }
    }

    pub fn count_day(&mut self) {
        let list = self.this_day();
        let year = |at: Option<&(usize, usize)>| at.and_then(|&(f, p)| self.folders[f].photos[p].date.as_ref()?.text.get(..4).map(str::to_owned)).unwrap_or_default();
        let (first, last) = (year(list.last()), year(list.first()));
        let years = if first == last { first } else { format!("{first}–{last}") };
        self.day = if list.is_empty() { String::new() } else { tf!("{} фото, {}", list.len(), years) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_lines_and_languages() {
        let tags = |all: &[&str], first| choose(&all.iter().map(|t| t.to_string()).collect::<Vec<_>>(), first).join(" ");
        assert_eq!(tags(&["en-GB", "en-US", "pl", "ru"], "ru"), "ru pl");
        assert_eq!(tags(&["en-US", "pl", "uk", "ru"], "uk"), "uk pl");
        assert_eq!(tags(&["en-US", "de-DE"], "en"), "en-US");
        assert_eq!(tags(&["ja"], "be"), "");
        let line = |y: f32, text: &str| (0.0, 100.0, y, text.to_owned());
        let slavic = vec![line(10.0, "Молоко 3,2% руб."), line(30.0, "Thank уои for"), line(50.0, "125.40")];
        let latin = vec![line(11.0, "MOJIOKO 3,2% py6."), line(30.0, "Thank you for"), line(50.0, "125.40"), (200.0, 300.0, 10.0, "EUR".into())];
        assert_eq!(merge(vec![slavic, latin], 4.0), ["EUR", "Молоко 3,2% руб.", "Thank you for", "125.40"]);
        let file = std::env::temp_dir().join(format!("viewer-words-{}", std::process::id()));
        let path = PathBuf::from("C:\\1.jpg");
        add(&file, &[(path.clone(), (1, 2), "старое".into())]).unwrap();
        add(&file, &[(path.clone(), (3, 4), String::new()), ("C:\\2.jpg".into(), (5, 6), "чек № 5".into())]).unwrap();
        let all = load(&file);
        assert_eq!((all.len(), &all[&path], all[Path::new("C:\\2.jpg")].1.as_str()), (2, &((3, 4), String::new()), "чек № 5"));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn reads_a_sign() {
        let Ok(reader) = Reader::new() else { return };
        let (w, h, mask) = image::text_mask("Invoice 1042", 60.0).unwrap();
        let mut photo = ColorImage::filled([w + 200, h + 200], eframe::egui::Color32::WHITE);
        for y in 0..h {
            for x in 0..w {
                photo.pixels[(y + 100) * (w + 200) + x + 100] = eframe::egui::Color32::from_gray(255 - mask[y * w + x]);
            }
        }
        assert_eq!(reader.read(&photo).unwrap(), "Invoice 1042");
        assert_eq!(reader.read(&ColorImage::filled([300, 200], eframe::egui::Color32::GRAY)).unwrap(), "");
    }
}
