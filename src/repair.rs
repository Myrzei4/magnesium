use crate::lang::tr;
use std::ops::Range;

mod progressive;

pub struct Repaired {
    pub bytes: Vec<u8>,
    pub share: f64,
    pub borrowed: bool,
    pub detail: f64,
}

#[derive(Debug)]
pub enum Failure {
    Healthy(&'static str),
    Lost(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Healthy(why) => why,
            Self::Lost(why) => why,
        })
    }
}

#[derive(Clone)]
struct Component {
    id: u8,
    h: usize,
    v: usize,
    quant: usize,
    dc: usize,
    ac: usize,
}

#[derive(Clone)]
struct Header {
    apps: Vec<Vec<u8>>,
    dqt: Vec<u8>,
    dht: Vec<u8>,
    sof: Vec<u8>,
    sos: Vec<u8>,
    quant: [[u16; 64]; 4],
    huffman: [[Option<Huffman>; 4]; 2],
    components: Vec<Component>,
    width: usize,
    height: usize,
    restart: usize,
    baseline: bool,
    end: usize,
}

#[derive(Clone)]
struct Huffman {
    fast: [u16; 512],
    lengths: [(u32, u32, usize); 17],
    symbols: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8], symbols: &[u8]) -> Option<Self> {
        let mut table = Self { fast: [0; 512], lengths: [(0, 0, 0); 17], symbols: symbols.to_vec() };
        let (mut code, mut index) = (0u32, 0);
        for len in 1..=16 {
            let count = counts[len - 1] as u32;
            if code + count > 1 << len {
                return None;
            }
            table.lengths[len] = (code, count, index);
            if len <= 9 {
                for i in 0..count {
                    let first = ((code + i) << (9 - len)) as usize;
                    table.fast[first..first + (1 << (9 - len))]
                        .fill((len as u16) << 8 | symbols[index + i as usize] as u16);
                }
            }
            index += count as usize;
            code = (code + count) << 1;
        }
        Some(table)
    }

    fn decode(&self, bits: u32) -> Option<(usize, u8)> {
        let fast = self.fast[(bits >> 7) as usize];
        if fast != 0 {
            return Some(((fast >> 8) as usize, fast as u8));
        }
        (10..=16).find_map(|len| {
            let (first, count, index) = self.lengths[len];
            let offset = (bits >> (16 - len)).checked_sub(first)?;
            (offset < count).then(|| (len, self.symbols[index + offset as usize]))
        })
    }
}

fn read_huffman(tables: &mut [[Option<Huffman>; 4]; 2], mut body: &[u8]) -> Option<()> {
    while let [kind, rest @ ..] = body {
        let counts = rest.get(..16)?;
        let n = counts.iter().map(|c| *c as usize).sum::<usize>();
        let symbols = rest.get(16..16 + n)?;
        *tables.get_mut((kind >> 4) as usize)?.get_mut((kind & 15) as usize)? = Some(Huffman::new(counts, symbols)?);
        body = &rest[16 + n..];
    }
    Some(())
}

impl Header {
    fn parse(data: &[u8], at: usize) -> Option<Self> {
        let mut p = at + 2;
        let mut h = Header {
            apps: vec![], dqt: vec![], dht: vec![], sof: vec![], sos: vec![],
            quant: [[0; 64]; 4],
            huffman: Default::default(),
            components: vec![],
            width: 0, height: 0, restart: 0, baseline: false, end: 0,
        };
        loop {
            while *data.get(p)? == 0xff && *data.get(p + 1)? == 0xff {
                p += 1;
            }
            if data[p] != 0xff {
                return None;
            }
            let marker = *data.get(p + 1)?;
            let len = u16::from_be_bytes([*data.get(p + 2)?, *data.get(p + 3)?]) as usize;
            let whole = data.get(p..p + 2 + len)?;
            let body = whole.get(4..)?;
            p += 2 + len;
            match marker {
                0xe0..=0xef | 0xfe => h.apps.push(whole.to_vec()),
                0xdb => {
                    let mut b = body;
                    while let [kind, rest @ ..] = b {
                        let wide = (kind >> 4) as usize;
                        let values = rest.get(..64 * (wide + 1))?;
                        let table = h.quant.get_mut((kind & 15) as usize)?;
                        for (i, q) in table.iter_mut().enumerate() {
                            *q = if wide == 0 { values[i] as u16 } else { u16::from_be_bytes([values[i * 2], values[i * 2 + 1]]) };
                        }
                        b = &rest[values.len()..];
                    }
                    h.dqt.extend(whole);
                }
                0xc4 => {
                    read_huffman(&mut h.huffman, body)?;
                    h.dht.extend(whole);
                }
                0xc0..=0xc2 => {
                    let [8, h1, h0, w1, w0, n, rest @ ..] = body else { return None };
                    h.height = u16::from_be_bytes([*h1, *h0]) as usize;
                    h.width = u16::from_be_bytes([*w1, *w0]) as usize;
                    if h.width * h.height == 0 || rest.len() != *n as usize * 3 {
                        return None;
                    }
                    h.sof = whole.to_vec();
                    h.baseline = marker != 0xc2;
                }
                0xdd => h.restart = u16::from_be_bytes(body.try_into().ok()?) as usize,
                0xda => {
                    let n = *body.first()? as usize;
                    let sof = h.sof.get(10..)?;
                    if body.len() != n * 2 + 4 {
                        return None;
                    }
                    h.baseline &= n * 3 == sof.len();
                    for c in body[1..1 + n * 2].chunks(2) {
                        let f = sof.chunks(3).find(|f| f[0] == c[0])?;
                        let part = Component {
                            id: c[0],
                            h: (f[1] >> 4) as usize,
                            v: (f[1] & 15) as usize,
                            quant: f[2] as usize,
                            dc: (c[1] >> 4) as usize,
                            ac: (c[1] & 15) as usize,
                        };
                        if !(1..=4).contains(&part.h) || !(1..=4).contains(&part.v) || part.quant > 3 {
                            return None;
                        }
                        let known = |kind: usize, i: usize| h.huffman[kind].get(i).is_some_and(|t| t.is_some());
                        if h.baseline && !(known(0, part.dc) && known(1, part.ac)) {
                            return None;
                        }
                        h.components.push(part);
                    }
                    if !(1..=4).contains(&n) {
                        return None;
                    }
                    if let [one] = &mut h.components[..] {
                        (one.h, one.v) = (1, 1);
                    }
                    h.sos = whole.to_vec();
                    h.end = p;
                    return Some(h);
                }
                _ => return None,
            }
        }
    }

