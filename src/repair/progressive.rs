use super::*;

struct Pass {
    header: Header,
    parts: Vec<usize>,
    band: Band,
    before: u8,
    data: Range<usize>,
    closed: bool,
}

enum Segment {
    Tables,
    Restart(usize),
    Scan { parts: Vec<(usize, usize, usize)>, band: Band, before: u8 },
    End,
}

fn segment(data: &[u8], at: usize, frame: &Header) -> Option<(Segment, usize)> {
    let marker = *data.get(at + 1)?;
    if data[at] != 0xff {
        return None;
    }
    if marker == 0xd9 {
        return Some((Segment::End, at + 2));
    }
    if ![0xc4, 0xda, 0xdd].contains(&marker) {
        return None;
    }
    let len = u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]) as usize;
    let body = data.get(at + 4..at + 2 + len)?;
    let segment = match marker {
        0xc4 => {
            read_huffman(&mut Default::default(), body)?;
            Segment::Tables
        }
        0xdd => Segment::Restart(u16::from_be_bytes(body.try_into().ok()?) as usize),
        _ => {
            let n = *body.first()? as usize;
            if !(1..=4).contains(&n) || body.len() != n * 2 + 4 {
                return None;
            }
            let parts = body[1..1 + n * 2]
                .chunks(2)
                .map(|c| Some((frame.components.iter().position(|f| f.id == c[0])?, (c[1] >> 4) as usize, (c[1] & 15) as usize)))
                .collect::<Option<Vec<_>>>()?;
            let [first, last, bits] = body[1 + n * 2..] else { return None };
            let (before, shift) = (bits >> 4, bits & 15);
            let shape = if first == 0 { last == 0 } else { n == 1 && first <= last && last < 64 };
            if !shape || shift > 13 || (before != 0 && before != shift + 1) || parts.iter().any(|p| p.1 > 3 || p.2 > 3) {
                return None;
            }
            let band = Band { first: first as usize, last: last as usize, shift };
            Segment::Scan { parts, band, before }
        }
    };
    Some((segment, at + 2 + len))
}

fn passes(data: &[u8], frame: &Header) -> (Vec<Pass>, bool) {
    let next = |from: usize| {
        let mut found = (from..data.len().saturating_sub(1)).filter(|&i| data[i] == 0xff).filter_map(|i| Some((i, segment(data, i, frame)?)));
        found.find(|(i, (s, _))| match s {
            Segment::End => {
                closes(&data[i + 2..]) || !(i + 2..data.len() - 1).any(|j| data[j] == 0xff && matches!(segment(data, j, frame), Some((Segment::Scan { .. }, _))))
            }
            _ => true,
        })
    };
    let (mut out, mut current) = (vec![], frame.clone());
    let mut place = segment(data, frame.end - frame.sos.len(), frame).map(|s| (frame.end - frame.sos.len(), s));
    while let Some((at, (found, end))) = place {
        match found {
            Segment::End => return (out, true),
            Segment::Tables => {
                let _ = read_huffman(&mut current.huffman, &data[at + 4..end]);
            }
            Segment::Restart(n) => current.restart = n,
            Segment::Scan { parts, band, before } => {
                place = next(end);
                let mut header = current.clone();
                header.components = parts
                    .iter()
                    .map(|&(i, dc, ac)| Component { dc, ac, ..frame.components[i].clone() })
                    .collect();
                if let [one] = &mut header.components[..] {
                    (one.h, one.v) = (1, 1);
                }
                let stop = place.as_ref().map_or(data.len(), |p| p.0);
                out.push(Pass { header, parts: parts.iter().map(|p| p.0).collect(), band, before, data: end..stop, closed: place.is_some() });
                continue;
            }
        }
        place = next(end);
    }
    (out, false)
}

struct Plane {
    columns: usize,
    places: Vec<usize>,
    known: Vec<u64>,
    exact: Vec<u64>,
    shift: [Option<u8>; 64],
}

