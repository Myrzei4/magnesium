use crate::lang::{tf, tr};
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const NEAR: f64 = 0.002;
const PATHS: [&[u8; 4]; 4] = [b"mdia", b"minf", b"stbl", b"moov"];

type Name = [u8; 4];
type Piece<'a> = (Name, &'a [u8]);

pub fn fits(path: &Path) -> bool {
    path.extension().is_some_and(|e| ["mp4", "mov", "m4v", "3gp"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn u64_at(data: &[u8], at: usize) -> Option<u64> {
    Some((u32_at(data, at)? as u64) << 32 | u32_at(data, at + 4)? as u64)
}

fn pieces(mut data: &[u8]) -> Option<Vec<Piece<'_>>> {
    let mut out = vec![];
    while data.len() >= 8 {
        let name = data[4..8].try_into().ok()?;
        let (head, size) = match u32_at(data, 0)? {
            0 => (8, data.len()),
            1 => (16, u64_at(data, 8)? as usize),
            n => (8, n as usize),
        };
        out.push((name, data.get(head..size)?));
        data = &data[size..];
    }
    Some(out)
}

fn find<'a>(data: &'a [u8], names: &[&Name]) -> Option<&'a [u8]> {
    names.iter().try_fold(data, |data, name| pieces(data)?.into_iter().find(|p| p.0 == **name).map(|p| p.1))
}

fn put(out: &mut Vec<u8>, name: &Name, body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend([0; 4]);
    out.extend(name);
    body(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn numbers(out: &mut Vec<u8>, all: &[u32]) {
    all.iter().for_each(|n| out.extend(n.to_be_bytes()));
}

fn table(out: &mut Vec<u8>, name: &Name, version: u8, rows: usize, all: &[u32]) {
    put(out, name, |out| {
        out.extend([version, 0, 0, 0]);
        numbers(out, &[rows as u32]);
        numbers(out, all);
    });
}

fn rows<'a>(stbl: &'a [u8], name: &Name, width: usize) -> Option<Option<Vec<&'a [u8]>>> {
    let Some(body) = find(stbl, &[name]) else { return Some(None) };
    let count = u32_at(body, 4)? as usize;
    Some(Some(body.get(8..8 + count.checked_mul(width)?)?.chunks_exact(width).collect()))
}

fn length_place(name: &Name, body: &[u8]) -> Option<(usize, bool)> {
    let wide = *body.first()? == 1;
    let at = if name == b"tkhd" { if wide { 28 } else { 20 } } else if wide { 24 } else { 16 };
    body.get(at..at + if wide { 8 } else { 4 }).map(|_| (at, wide))
}

fn scale(name: &Name, body: &[u8]) -> Option<f64> {
    Some(u32_at(body, length_place(name, body)?.0 - 4)? as f64).filter(|s| *s > 0.0)
}

fn with_length(out: &mut Vec<u8>, name: &Name, body: &[u8], length: u64) -> Option<()> {
    let (at, wide) = length_place(name, body)?;
    let mut body = body.to_vec();
    if wide {
        body[at..at + 8].copy_from_slice(&length.to_be_bytes());
    } else {
        body[at..at + 4].copy_from_slice(&(length.min(u32::MAX as u64) as u32).to_be_bytes());
    }
    put(out, name, |out| out.extend(body));
    Some(())
}

struct Runs<'a> {
    rows: std::slice::Iter<'a, &'a [u8]>,
    left: u32,
    value: u32,
}

impl Iterator for Runs<'_> {
    type Item = u32;
    fn next(&mut self) -> Option<u32> {
        while self.left == 0 {
            let row = self.rows.next()?;
            (self.left, self.value) = (u32_at(row, 0)?, u32_at(row, 4)?);
        }
        self.left -= 1;
        Some(self.value)
    }
}