    fn find(data: &[u8]) -> Option<(usize, Self)> {
        data.windows(3)
            .enumerate()
            .filter(|(_, w)| *w == [0xff, 0xd8, 0xff])
            .take(50)
            .filter_map(|(at, _)| Some((at, Self::parse(data, at)?)))
            .find(|(at, h)| *at == 0 || data.len() - h.end <= 3 * h.width * h.height + 1024)
    }

    fn frame_components(&self) -> Option<Vec<Component>> {
        let part = |f: &[u8]| Component { id: f[0], h: (f[1] >> 4) as usize, v: (f[1] & 15) as usize, quant: f[2] as usize, dc: 0, ac: 0 };
        let mut all: Vec<_> = self.sof.get(10..)?.chunks_exact(3).map(part).collect();
        if let [one] = &mut all[..] {
            (one.h, one.v) = (1, 1);
        }
        let fine = |c: &Component| (1..=4).contains(&c.h) && (1..=4).contains(&c.v) && c.quant < 4;
        ((1..=4).contains(&all.len()) && all.iter().all(fine)).then_some(all)
    }

    fn layout(&self) -> Vec<usize> {
        self.components.iter().enumerate().flat_map(|(i, c)| std::iter::repeat_n(i, c.h * c.v)).collect()
    }

    fn mcus(&self) -> (usize, usize) {
        let h = self.components.iter().map(|c| c.h).max().unwrap_or(1);
        let v = self.components.iter().map(|c| c.v).max().unwrap_or(1);
        (self.width.div_ceil(8 * h), self.height.div_ceil(8 * v))
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Stop {
    Full,
    End,
    Error,
}

#[derive(Clone, Copy)]
struct Band {
    first: usize,
    last: usize,
    shift: u8,
}

struct Scan<'a> {
    header: &'a Header,
    layout: Vec<usize>,
    data: Vec<u8>,
    len: usize,
    band: Option<Band>,
}

impl<'a> Scan<'a> {
    fn new(header: &'a Header, mut data: Vec<u8>, band: Option<Band>) -> Self {
        let len = data.len();
        data.extend([0; 8]);
        Self { header, layout: header.layout(), data, len, band }
    }

    fn bits(&self, at: usize) -> u32 {
        let b = &self.data[at / 8..at / 8 + 4];
        (u32::from_be_bytes([b[0], b[1], b[2], b[3]]) << (at % 8)) >> 16
    }

    fn block(&self, at: &mut usize, end: usize, component: usize, empty: &mut usize, out: &mut [i16; 64]) -> Option<()> {
        let c = &self.header.components[component];
        let quant = &self.header.quant[c.quant];
        let value = |at: &mut usize, table: &Huffman| {
            if *at >= end {
                return None;
            }
            let (len, symbol) = table.decode(self.bits(*at))?;
            *at += len;
            let size = (symbol & 15) as usize;
            let mut v = 0;
            if size > 0 {
                if *at >= end {
                    return None;
                }
                let raw = (self.bits(*at) >> (16 - size)) as i32;
                *at += size;
                v = if raw < 1 << (size - 1) { raw - (1 << size) + 1 } else { raw };
            }
            (*at <= end).then_some((symbol, v))
        };
        *out = [0; 64];
        let Band { first, last, shift } = self.band.unwrap_or(Band { first: 0, last: 63, shift: 0 });
        if first == 0 {
            let (size, dc) = value(at, self.header.huffman[0][c.dc].as_ref()?)?;
            if size > 11 {
                return None;
            }
            out[0] = dc as i16;
        }
        if *empty > 0 {
            *empty -= 1;
            return Some(());
        }
        let table = self.header.huffman[1][c.ac].as_ref();
        let mut k = first.max(1);
        while k <= last {
            let table = table?;
            let (symbol, v) = value(at, table)?;
            k += (symbol >> 4) as usize;
            if symbol & 15 == 0 {
                match symbol {
                    0x00 => break,
                    0xf0 => k += 1,
                    _ if first > 0 => {
                        let n = (symbol >> 4) as usize;
                        *empty = (1 << n) - 1 + (self.bits(*at) >> (16 - n)) as usize;
                        *at += n;
                        return (*at <= end).then_some(());
                    }
                    _ => return None,
                }
                if k > last {
                    return None;
                }
                continue;
            }
            let v = v << shift;
            if k > last || symbol & 15 > 10 || v.abs() * quant[k] as i32 > 1500 + ((quant[k] as i32) << shift) {
                return None;
            }
            out[k] = v as i16;
            k += 1;
        }
        Some(())
    }