impl Plane {
    fn new(frame: &Header, index: usize) -> Self {
        let part = &frame.components[index];
        let h = frame.components.iter().map(|c| c.h).max().unwrap_or(1);
        let v = frame.components.iter().map(|c| c.v).max().unwrap_or(1);
        let columns = (frame.width * part.h).div_ceil(8 * h);
        let rows = (frame.height * part.v).div_ceil(8 * v);
        let before: usize = frame.components[..index].iter().map(|c| c.h * c.v).sum();
        let (size, across) = (frame.layout().len(), frame.mcus().0);
        let place = |i: usize| {
            let (x, y) = (i % columns, i / columns);
            (y / part.v * across + x / part.h) * size + before + y % part.v * part.h + x % part.h
        };
        let n = columns * rows;
        Self { columns, places: (0..n).map(place).collect(), known: vec![0; n], exact: vec![0; n], shift: [None; 64] }
    }
}

fn mask(band: &Band) -> u64 {
    (band.first..=band.last).fold(0, |m, k| m | 1 << k)
}

pub(super) fn recover(header: &Header, data: &[u8]) -> Option<(Recovered, f64)> {
    let mut frame = header.clone();
    frame.components = frame.frame_components()?;
    let (columns, rows) = frame.mcus();
    let (total, size) = (columns * rows, frame.layout().len());
    if frame.width * frame.height > 150_000_000 || size > 10 {
        return None;
    }
    let mut out = vec![0i16; total * size * 64];
    let mut planes: Vec<Plane> = (0..frame.components.len()).map(|i| Plane::new(&frame, i)).collect();
    let (passes, ended) = passes(data, &frame);
    let mut intact = true;
    let mut good = 0;
    let mut base_read = false;
    for pass in &passes {
        let (bytes, restarts) = unstuff(&data[pass.data.clone()]);
        let scan = Scan::new(&pass.header, bytes, Some(pass.band));
        let whole = pass.parts.len() == planes.len();
        intact &= !stray_marker(&data[pass.data.clone()]);
        intact &= match (pass.band.first, pass.before) {
            (0, 0) if whole && !base_read => {
                base_read = true;
                let found = salvage(&scan, &restarts, true, pass.closed, total, columns, &|a, b, first, gone| seam(a, b, size * 64, first, columns, total, gone))?;
                good = found.good;
                out = found.coefficients;
                found.intact
            }
            (0, 0) if pass.parts.len() == 1 && !base_read => {
                let plane = &planes[pass.parts[0]];
                let (n, columns) = (plane.places.len(), plane.columns);
                let found = salvage(&scan, &restarts, true, pass.closed, n, columns, &|a, b, first, gone| seam(a, b, 64, first, columns, n, gone))?;
                for (place, block) in std::iter::zip(&plane.places, found.coefficients.chunks(64)) {
                    out[place * 64] = block[0];
                }
                if pass.parts[0] == 0 {
                    good = found.good * total / n;
                }
                found.intact
            }
            (0, 0) => false,
            (0, _) => refine_base(&scan, &restarts, pass, &planes, &mut out, whole),
            (_, 0) => details(&scan, &restarts, pass, &mut planes[pass.parts[0]], &frame, &mut out),
            _ => refine_details(&scan, &restarts, pass, &mut planes[pass.parts[0]], &mut out),
        };
    }
    intact &= ended || planes.iter().all(|p| p.shift[1..].iter().all(|s| *s == Some(0)));
    for block in out.chunks_mut(64) {
        block[1..].iter_mut().for_each(|v| *v = (*v).clamp(-1023, 1023));
    }
    let luma = &planes[0];
    let kept: f64 = (1..64)
        .map(|k| {
            let full = if luma.shift[k] == Some(0) { 1.0 } else { 0.5 };
            let bit = |m: &[u64], i: usize| m[i] >> k & 1 == 1;
            (0..luma.places.len()).map(|i| if bit(&luma.exact, i) { full } else if bit(&luma.known, i) { 0.5 } else { 0.0 }).sum::<f64>()
        })
        .sum();
    let detail = kept / (63 * luma.places.len()) as f64;
    Some((Recovered { coefficients: out, good, total, intact, lost: vec![], excess: false }, detail))
}