struct Track<'a> {
    body: &'a [u8],
    stbl: &'a [u8],
    scale: f64,
    video: bool,
    fixed: u32,
    count: usize,
    sizes: &'a [u8],
    steps: Vec<&'a [u8]>,
    shifts: Option<Vec<&'a [u8]>>,
    keys: Option<Vec<&'a [u8]>>,
    empty: f64,
    from: f64,
    until: f64,
}

struct Sample {
    i: usize,
    start: u64,
    shown: i64,
    long: u32,
}

impl<'a> Track<'a> {
    fn new(body: &'a [u8], movie: f64) -> Option<Self> {
        let scale = scale(b"mdhd", find(body, &[b"mdia", b"mdhd"])?)?;
        let video = find(body, &[b"mdia", b"hdlr"])?.get(8..12)? == b"vide";
        let stbl = find(body, &[b"mdia", b"minf", b"stbl"])?;
        let sound = find(body, &[b"mdia", b"hdlr"])?.get(8..12)? == b"soun";
        let kinds = pieces(find(stbl, &[b"stsd"])?.get(8..)?)?;
        let refs = pieces(find(body, &[b"mdia", b"minf", b"dinf", b"dref"])?.get(8..)?)?;
        let outside = refs.iter().any(|r| r.1.get(3).is_none_or(|flags| flags & 1 == 0));
        let size = find(stbl, &[b"stsz"])?;
        let (fixed, count) = (u32_at(size, 4)?, u32_at(size, 8)? as usize);
        // В старых MOV размер 1 у звука означает не байт, а отсчёт.
        if outside || kinds.iter().any(|k| &k.0[..3] == b"enc") || sound && fixed == 1 {
            return None;
        }
        let sizes = if fixed == 0 { size.get(12..12 + count.checked_mul(4)?)? } else { &[] };
        let (mut empty, mut from, mut until) = (0.0, 0.0, f64::INFINITY);
        if let Some(edits) = find(body, &[b"edts", b"elst"]) {
            let wide = *edits.first()? == 1;
            let mut found = false;
            for i in 0..u32_at(edits, 4)? as usize {
                let (long, media, rate) = if wide {
                    (u64_at(edits, 8 + i * 20)?, u64_at(edits, 16 + i * 20)? as i64, u32_at(edits, 24 + i * 20)?)
                } else {
                    (u32_at(edits, 8 + i * 12)? as u64, u32_at(edits, 12 + i * 12)? as i32 as i64, u32_at(edits, 16 + i * 12)?)
                };
                match media {
                    -1 if !found => empty += long as f64 / movie,
                    0.. if !found && rate == 0x10000 => {
                        found = true;
                        from = media as f64 / scale;
                        if long > 0 {
                            until = empty + long as f64 / movie;
                        }
                    }
                    _ => return None,
                }
            }
        }
        Some(Self { body, stbl, scale, video, fixed, count, sizes, steps: rows(stbl, b"stts", 8)??, shifts: rows(stbl, b"ctts", 8)?, keys: rows(stbl, b"stss", 4)?, empty, from, until })
    }