    fn run(&self, mut at: usize, end: usize, mut phase: usize, max: usize, mut out: Option<&mut [i16]>, marks: &mut Vec<usize>) -> Stop {
        marks.clear();
        let mut dc = [0i32; 4];
        let mut range = [(0i32, 0i32); 4];
        let mut block = [0; 64];
        let mut empty = 0;
        let shift = self.band.map_or(0, |b| b.shift);
        loop {
            if phase == 0 {
                marks.push(at);
                if marks.len() > max {
                    return Stop::Full;
                }
            }
            let start = at;
            let c = self.layout[phase];
            if self.block(&mut at, end, c, &mut empty, &mut block).is_none() {
                return if phase == 0 && end.saturating_sub(start) < 8 { Stop::End } else { Stop::Error };
            }
            dc[c] += (block[0] as i32) << shift;
            let (low, high) = &mut range[c];
            (*low, *high) = ((*low).min(dc[c]), (*high).max(dc[c]));
            let quant = self.header.quant[self.header.components[c].quant][0] as i32;
            if (*high - *low) * quant > 2400 + (2 * quant << shift) {
                return Stop::Error;
            }
            if let (Some(out), Some(mcu)) = (&mut out, marks.len().checked_sub(1)) {
                block[0] = dc[c] as i16;
                let i = (mcu * self.layout.len() + phase) * 64;
                out[i..i + 64].copy_from_slice(&block);
            }
            phase = (phase + 1) % self.layout.len();
        }
    }

    fn synced(&self, from: usize, max: usize, marks: &mut Vec<usize>) -> Option<(usize, usize)> {
        (from..(from + 24).min(self.len))
            .flat_map(|byte| (0..self.layout.len()).map(move |phase| (byte * 8, phase)))
            .find(|&(at, phase)| self.run(at, self.len * 8, phase, max, None, marks) == Stop::End)
    }

    fn tail(&self, damage: usize, zeros_end: Option<usize>, max: usize, columns: usize) -> Option<Tail> {
        if self.band.is_some_and(|b| b.first == 0) {
            return self.base_tail(zeros_end.unwrap_or(0), max, columns);
        }
        let start = zeros_end.unwrap_or(damage);
        let rest = self.len.saturating_sub(start);
        let mut marks = vec![];
        let mut bad = if zeros_end.is_some() { start } else { 0 };
        let mut good = self.synced(bad, max, &mut marks).map(|_| bad);
        let least = if self.band.is_some() { 64 } else { 512 };
        for step in 0..usize::BITS {
            if good.is_some() || rest >> step < least {
                break;
            }
            let from = self.len - (rest >> step);
            if self.synced(from, max, &mut marks).is_some() {
                good = Some(from);
                break;
            }
            bad = from;
        }
        let mut good = good?;
        while good.saturating_sub(bad) > 16 {
            let middle = (good + bad) / 2;
            if self.synced(middle, max, &mut marks).is_some() {
                good = middle;
            } else {
                bad = middle;
            }
        }
        let mut other = vec![];
        let (at, phase) = self.synced(good, max, &mut marks)?;
        self.synced(good + 64, max, &mut other)?;
        Some(Tail { at, phase, all: marks.len() - 1, good: common(&marks, &other).saturating_sub(1) })
    }