fn refine_base(scan: &Scan, restarts: &[(usize, u8)], pass: &Pass, planes: &[Plane], out: &mut [i16], whole: bool) -> bool {
    let parts = &pass.parts;
    let n = if whole { out.len() / 64 } else if parts.len() == 1 { planes[parts[0]].places.len() } else { return false };
    let bit = 1 << scan.band.map_or(0, |b| b.shift);
    let (places, step, mut clean) = refined_intervals(scan, restarts, pass.closed, n, scan.layout.len());
    for (i, &(at, index)) in places.iter().enumerate() {
        let end = places.get(i + 1).map_or(scan.len, |p| p.0);
        let first = index * step;
        let count = step.min(n - first);
        clean &= end - at == count.div_ceil(8);
        for i in 0..count.min((end - at) * 8) {
            if scan.bits(at * 8 + i) >> 15 == 1 {
                out[if whole { first + i } else { planes[parts[0]].places[first + i] } * 64] += bit;
            }
        }
    }
    clean
}

fn refined_intervals(scan: &Scan, restarts: &[(usize, u8)], closed: bool, n: usize, blocks: usize) -> (Vec<(usize, usize)>, usize, bool) {
    if scan.header.restart == 0 {
        return (vec![(0, 0)], n, true);
    }
    let step = scan.header.restart * blocks;
    let intervals = n.div_ceil(step);
    let (places, damaged) = place_intervals(restarts, true, closed, intervals, &mut |p, i| p.get(i + 1).is_none_or(|next| next.1 == p[i].1 + 1));
    let all = places.len() == intervals;
    let places = if all || damaged.is_some() || !closed { places } else { vec![] };
    (places, step, all)
}

fn details(scan: &Scan, restarts: &[(usize, u8)], pass: &Pass, plane: &mut Plane, frame: &Header, out: &mut [i16]) -> bool {
    let band = pass.band;
    if (band.first..=band.last).any(|k| plane.shift[k].is_some()) {
        return false;
    }
    let n = plane.places.len();
    let columns = plane.columns;
    let quant = &frame.quant[frame.components[pass.parts[0]].quant];
    let at = |i: usize, k: usize| out[plane.places[i] * 64 + k] as f32;
    let fits = |block: &[i16], i: usize| {
        if band.first == 1 {
            let slope = |a: usize, b: usize, k: usize| 1.13885 / 8.0 * (at(a, 0) - at(b, 0)) * quant[0] as f32 / quant[k].max(1) as f32;
            let x = i % columns;
            let across = if x > 0 && x + 1 < columns { slope(i - 1, i + 1, 1) } else { 0.0 };
            let down = if i >= columns && i + columns < n { slope(i - columns, i + columns, 2) } else { 0.0 };
            -(block[1] as f32 - across).abs().min(40.0) - (block[2] as f32 - down).abs().min(40.0)
        } else {
            let coarse: f32 = (1..band.first).map(|k| at(i, k).abs()).sum();
            let fine: f32 = block[band.first..=band.last].iter().map(|v| (*v as f32).abs()).sum();
            -(coarse.ln_1p() - fine.ln_1p()).abs()
        }
    };
    let join = |a: &[i16], b: &[i16], first: usize, gone: usize| {
        let head = a.len() / 64;
        let last = (head + gone).min(n);
        let from = first.max(gone);
        let mut sum = 0.0f64;
        let mut best = (0.0, from);
        for i in from..last {
            sum += (fits(&a[(i - gone) * 64..][..64], i - gone) - fits(&b[(i - first) * 64..][..64], i)) as f64;
            if sum > best.0 {
                best = (sum, i + 1);
            }
        }
        best.1
    };
    let Some(found) = salvage(scan, restarts, true, pass.closed, n, columns, &join) else { return false };
    for (i, block) in found.coefficients.chunks(64).enumerate() {
        out[plane.places[i] * 64..][band.first..=band.last].copy_from_slice(&block[band.first..=band.last]);
        plane.known[i] |= mask(&band);
        plane.exact[i] |= mask(&band);
    }
    for i in found.lost.iter().cloned().flatten() {
        plane.known[i] &= !mask(&band);
        plane.exact[i] &= !mask(&band);
    }
    plane.shift[band.first..=band.last].fill(Some(band.shift));
    found.intact
}