    fn samples(&self) -> impl Iterator<Item = Sample> + '_ {
        let mut shifts = self.shifts.as_ref().map(|rows| Runs { rows: rows.iter(), left: 0, value: 0 });
        let mut start = 0;
        Runs { rows: self.steps.iter(), left: 0, value: 0 }.take(self.count).enumerate().map(move |(i, long)| {
            let shift = shifts.as_mut().and_then(|s| s.next()).unwrap_or(0) as i32;
            let sample = Sample { i, start, shown: start as i64 + shift as i64, long };
            start += long as u64;
            sample
        })
    }

    fn time(&self, shown: i64) -> f64 {
        shown as f64 / self.scale - self.from + self.empty
    }

    fn size(&self, i: usize) -> Option<u64> {
        if self.fixed > 0 { Some(self.fixed as u64) } else { u32_at(self.sizes, i * 4).map(|s| s as u64) }
    }

    fn frames(&self, from: f64, to: f64) -> Option<(f64, f64)> {
        let (mut a, mut first, mut b, mut end) = (f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY, 0.0_f64);
        for s in self.samples() {
            let time = self.time(s.shown);
            // Плеер Media Foundation считает время кадра без сдвига из списка правок.
            let seen = s.shown as f64 / self.scale;
            if seen <= from + NEAR { a = a.max(time) }
            if seen > to + NEAR { b = b.min(time) }
            first = first.min(time);
            end = end.max(time + s.long as f64 / self.scale);
        }
        let a = if a.is_finite() { a } else { first };
        let b = b.min(end).min(self.until);
        let key = self.samples().filter(|s| self.is_key(s.i)).map(|s| self.time(s.shown)).filter(|&t| t <= a + 1e-6).last()?;
        // Media Foundation не пропускает кадры до начала правки, поэтому режем с опорного кадра.
        Some((key.max(self.empty), b)).filter(|_| b > a)
    }

    fn range(&self, a: f64, b: f64) -> Option<(usize, usize)> {
        let (mut start, mut end) = (0, 0);
        for s in self.samples() {
            let time = self.time(s.shown);
            if time <= a + 1e-6 && (!self.video || self.is_key(s.i)) {
                start = s.i;
            }
            if time < b - 1e-6 {
                end = s.i + 1;
            }
        }
        (end > start).then_some((start, end))
    }

    fn is_key(&self, i: usize) -> bool {
        self.keys.as_ref().is_none_or(|k| k.binary_search_by_key(&(i as u32 + 1), |k| u32_at(k, 0).unwrap_or(0)).is_ok())
    }

    fn chunks(&self, start: usize, end: usize) -> Option<Vec<Chunk>> {
        let spread = rows(self.stbl, b"stsc", 12)??;
        let narrow = rows(self.stbl, b"stco", 4)?;
        let places = if let Some(rows) = narrow { rows } else { rows(self.stbl, b"co64", 8)?? };
        let (mut first, mut row, mut out) = (0, 0, vec![]);
        for (n, place) in places.iter().enumerate() {
            while spread.get(row + 1).is_some_and(|r| u32_at(r, 0).is_some_and(|f| f as usize <= n + 1)) {
                row += 1;
            }
            let (count, kind) = (u32_at(spread.get(row)?, 4)? as usize, u32_at(spread[row], 8)?);
            let last = (first + count).min(self.count);
            let (a, b) = (first.max(start), last.min(end));
            if a < b {
                let sum = |from: usize, to: usize| if self.fixed > 0 { Some((to - from) as u64 * self.fixed as u64) } else { (from..to).try_fold(0, |all, i| Some(all + self.size(i)?)) };
                let place = if place.len() == 4 { u32_at(place, 0)? as u64 } else { u64_at(place, 0)? };
                out.push(Chunk { from: place.checked_add(sum(first, a)?)?, long: sum(a, b)?, count: (b - a) as u32, kind, to: 0 });
            }
            first = last;
        }
        (out.iter().map(|c| c.count as usize).sum::<usize>() == end - start).then_some(out)
    }

    fn write(&self, out: &mut Vec<u8>, plan: &Plan, movie: f64, wide: bool) -> Option<()> {
        let (mut steps, mut shifts, mut keys) = (vec![], vec![], vec![]);
        let push = |runs: &mut Vec<u32>, value: u32| match runs[..] {
            [.., ref mut n, last] if last == value => *n += 1,
            _ => runs.extend([1, value]),
        };
        let mut base = 0;
        let mut long = 0;
        for s in self.samples().skip(plan.start).take(plan.end - plan.start) {
            if s.i == plan.start {
                base = s.start;
            }
            long += s.long as u64;
            push(&mut steps, s.long);
            if self.shifts.is_some() {
                push(&mut shifts, (s.shown - s.start as i64) as i32 as u32);
            }
            if self.keys.is_some() && self.is_key(s.i) {
                keys.push((s.i - plan.start) as u32 + 1);
            }
        }
        let empty = (self.empty - plan.a).max(0.0);
        let shown = plan.b.min(self.until) - plan.a.max(self.empty);
        let media = ((plan.a.max(self.empty) - self.empty + self.from) * self.scale).round() as i64 - base as i64;
        let units = |t: f64| (t * movie).round() as u64;
        let mut edits = vec![];
        if units(empty) > 0 {
            edits.push((units(empty), -1));
        }
        edits.push((units(shown).max(1), media.max(0)));
        let total = edits.iter().map(|e| e.0).sum::<u64>();

        let mut fail = false;
        put(out, b"trak", |out| {
            for (name, body) in pieces(self.body).unwrap_or_default() {
                match &name {
                    b"tkhd" => {
                        fail |= with_length(out, &name, body, total).is_none();
                        put(out, b"edts", |out| put(out, b"elst", |out| {
                            let big = edits.iter().any(|e| e.0 > u32::MAX as u64 || e.1 > i32::MAX as i64);
                            out.extend([big as u8, 0, 0, 0]);
                            numbers(out, &[edits.len() as u32]);
                            for (long, media) in &edits {
                                if big {
                                    out.extend(long.to_be_bytes());
                                    out.extend(media.to_be_bytes());
                                } else {
                                    numbers(out, &[*long as u32, *media as i32 as u32]);
                                }
                                numbers(out, &[0x10000]);
                            }
                        }));
                    }
                    b"edts" => {}
                    _ => copy(out, &name, body, &mut |out, name, body| match name {
                        b"mdhd" => {
                            fail |= with_length(out, name, body, long).is_none();
                            true
                        }
                        b"stbl" => {
                            put(out, name, |out| {
                                put(out, b"stsd", |out| out.extend(find(body, &[b"stsd"]).unwrap_or_default()));
                                table(out, b"stts", 0, steps.len() / 2, &steps);
                                if self.shifts.is_some() {
                                    let version = find(body, &[b"ctts"]).map_or(0, |c| c[0]);
                                    table(out, b"ctts", version, shifts.len() / 2, &shifts);
                                }
                                if self.keys.is_some() {
                                    table(out, b"stss", 0, keys.len(), &keys);
                                }
                                let mut spread: Vec<u32> = vec![];
                                for (n, c) in plan.chunks.iter().enumerate() {
                                    if !spread.ends_with(&[c.count, c.kind]) {
                                        spread.extend([n as u32 + 1, c.count, c.kind]);
                                    }
                                }
                                table(out, b"stsc", 0, spread.len() / 3, &spread);
                                put(out, b"stsz", |out| {
                                    numbers(out, &[0, self.fixed, (plan.end - plan.start) as u32]);
                                    if self.fixed == 0 {
                                        out.extend(&self.sizes[plan.start * 4..plan.end * 4]);
                                    }
                                });
                                let places: Vec<u32> = plan.chunks.iter().flat_map(|c| [(c.to >> 32) as u32, c.to as u32]).skip(!wide as usize).step_by(if wide { 1 } else { 2 }).collect();
                                table(out, if wide { b"co64" } else { b"stco" }, 0, plan.chunks.len(), &places);
                            });
                            true
                        }
                        _ => false,
                    }),
                }
            }
        });
        (!fail).then_some(())
    }
}