    fn base_tail(&self, start: usize, max: usize, columns: usize) -> Option<Tail> {
        let size = self.layout.len();
        let mut out = vec![0i16; (max + 1) * size * 64];
        let mut marks = vec![];
        let mut best: Option<(i64, usize, usize)> = None;
        for part in 0..8 {
            let from = start + (self.len - start.min(self.len)) * part / 8;
            for (byte, phase) in (from..(from + 4).min(self.len)).flat_map(|b| (0..size).map(move |p| (b, p))) {
                if self.run(byte * 8, self.len * 8, phase, max, Some(&mut out), &mut marks) != Stop::End {
                    continue;
                }
                let count = marks.len() - 1;
                if count < columns * 2 {
                    continue;
                }
                let level = |mcu: usize, b: usize| out[(mcu * size + b) * 64] as i64;
                let first = columns.max(count - (count / 8).max(columns).min(count - columns));
                let rough = (first..count).flat_map(|m| (0..size).map(move |b| (m, b))).map(|(m, b)| (level(m, b) - level(m - columns, b)).abs().min(200)).sum::<i64>();
                let rough = rough * 1000 / ((count - first) * size) as i64;
                if best.is_none_or(|b| rough * 11 < b.0 * 10) {
                    best = Some((rough, byte * 8, phase));
                }
            }
        }
        let (_, at, phase) = best?;
        self.run(at, self.len * 8, phase, max, None, &mut marks);
        let mut other = vec![];
        let mut agree = |from: usize, marks: &[usize]| {
            (from..(from + 8).min(self.len))
                .flat_map(|b| (0..size).map(move |p| (b * 8, p)))
                .map(|(at, phase)| match self.run(at, self.len * 8, phase, max, None, &mut other) {
                    Stop::End => (common(marks, &other), at, phase, other.len()),
                    _ => (0, at, phase, 0),
                })
                .max()
        };
        let near = agree(at / 8 + 16, &marks)?;
        let mut best = Tail { at, phase, all: marks.len() - 1, good: near.0.saturating_sub(1) };
        let (mut bad, mut good) = (start, at / 8);
        while good.saturating_sub(bad) > 16 {
            let middle = (good + bad) / 2;
            match agree(middle, &marks) {
                Some((same, at, phase, all)) if same + 1 >= best.good.min(marks.len()) => {
                    good = middle;
                    self.run(at, self.len * 8, phase, max, None, &mut marks);
                    let near = agree(middle + 16, &marks)?;
                    if near.0 > best.good {
                        best = Tail { at, phase, all: all - 1, good: near.0 - 1 };
                    }
                }
                _ => bad = middle,
            }
        }
        Some(best)
    }
}

struct Tail {
    at: usize,
    phase: usize,
    all: usize,
    good: usize,
}

fn common(a: &[usize], b: &[usize]) -> usize {
    std::iter::zip(a.iter().rev(), b.iter().rev()).take_while(|(a, b)| a == b).count()
}

fn closes(rest: &[u8]) -> bool {
    let next = rest.iter().position(|b| *b != 0).map(|i| &rest[i..]);
    next.is_none_or(|n| n.starts_with(&[0xff, 0xd8]))
}

fn scan_end(data: &[u8], start: usize) -> (usize, bool) {
    let ends: Vec<usize> = data[start..].windows(2).enumerate().filter(|(_, w)| *w == [0xff, 0xd9]).map(|(i, _)| start + i).collect();
    let closing = ends.iter().find(|&&e| closes(&data[e + 2..]));
    match closing.or(ends.last()) {
        Some(end) => (*end, true),
        None => (data.len(), false),
    }
}

fn unstuff(data: &[u8]) -> (Vec<u8>, Vec<(usize, u8)>) {
    let (mut out, mut restarts) = (Vec::with_capacity(data.len() + 8), vec![]);
    let mut i = 0;
    while i < data.len() {
        out.push(data[i]);
        if data[i] == 0xff {
            match data.get(i + 1) {
                Some(0) => i += 1,
                Some(m @ 0xd0..=0xd7) => {
                    out.pop();
                    restarts.push((out.len(), m & 7));
                    i += 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    (out, restarts)
}

fn stray_marker(data: &[u8]) -> bool {
    data.windows(2).any(|w| w[0] == 0xff && !matches!(w[1], 0 | 0xd0..=0xd7 | 0xff))
}

struct Recovered {
    coefficients: Vec<i16>,
    good: usize,
    total: usize,
    intact: bool,
    lost: Vec<Range<usize>>,
    excess: bool,
}

fn recover(header: &Header, data: &[u8], start: Option<usize>) -> Option<Recovered> {
    if header.width * header.height > 150_000_000 || header.layout().len() > 10 {
        return None;
    }
    let from = start.unwrap_or(0);
    let last = scan_end(data, from);
    let early = data[from..].windows(2).position(|w| w == [0xff, 0xd9]).map(|i| from + i).filter(|&e| start.is_some() && e != last.0);
    if let Some(found) = early.and_then(|end| recover_between(header, data, start, (end, true))).filter(|f| f.intact) {
        return Some(found);
    }
    recover_between(header, data, start, last)
}

fn recover_between(header: &Header, data: &[u8], start: Option<usize>, (end, anchored): (usize, bool)) -> Option<Recovered> {
    let (columns, rows) = header.mcus();
    let total = columns * rows;
    let layout = header.layout();
    let from = start.unwrap_or(0);
    let (bytes, restarts) = unstuff(&data[from..end]);
    let scan = Scan::new(header, bytes, None);
    let size = layout.len() * 64;
    let mut found = salvage(&scan, &restarts, start.is_some(), anchored, total, columns, &|a, b, first, gone| seam(a, b, size, first, columns, total, gone))?;
    found.intact &= !stray_marker(&data[from..end]);
    Some(found)
}

type Join<'a> = &'a dyn Fn(&[i16], &[i16], usize, usize) -> usize;

fn salvage(
    scan: &Scan,
    restarts: &[(usize, u8)],
    from_start: bool,
    anchored: bool,
    total: usize,
    columns: usize,
    join: Join,
) -> Option<Recovered> {
    let len = scan.len;
    let size = scan.layout.len() * 64;
    let mut out = vec![0i16; total * size];
    let mut marks = vec![];
    if scan.header.restart > 0 {
        let (good, exact, lost) = by_intervals(scan, restarts, from_start, anchored, total, &mut out);
        return Some(Recovered { coefficients: out, good, total, intact: exact && good == total, lost, excess: restarts.len() * 50 > total.div_ceil(scan.header.restart) * 51 });
    }

    let mut head = 0;
    let mut damage = 0;
    let mut extra = 0;
    let mut gone = 0;
    if from_start {
        let stop = scan.run(0, len * 8, 0, total, Some(&mut out), &mut marks);
        head = marks.len() - 1;
        extra = if stop == Stop::Full { (len * 8).saturating_sub(marks[head]) } else { 0 };
        if stop == Stop::Full && extra < 64 {
            return Some(Recovered { coefficients: out, good: total, total, intact: true, lost: vec![], excess: false });
        }
        if stop == Stop::End {
            gone = total - head;
        }
        damage = marks[head] / 8;
    }
    let zeros = zero_runs(&scan.data[..len]);
    let zeros = zeros.first().map(|first| first.start..zeros[zeros.len() - 1].end);
    let foreign = scan.band.is_some() && zeros.is_none() && extra > 2048 * 8;
    let tail = if anchored && !foreign { scan.tail(damage, zeros.as_ref().map(|z| z.end), total + columns * 4, columns) } else { None };
    if let Some(zeros) = zeros {
        head = (0..head).take_while(|&i| marks[i + 1] <= zeros.start * 8).count();
    }
    let excess = extra * 50 > len * 8 || (!from_start && tail.as_ref().is_some_and(|t| t.good * 50 > total * 51));
    let Some(tail) = tail.filter(|t| t.good >= 8) else {
        if !from_start {
            return None;
        }
        out[head * size..].fill(0);
        return Some(Recovered { coefficients: out, good: head, total, intact: false, lost: vec![head..total], excess });
    };
    let count = tail.good.min(total);
    let mut first = total - count;
    let mut end = vec![0i16; (tail.all + 1) * size];
    scan.run(tail.at, len * 8, tail.phase, tail.all, Some(&mut end), &mut marks);
    end.truncate(tail.all * size);
    end.drain(..(tail.all - count) * size);
    if first < head {
        let place = join(&out[..head * size], &end, first, gone);
        end.drain(..(place - first) * size);
        (head, first) = (head.min(place.saturating_sub(gone)), place);
    }
    out[head * size..first * size].fill(0);
    out[first * size..].copy_from_slice(&end);
    if scan.band.is_none_or(|b| b.first == 0) {
        match_brightness(scan, &mut out, head, first, columns);
    }
    Some(Recovered { coefficients: out, good: head + total - first, total, intact: false, lost: vec![head..first], excess })
}

fn seam(a: &[i16], b: &[i16], size: usize, first: usize, columns: usize, total: usize, gone: usize) -> usize {
    let head = a.len() / size;
    let above = columns * (1 + gone.div_ceil(columns));
    let top = |i: usize| a[i * size] as i32;
    let bottom = |i: usize| b[(i - first) * size] as i32;
    let cost = |now: i32, before: i32, shift: i32| ((now - shift).abs().min(100) + (now - before).abs().min(100)) as i64;
    let step = (columns / 48).max(1);
    let mut shifts = vec![];
    let mut gain = |p: usize| {
        let places = p.max(first + 1).max(above + 1)..(p + columns).min(total);
        let across = |i: usize| bottom(i) - top(i - above);
        shifts.clear();
        shifts.extend(places.clone().step_by(step).map(across));
        shifts.sort_unstable();
        let shift = shifts.get(shifts.len() / 2).copied().unwrap_or(0);
        places
            .map(|i| {
                let without = if i > first + columns {
                    let own = |i: usize| bottom(i) - bottom(i - columns);
                    cost(own(i), own(i - 1), 0)
                } else if i < head {
                    let own = |i: usize| top(i) - top(i - columns);
                    cost(own(i), own(i - 1), 0)
                } else {
                    return 0;
                };
                without - cost(across(i), across(i - 1), shift)
            })
            .sum::<i64>()
    };
    (first..=(head + gone).min(total)).max_by_key(|&p| gain(p)).unwrap_or(head)
}

fn zero_runs(data: &[u8]) -> Vec<Range<usize>> {
    let (mut out, mut start) = (vec![], 0);
    for i in 0..=data.len() {
        if data.get(i) != Some(&0) {
            if i - start >= 32 {
                out.push(start..i);
            }
            start = i + 1;
        }
    }
    out
}

fn place_intervals(
    restarts: &[(usize, u8)],
    from_start: bool,
    anchored: bool,
    intervals: usize,
    exact: &mut dyn FnMut(&[(usize, usize)], usize) -> bool,
) -> (Vec<(usize, usize)>, Option<usize>) {
    let mut places = vec![];
    let mut next = if from_start {
        places.push((0, 0));
        1
    } else if anchored {
        intervals.saturating_sub(restarts.len())
    } else {
        return (places, Some(0));
    };
    for (i, &(at, number)) in restarts.iter().enumerate() {
        let skipped = (number as usize + 9 - next % 8) % 8;
        let confirmed = restarts.get(i + 1).is_none_or(|(_, n)| *n == (number + 1) % 8);
        if skipped == 0 || confirmed {
            places.push((at, next + skipped));
            next += skipped + 1;
        }
    }
    let damaged = (0..places.len()).find(|&i| !exact(&places, i));
    if let Some(damaged) = damaged.filter(|_| anchored) {
        let n = places.len();
        for (k, (_, index)) in places.iter_mut().enumerate().skip(damaged + 1) {
            let back = intervals.saturating_sub(n - k);
            if back > *index && back % 8 == *index % 8 {
                *index = back;
            }
        }
    }
    places.retain(|p| p.1 < intervals);
    (places, damaged)
}

fn by_intervals(scan: &Scan, restarts: &[(usize, u8)], from_start: bool, anchored: bool, total: usize, out: &mut [i16]) -> (usize, bool, Vec<Range<usize>>) {
    let step = scan.header.restart;
    let size = scan.layout.len() * 64;
    let mut marks = vec![];
    let mut exact = |places: &[(usize, usize)], i: usize| {
        let (at, index) = places[i];
        let end = places.get(i + 1).map_or(scan.len, |p| p.0) * 8;
        let count = step.min(total.saturating_sub(index * step));
        scan.run(at * 8, end, 0, count, None, &mut marks) == Stop::Full && end.saturating_sub(marks[count]) < 64
    };
    let (places, damaged) = place_intervals(restarts, from_start, anchored, total.div_ceil(step), &mut exact);
    let (mut good, mut next, mut lost) = (0, 0, vec![]);
    for (i, &(at, index)) in places.iter().enumerate() {
        let end = places.get(i + 1).map_or(scan.len, |p| p.0);
        let first = index * step;
        let count = step.min(total - first);
        let part = &mut out[first * size..(first + count) * size];
        let stop = scan.run(at * 8, end * 8, 0, count, Some(part), &mut marks);
        let mut done = marks.len() - 1;
        let clean = stop == Stop::Full && (end * 8).saturating_sub(marks[done]) < 64;
        if let Some(zeros) = zero_runs(&scan.data[at..end]).first().filter(|_| done < count) {
            done = (0..done).take_while(|&i| marks[i + 1] <= (at + zeros.start) * 8).count();
        }
        out[(first + done) * size..(first + count) * size].fill(0);
        good += done;
        lost.push(next..first);
        if !clean {
            lost.push(first..first + count);
        }
        next = first + count;
    }
    lost.push(next..total);
    lost.retain(|l| !l.is_empty());
    (good, damaged.is_none(), lost)
}

fn match_brightness(scan: &Scan, out: &mut [i16], head: usize, first: usize, columns: usize) {
    let blocks = scan.layout.len();
    let total = out.len() / 64 / blocks;
    if first >= total {
        return;
    }
    for (c, component) in scan.header.components.iter().enumerate() {
        let places: Vec<usize> = (0..blocks).filter(|&b| scan.layout[b] == c).collect();
        let level = |out: &[i16], mcu: usize| {
            places.iter().map(|b| out[(mcu * blocks + b) * 64] as i32).sum::<i32>()
        };
        let mut shifts: Vec<i32> = (first..total.min(first + columns))
            .map(|mcu| {
                let above = (0..head).rev().take(columns).find(|m| m % columns == mcu % columns);
                above.map_or(0, |m| level(out, m)) - level(out, mcu)
            })
            .collect();
        shifts.sort_unstable();
        let mut shift = (shifts[shifts.len() / 2] as f64 / places.len() as f64).round() as i32;
        let clean = if first + columns < total { first + columns } else { first };
        let values = (clean * blocks..total * blocks).filter(|b| scan.layout[b % blocks] == c).map(|b| out[b * 64] as i32);
        let (low, high) = values.fold((i32::MAX, i32::MIN), |(l, h), v| (l.min(v), h.max(v)));
        let limit = 1024 / (scan.header.quant[component.quant][0] as i32).max(1);
        shift = shift.min(limit - high).max(-limit - low);
        for block in (first * blocks..total * blocks).filter(|b| scan.layout[b % blocks] == c) {
            out[block * 64] = (out[block * 64] as i32 + shift).clamp(-2047, 2047) as i16;
        }
    }
}

const DC_COUNTS: [[u8; 16]; 2] = [[0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0]];
const AC_COUNTS: [[u8; 16]; 2] = [[0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d], [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77]];
const AC_SYMBOLS: [&[u8; 162]; 2] = [
    b"\x01\x02\x03\x00\x04\x11\x05\x12\x21\x31\x41\x06\x13\x51\x61\x07\x22\x71\x14\x32\x81\x91\xa1\x08\x23\x42\xb1\xc1\x15\x52\xd1\xf0\x24\x33\x62\x72\x82\x09\x0a\x16\x17\x18\x19\x1a\x25\x26\x27\x28\x29\x2a\x34\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\x58\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x83\x84\x85\x86\x87\x88\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\xb4\xb5\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\xda\xe1\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf1\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa",
    b"\x00\x01\x02\x03\x11\x04\x05\x21\x31\x06\x12\x41\x51\x07\x61\x71\x13\x22\x32\x81\x08\x14\x42\x91\xa1\xb1\xc1\x09\x23\x33\x52\xf0\x15\x62\x72\xd1\x0a\x16\x24\x34\xe1\x25\xf1\x17\x18\x19\x1a\x26\x27\x28\x29\x2a\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\x58\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x82\x83\x84\x85\x86\x87\x88\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\xb4\xb5\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\xda\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa",
];

fn codes(counts: &[u8; 16], symbols: &[u8]) -> [(u32, u32); 256] {
    let (mut out, mut code, mut symbols) = ([(0, 0); 256], 0, symbols.iter());
    for (len, count) in counts.iter().enumerate() {
        for symbol in symbols.by_ref().take(*count as usize) {
            out[*symbol as usize] = (code, len as u32 + 1);
            code += 1;
        }
        code <<= 1;
    }
    out
}

fn write(header: &Header, coefficients: &[i16], borrowed: bool) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    for app in &header.apps {
        let body = &app[4..];
        let color = body.starts_with(b"JFIF") || body.starts_with(b"ICC_PROFILE") || body.starts_with(b"Adobe");
        if !body.starts_with(b"MPF\0") && (!borrowed || color) {
            out.extend(app);
        }
    }
    out.extend(&header.dqt);
    out.extend(&header.sof);
    let dc_symbols: Vec<u8> = (0..12).collect();
    for i in 0..2 {
        for (kind, counts, symbols) in [(0, &DC_COUNTS[i], &dc_symbols[..]), (0x10, &AC_COUNTS[i], &AC_SYMBOLS[i][..])] {
            out.extend([0xff, 0xc4, 0, (19 + symbols.len()) as u8, kind | i as u8]);
            out.extend(counts);
            out.extend(symbols);
        }
    }
    let n = header.components.len();
    out.extend([0xff, 0xda, 0, (6 + 2 * n) as u8, n as u8]);
    for (i, c) in header.components.iter().enumerate() {
        out.extend([c.id, if i == 0 { 0 } else { 0x11 }]);
    }
    out.extend([0, 63, 0]);

    let dc_codes = [0, 1].map(|i| codes(&DC_COUNTS[i], &dc_symbols));
    let ac_codes = [0, 1].map(|i| codes(&AC_COUNTS[i], AC_SYMBOLS[i]));
    let (mut buffer, mut used) = (0u64, 0u32);
    let mut put = |out: &mut Vec<u8>, value: u32, len: u32| {
        buffer = buffer << len | value as u64;
        used += len;
        while used >= 8 {
            used -= 8;
            let byte = (buffer >> used) as u8;
            out.push(byte);
            if byte == 0xff {
                out.push(0);
            }
        }
    };
    let mut symbol = |out: &mut Vec<u8>, table: &[(u32, u32); 256], run: usize, v: i32| {
        let size = 32 - v.unsigned_abs().leading_zeros();
        let (code, len) = table[run << 4 | size as usize];
        put(out, code, len);
        put(out, (if v < 0 { v - 1 } else { v }) as u32 & ((1 << size) - 1), size);
    };
    let layout = header.layout();
    let mut previous = [0i32; 4];
    for (i, block) in coefficients.chunks(64).enumerate() {
        let c = layout[i % layout.len()];
        let table = c.min(1);
        let dc = block[0] as i32;
        let step = (dc - previous[c]).clamp(-2047, 2047);
        previous[c] += step;
        symbol(&mut out, &dc_codes[table], 0, step);
        let mut zeros = 0;
        for v in &block[1..] {
            if *v == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                symbol(&mut out, &ac_codes[table], 15, 0);
                zeros -= 16;
            }
            symbol(&mut out, &ac_codes[table], zeros, *v as i32);
            zeros = 0;
        }
        if zeros > 0 {
            symbol(&mut out, &ac_codes[table], 0, 0);
        }
    }
    put(&mut out, 0x7f, 7);
    out.extend([0xff, 0xd9]);
    out
}

pub fn damaged(data: &[u8]) -> bool {
    let unknown = Header::find(data).is_some_and(|(_, h)| !h.baseline && h.sof[1] != 0xc2);
    !unknown && !matches!(repair(data, std::iter::empty()), Err(Failure::Healthy(_)))
}

pub fn repair(data: &[u8], donors: impl Iterator<Item = Vec<u8>>) -> Result<Repaired, Failure> {
    let foreign: [&[u8]; 7] = [b"\x89PNG", b"GIF8", b"RIFF", b"BM", b"II*\0", b"MM\0*", b"\0\0\x01\0"];
    if foreign.iter().any(|f| data.starts_with(f)) || data.get(4..8) == Some(b"ftyp") {
        return Err(Failure::Healthy(tr("Внутри не JPEG, а другой формат.")));
    }
    let own = Header::find(data);
    if own.as_ref().is_some_and(|(_, h)| !h.baseline && h.sof[1] != 0xc2) {
        return Err(Failure::Lost(tr("Такую редкую разновидность JPEG программа не проверяет.").into()));
    }
    let mut best: Option<(Recovered, Header, bool)> = None;
    let mut detail = 1.0;
    if let Some((at, header)) = own {
        let (end, anchored) = scan_end(data, header.end);
        let found = if header.baseline { recover(&header, data, Some(header.end)).map(|r| (r, 1.0)) } else { progressive::recover(&header, data) };
        if let Some((found, kept)) = found {
            detail = kept;
            if found.intact {
                let bytes = match (at, anchored) {
                    (0, true) => return Err(Failure::Healthy(tr("Явных повреждений не найдено, копия не нужна."))),
                    (_, true) => data[at..].to_vec(),
                    _ => [&data[at..end], &[0xff, 0xd9]].concat(),
                };
                return Ok(Repaired { bytes, share: 1.0, borrowed: false, detail: 1.0 });
            }
            best = Some((found, header, false));
        }
    }
    let share = |r: &Recovered| r.good as f64 / r.total as f64;
    if best.as_ref().is_none_or(|b| share(&b.0) < 0.05) {
        let mut tried = vec![];
        for donor in donors {
            let Some((_, header)) = Header::find(&donor).filter(|(_, h)| h.baseline) else { continue };
            let key = [&header.sof[..], &header.dqt, &header.dht, &header.sos, &header.restart.to_be_bytes()].concat();
            if tried.contains(&key) {
                continue;
            }
            tried.push(key);
            let n = header.sos.len();
            let starts = data.windows(n).enumerate().filter(|(_, w)| *w == header.sos).map(|(i, _)| Some(i + n));
            let starts: Vec<_> = starts.take(4).chain([None]).collect();
            let found = starts.into_iter().filter_map(|s| recover(&header, data, s)).filter(|r| !r.excess && share(r) > 0.25).max_by_key(|r| (r.intact, r.good));
            let rank = |r: &Recovered| (r.intact, share(r));
            if let Some(found) = found.filter(|f| best.as_ref().is_none_or(|b| rank(f) > rank(&b.0))) {
                let done = found.intact;
                best = Some((found, header, true));
                detail = 1.0;
                if done {
                    break;
                }
            }
        }
    }
    match best {
        Some((found, mut header, borrowed)) if share(&found) >= 0.02 => {
            if !header.baseline {
                header.components = header.frame_components().ok_or(Failure::Lost(tr("Заголовок повреждён.").into()))?;
                header.sof[1] = 0xc0;
            }
            Ok(Repaired { bytes: write(&header, &found.coefficients, borrowed), share: share(&found), borrowed, detail })
        }
        _ => Err(Failure::Lost(tr("Восстановить не удалось: данных снимка не осталось или нет целого JPEG с той же камеры в этой папке.").into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)).unwrap()
    }

    fn blocks(data: &[u8]) -> Vec<i16> {
        let (_, header) = Header::find(data).unwrap();
        let found = recover(&header, data, Some(header.end)).unwrap();
        assert!(found.intact, "починенный файл сам не читается");
        found.coefficients
    }

    fn same(good: &[u8], fixed: &[u8]) -> f64 {
        let (a, b) = (blocks(good), blocks(fixed));
        assert_eq!(a.len(), b.len());
        let equal = std::iter::zip(a.chunks(64), b.chunks(64)).filter(|(a, b)| a[1..] == b[1..]).count();
        equal as f64 * 64.0 / a.len() as f64
    }

    #[test]
    fn repairs_damage() {
        for name in ["photo.jpg", "photo-rst.jpg"] {
            let good = file(name);
            let middle = good.len() / 2;
            assert!(repair(&good, std::iter::empty()).is_err(), "целый файл чинить нечего");

            let junk = [&b"junk junk"[..], &good].concat();
            assert!(repair(&junk, std::iter::empty()).unwrap().bytes == good);
            assert!(repair(&good[..good.len() - 2], std::iter::empty()).unwrap().bytes == good);

            let mut zeros = good.clone();
            zeros[middle..middle + 2000].fill(0);
            let removed = [&good[..middle], &good[middle + 300..]].concat();
            for (case, data, least) in [("обрезан", &good[..middle], 0.4), ("нули", &zeros, 0.85), ("вырезано", &removed, 0.9)] {
                let fixed = repair(data, std::iter::empty()).unwrap();
                let same = same(&good, &fixed.bytes);
                assert!(same > least && fixed.share < 1.0 + 1e-9, "{name}, {case}: {same} из {}", fixed.share);
                assert!(!fixed.borrowed);
            }

            let mut headless = good.clone();
            headless[..700].fill(0);
            assert!(repair(&headless, std::iter::empty()).is_err());
        }
        let good = file("photo.jpg");
        for lost in [500, 1500] {
            let mut headless = good.clone();
            headless[..lost].fill(0);
            let fixed = repair(&headless, [good[..99].to_vec(), file("donor.jpg")].into_iter()).unwrap();
            let same = same(&good, &fixed.bytes);
            assert!(fixed.borrowed && same > 0.9, "без {lost} байт: {same}");
        }
        assert!(repair(&vec![0; 50_000], [file("donor.jpg")].into_iter()).is_err());
        let mut headless = good.clone();
        headless[..500].fill(0);
        assert!(repair(&headless, [file("photo-rst.jpg"), file("donor.jpg")].into_iter()).unwrap().share > 0.9);
        let mut progressive = file("photo-progressive-rst.jpg");
        progressive[..700].fill(0);
        for donor in ["donor.jpg", "photo-rst.jpg", "photo-sequential.jpg"] {
            assert!(repair(&progressive, [file(donor)].into_iter()).is_err(), "{donor}");
        }
        let mut headless = good.clone();
        headless[..500].fill(0);
        let mut half = file("donor.jpg");
        let sof = half.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        half[sof + 5..sof + 7].copy_from_slice(&160u16.to_be_bytes());
        let fixed = repair(&headless, [half, file("donor.jpg")].into_iter()).unwrap();
        assert_eq!(Header::find(&fixed.bytes).unwrap().1.height, 320);
    }

    #[test]
    fn healthy_files_are_left_alone() {
        for name in ["photo.jpg", "photo-progressive.jpg", "plain.jpg", "adobe.jpg", "dated.jpg", "p3.png"] {
            assert!(!damaged(&file(name)), "{name}");
        }
        let photo = file("photo.jpg");
        assert!(damaged(&photo[..photo.len() / 2]) && damaged(&photo[500..]) && damaged(b"") && damaged(&[0; 5000]));
        let mut video = b"\0\0\0\x18ftypmp42".to_vec();
        video.extend((0..600_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8));
        video.extend([0xff, 0xd9, 7]);
        for name in ["photo.jpg", "photo-rst.jpg", "photo-progressive.jpg", "photo-progressive-rst.jpg"] {
            let motion = [file(name), video.clone()].concat();
            assert!(matches!(repair(&motion, std::iter::empty()), Err(Failure::Healthy(_))), "{name} с видео");
        }
        assert!(matches!(repair(&file("p3.png"), [file("donor.jpg")].into_iter()), Err(Failure::Healthy(_))));
    }

    #[test]
    fn repairs_progressive() {
        let reference = file("photo-sequential.jpg");
        for name in ["photo-progressive.jpg", "photo-progressive-rst.jpg"] {
            let good = file(name);
            assert!(repair(&good, std::iter::empty()).is_err(), "{name}: целый файл чинить нечего");
            assert!(repair(&good[..good.len() - 2], std::iter::empty()).unwrap().bytes == good);
            let (_, header) = Header::find(&good).unwrap();
            let (read, detail) = progressive::recover(&header, &good).unwrap();
            assert!(read.intact && detail == 1.0 && read.coefficients == blocks(&reference), "{name}: прочитан неверно");

            let cut = repair(&good[..good.len() * 7 / 10], std::iter::empty()).unwrap();
            assert!(cut.share == 1.0 && (0.3..0.95).contains(&cut.detail), "{name}: {} {}", cut.share, cut.detail);

            for at in [10, 30, 50, 70, 90] {
                let at = good.len() * at / 100;
                let removed = [&good[..at], &good[at + 200..]].concat();
                let mut zeros = good.clone();
                zeros[at..at + 200].fill(0);
                for (case, data) in [("вырезано", removed), ("нули", zeros)] {
                    let fixed = repair(&data, std::iter::empty()).unwrap();
                    assert_eq!(blocks(&fixed.bytes).len(), read.coefficients.len());
                    assert!(fixed.share > 0.8 && !fixed.borrowed, "{name}, {case} с {at}: {}", fixed.share);
                }
            }
        }
    }

    #[test]
    fn random_damage_never_panics() {
        let mut seed = 7u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        for i in 0..480 {
            let mut data = file(["photo.jpg", "photo-rst.jpg", "photo-progressive.jpg", "photo-progressive-rst.jpg"][i % 4]);
            for _ in 0..1 + random(4) {
                let at = if random(3) > 0 { random(700) } else { random(data.len()) };
                let n = 1 + random(12);
                for b in data.iter_mut().skip(at).take(n) {
                    *b = random(256) as u8;
                }
            }
            data.truncate(1 + random(data.len() * 2));
            let _ = repair(&data, [file("donor.jpg")].into_iter());
        }
    }
}