fn refine_details(scan: &Scan, restarts: &[(usize, u8)], pass: &Pass, plane: &mut Plane, out: &mut Vec<i16>) -> bool {
    let band = pass.band;
    let bits = mask(&band);
    let n = plane.places.len();
    let same = (band.first..=band.last).all(|k| plane.shift[k] == Some(pass.before));
    let table = scan.header.huffman[1][scan.header.components[0].ac].as_ref();
    let (true, Some(table)) = (same, table) else {
        plane.exact.iter_mut().for_each(|e| *e &= !bits);
        return false;
    };
    let old = out.clone();
    let (places, step, mut clean) = refined_intervals(scan, restarts, pass.closed, n, 1);
    let mut fine = vec![false; n];
    for (i, &(start, index)) in places.iter().enumerate() {
        let next = places.get(i + 1);
        let end = next.map_or(scan.len, |p| p.0);
        let first = index * step;
        let last = (first + step).min(n);
        let (mut at, mut run, mut done) = (start * 8, 0, first);
        let mut before = vec![];
        while done < last && plane.exact[done] & bits == bits {
            before.push(at);
            let block = &mut out[plane.places[done] * 64..][..64];
            if refine_block(scan, table, &band, &mut at, end * 8, &mut run, block).is_none() {
                break;
            }
            done += 1;
        }
        let mut sure = true;
        if done < last || (end * 8).saturating_sub(at) >= 64 {
            clean = false;
            if let Some(zeros) = zero_runs(&scan.data[start..end]).first() {
                done = first + before.iter().take_while(|b| **b < (start + zeros.start) * 8).count().min(done - first);
            } else if done == last && (next.is_some() || pass.closed) {
                sure = false;
            }
        }
        for place in plane.places[done..last].iter().map(|p| p * 64) {
            out[place..place + 64].copy_from_slice(&old[place..place + 64]);
        }
        fine[first..done].fill(sure);
    }
    for (exact, _) in std::iter::zip(&mut plane.exact, &fine).filter(|(_, f)| !**f) {
        *exact &= !bits;
    }
    plane.shift[band.first..=band.last].fill(Some(band.shift));
    clean && fine.iter().all(|f| *f)
}

fn refine_block(scan: &Scan, table: &Huffman, band: &Band, at: &mut usize, end: usize, run: &mut usize, block: &mut [i16]) -> Option<()> {
    let one = 1i16 << band.shift;
    let take = |at: &mut usize, n: usize| {
        if *at + n > end {
            return None;
        }
        let v = if n == 0 { 0 } else { scan.bits(*at) >> (16 - n) };
        *at += n;
        Some(v as usize)
    };
    let sharpen = |at: &mut usize, v: &mut i16| {
        if take(at, 1)? == 1 {
            *v = v.saturating_add(one * v.signum());
        }
        Some(())
    };
    let mut k = band.first;
    while *run == 0 && k <= band.last {
        if *at >= end {
            return None;
        }
        let (len, symbol) = table.decode(scan.bits(*at))?;
        take(at, len)?;
        let mut zeros = symbol >> 4;
        let fresh = match symbol & 15 {
            0 if zeros < 15 => {
                *run = (1 << zeros) + take(at, zeros as usize)?;
                break;
            }
            0 => 0,
            1 => if take(at, 1)? == 1 { one } else { -one },
            _ => return None,
        };
        loop {
            if k > band.last {
                if fresh != 0 {
                    return None;
                }
                break;
            }
            let v = &mut block[k];
            k += 1;
            if *v != 0 {
                sharpen(at, v)?;
            } else if zeros == 0 {
                *v = fresh;
                break;
            } else {
                zeros -= 1;
            }
        }
    }
    if *run > 0 {
        for v in block[k..=band.last].iter_mut().filter(|v| **v != 0) {
            sharpen(at, v)?;
        }
        *run -= 1;
    }
    Some(())
}