fn copy(out: &mut Vec<u8>, name: &Name, body: &[u8], change: &mut dyn FnMut(&mut Vec<u8>, &Name, &[u8]) -> bool) {
    if change(out, name, body) {
        return;
    }
    put(out, name, |out| match pieces(body).filter(|_| PATHS.contains(&name)) {
        Some(inner) => inner.iter().for_each(|(name, body)| copy(out, name, body, change)),
        None => out.extend(body),
    });
}

struct Chunk {
    from: u64,
    long: u64,
    count: u32,
    kind: u32,
    to: u64,
}

struct Plan {
    start: usize,
    end: usize,
    a: f64,
    b: f64,
    chunks: Vec<Chunk>,
}

fn plan(moov: &[u8], from: f64, to: f64) -> Option<(f64, Vec<(Track<'_>, Plan)>)> {
    if find(moov, &[b"mvex"]).is_some() {
        return None;
    }
    let movie = scale(b"mvhd", find(moov, &[b"mvhd"])?)?;
    let bodies = pieces(moov)?.into_iter().filter(|p| &p.0 == b"trak");
    let tracks: Vec<_> = bodies.map(|p| Track::new(p.1, movie)).collect::<Option<_>>()?;
    let main = tracks.iter().filter(|t| t.video).max_by_key(|t| t.count)?;
    let (a, b) = main.frames(from, to)?;
    let mut out = vec![];
    for track in tracks {
        if track.count == 0 || track.until <= a || track.empty >= b {
            continue;
        }
        if let Some((start, end)) = track.range(a, b) {
            let chunks = track.chunks(start, end)?;
            out.push((track, Plan { start, end, a, b, chunks }));
        }
    }
    Some((movie, out))
}

fn head(ftyp: &[u8], moov: &[u8], movie: f64, tracks: &[(Track, Plan)], wide: bool) -> Option<Vec<u8>> {
    let mut out = ftyp.to_vec();
    let mut fail = false;
    put(&mut out, b"moov", |out| {
        let mut ready = tracks.iter().peekable();
        for (name, body) in pieces(moov).unwrap_or_default() {
            match &name {
                b"mvhd" => fail |= with_length(out, &name, body, ((tracks[0].1.b - tracks[0].1.a) * movie).round() as u64).is_none(),
                b"trak" => {
                    if let Some((track, plan)) = ready.next_if(|t| std::ptr::eq(t.0.body, body)) {
                        fail |= track.write(out, plan, movie, wide).is_none();
                    }
                }
                _ => put(out, &name, |out| out.extend(body)),
            }
        }
    });
    (!fail).then_some(out)
}

fn odd() -> String {
    tr("файл устроен необычно, без потерь его не обрезать").to_owned()
}

fn bad(e: std::io::Error) -> String {
    e.to_string()
}

fn read(source: &mut File) -> Result<(Vec<u8>, Vec<u8>), String> {
    let all = source.metadata().map_err(bad)?.len();
    let (mut ftyp, mut moov, mut at) = (vec![], vec![], 0);
    while at + 8 <= all {
        let mut start = [0; 16];
        source.seek(SeekFrom::Start(at)).map_err(bad)?;
        let have = source.take(16).read(&mut start).map_err(bad)?;
        let (skip, size) = match u32_at(&start, 0).unwrap() {
            0 => (8, all - at),
            1 if have == 16 => (16, u64_at(&start, 8).unwrap()),
            n => (8, n as u64),
        };
        if size < skip || size > all - at {
            break;
        }
        let name = &start[4..8];
        if name == b"moof" || name == b"moov" && (size > 512 << 20 || !moov.is_empty()) {
            return Err(odd());
        }
        if name == b"ftyp" || name == b"moov" {
            let whole = name == b"ftyp";
            source.seek(SeekFrom::Start(at + if whole { 0 } else { skip })).map_err(bad)?;
            let into = if whole { &mut ftyp } else { &mut moov };
            source.take(if whole { size } else { size - skip }).read_to_end(into).map_err(bad)?;
        }
        at += size;
    }
    Ok((ftyp, moov))
}

pub fn start(path: &Path, at: f64) -> Result<f64, String> {
    let (_, moov) = read(&mut File::open(path).map_err(bad)?)?;
    plan(&moov, at, f64::INFINITY).and_then(|p| p.1.iter().find(|t| t.0.video).map(|(t, p)| p.a - t.empty + t.from)).ok_or_else(odd)
}

fn cut(source: &mut File, target: &mut impl Write, from: f64, to: f64) -> Result<(), String> {
    let all = source.metadata().map_err(bad)?.len();
    let (ftyp, moov) = read(source)?;
    let (movie, mut tracks) = plan(&moov, from, to).filter(|p| p.1.iter().any(|t| t.0.video)).ok_or_else(odd)?;
    let mut order: Vec<_> = tracks.iter().enumerate().flat_map(|(t, (_, p))| p.chunks.iter().enumerate().map(move |(c, chunk)| (chunk.from, chunk.long, t, c))).collect();
    order.sort_unstable();
    let data: u64 = order.iter().map(|o| o.1).sum();
    if order.iter().any(|o| o.0.checked_add(o.1).is_none_or(|end| end > all)) {
        return Err(tr("файл обрывается раньше времени").into());
    }
    let wide = data + (moov.len() as u64) * 2 > 4_000_000_000;
    let size = head(&ftyp, &moov, movie, &tracks, wide).ok_or_else(odd)?.len() as u64;
    let mut place = size + 16;
    for &(_, long, t, c) in &order {
        tracks[t].1.chunks[c].to = place;
        place += long;
    }
    target.write_all(&head(&ftyp, &moov, movie, &tracks, wide).ok_or_else(odd)?).map_err(bad)?;
    target.write_all(&[&1_u32.to_be_bytes()[..], b"mdat", &(data + 16).to_be_bytes()].concat()).map_err(bad)?;
    let mut order = order.into_iter().peekable();
    while let Some((from, mut long, ..)) = order.next() {
        while let Some(next) = order.next_if(|n| n.0 == from + long) {
            long += next.1;
        }
        source.seek(SeekFrom::Start(from)).map_err(bad)?;
        if std::io::copy(&mut source.take(long), target).map_err(bad)? != long {
            return Err(tr("файл обрывается раньше времени").into());
        }
    }
    target.flush().map_err(bad)
}

pub fn save(path: &Path, from: f64, to: f64) -> Result<PathBuf, String> {
    let mut source = File::open(path).map_err(bad)?;
    let kind = path.extension().unwrap_or_default().to_string_lossy().into_owned();
    let free = || (1..10_000).map(|n| crate::copy_path(path, tr("отрезок"), &kind, n)).find(|p| !p.exists()).ok_or_else(|| tr("слишком много копий рядом").to_owned());
    let draft = path.with_file_name(format!(".magnesium-{}-{}.tmp", std::process::id(), std::time::UNIX_EPOCH.elapsed().map_or(0, |t| t.as_nanos())));
    let mut work = || {
        let file = File::options().write(true).create_new(true).open(&draft).map_err(|e| tf!("копия не создана: {}", e))?;
        let mut out = BufWriter::with_capacity(1 << 20, file);
        cut(&mut source, &mut out, from, to)?;
        let file = out.into_inner().map_err(|e| tf!("копия не записана: {}", e))?;
        if let Ok(time) = source.metadata().and_then(|m| m.modified()) {
            let _ = file.set_modified(time);
        }
        file.sync_all().map_err(|e| tf!("копия не записана: {}", e))?;
        drop(file);
        let copy = free()?;
        std::fs::rename(&draft, &copy).map_err(|e| tf!("копия не создана: {}", e))?;
        Ok(copy)
    };
    let result = work();
    if result.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore]
    fn cuts_film() {
        let get = |name| std::env::var(name).expect(name);
        let (from, to) = (get("VIEWER_FROM").parse().unwrap(), get("VIEWER_TO").parse().unwrap());
        for path in get("VIEWER_FILM").split(';') {
            println!("{path} -> {:?} {:?}", start(Path::new(path), from), save(Path::new(path), from, to));
        }
    }
}
