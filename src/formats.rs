use crate::{
    files,
    image::{self, Decoder},
    lang::tr,
};
use eframe::egui::{vec2, Color32, ColorImage, Context, TextureHandle, TextureId, TextureOptions, Vec2};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, OnceLock},
    thread,
};
use windows::{
    core::{Error, Interface, Result, GUID, HSTRING, PCWSTR},
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Storage::Streams::IRandomAccessStream,
    Win32::{
        Foundation::{E_FAIL, E_OUTOFMEMORY},
        Graphics::Imaging::*,
        System::{
            Com::{StructuredStorage::PROPVARIANT, IStream, STREAM_SEEK_SET},
            WinRT::{CreateRandomAccessStreamOverStream, BSOS_DEFAULT},
        },
        UI::Shell::SHCreateMemStream,
    },
};

const VECTOR: f32 = 4096.0;
const MOST: u64 = 512 << 20;
const PIXELS: usize = 1 << 28;

pub struct Raw {
    pub size: [u32; 2],
    pub format: GUID,
    pub bytes: Vec<u8>,
    pub icc: Option<Vec<u8>>,
    pub original: Vec2,
}

fn is(path: &Path, kinds: &[&str]) -> bool {
    path.extension().is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

pub fn vector(path: &Path) -> bool {
    is(path, &["svg", "svgz", "ai"])
}

pub fn own(path: &Path) -> bool {
    vector(path) || is(path, &["psd", "psb", "tga"])
}

pub fn keeps_original(path: &Path) -> bool {
    let moving = || {
        let mut head = [0; 21];
        std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && &head[12..16] == b"VP8X" && head[20] & 2 != 0
    };
    own(path) || is(path, &["ico", "gif"]) || is(path, crate::library::RAW) || is(path, &["webp"]) && moving()
}

pub fn why(path: &Path) -> &'static str {
    match () {
        _ if files::in_cloud(path) => tr("Файл в облаке и не скачался. Нужны запущенная программа облака и интернет"),
        _ if is(path, &["ai"]) => tr("В этом файле Illustrator нет картинки для просмотра. Сохраните его с совместимостью с PDF"),
        _ if is(path, &["psd", "psb"]) => tr("В этом файле Photoshop нет готовой картинки. Сохраните его с максимальной совместимостью"),
        _ => tr("Не удалось открыть файл"),
    }
}

pub fn read(path: &Path, max_side: u32) -> Result<Raw> {
    if std::fs::metadata(path)?.len() > MOST * 4 {
        return Err(E_OUTOFMEMORY.into());
    }
    let bytes = std::fs::read(path)?;
    let image = match () {
        _ if is(path, &["svg", "svgz"]) => {
            // Глубоко вложенный SVG переполняет обычный стек и роняет программу.
            let work = thread::Builder::new().stack_size(64 << 20).spawn(move || svg(bytes, max_side))?;
            work.join().ok().flatten()
        }
        _ if is(path, &["ai"]) => return pdf(&bytes, max_side),
        _ if is(path, &["tga"]) => tga(&bytes),
        _ => psd(&bytes),
    };
    image.ok_or_else(|| E_FAIL.into())
}

pub fn sheet(image: &mut ColorImage) {
    let (mut light, mut solid) = (0u64, 0u64);
    for p in &image.pixels {
        light += (p.r() as u64 * 2 + p.g() as u64 * 5 + p.b() as u64) / 8;
        solid += p.a() as u64;
    }
    if solid < image.pixels.len() as u64 * 255 && light * 2 < solid {
        for p in &mut image.pixels {
            let back = 255 - p.a();
            *p = Color32::from_rgb(p.r().saturating_add(back), p.g().saturating_add(back), p.b().saturating_add(back));
        }
    }
}

fn svg(bytes: Vec<u8>, max_side: u32) -> Option<Raw> {
    use resvg::{tiny_skia, usvg};
    static FONTS: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    let mut text = bytes;
    if text.starts_with(&[0x1f, 0x8b]) {
        let mut out = vec![];
        flate2::read::GzDecoder::new(&text[..]).take(MOST / 4).read_to_end(&mut out).ok()?;
        text = out;
    }
    let image_href = usvg::ImageHrefResolver {
        resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
        resolve_string: Box::new(|_, _, _| None),
    };
    let resolvers = usvg::Resolvers { image_href, font: FONTS.get_or_init(usvg::FontdbResolver::system) };
    let tree = usvg::Tree::from_data(&text, &usvg::Options { max_depth: 256, ..Default::default() }, &resolvers).ok()?;
    let natural = vec2(tree.size().width(), tree.size().height());
    let original = (natural * (VECTOR / natural.max_elem())).round().max(Vec2::splat(1.0));
    let size = (original * (max_side as f32 / VECTOR).min(1.0)).round().max(Vec2::splat(1.0));
    let mut out = tiny_skia::Pixmap::new(size.x as u32, size.y as u32)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(size.x / natural.x, size.y / natural.y), &mut out.as_mut());
    Some(Raw { size: [out.width(), out.height()], format: GUID_WICPixelFormat32bppPRGBA, bytes: out.take(), icc: None, original })
}

fn pdf(bytes: &[u8], max_side: u32) -> Result<Raw> {
    if !bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-") {
        return Err(E_FAIL.into());
    }
    unsafe {
        let stream = |bytes: Option<&[u8]>| -> Result<(IStream, IRandomAccessStream)> {
            let stream = SHCreateMemStream(bytes).ok_or(Error::from(E_OUTOFMEMORY))?;
            let random = CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT)?;
            Ok((stream, random))
        };
        let page = PdfDocument::LoadFromStreamAsync(&stream(Some(bytes))?.1)?.join()?.GetPage(0)?;
        let natural = page.Size()?;
        let natural = vec2(natural.Width.max(1.0), natural.Height.max(1.0));
        let original = (natural * (VECTOR / natural.max_elem())).round().max(Vec2::splat(1.0));
        let size = (original * (max_side as f32 / VECTOR).min(1.0)).round().max(Vec2::splat(1.0));
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(size.x as u32)?;
        options.SetDestinationHeight(size.y as u32)?;
        let (out, target) = stream(None)?;
        page.RenderWithOptionsToStreamAsync(&target, &options)?.join()?;
        out.Seek(0, STREAM_SEEK_SET, None)?;
        let image = Decoder::new()?.read_stream(&out, u32::MAX)?;
        let bytes = image.pixels.iter().flat_map(|p| p.to_array()).collect();
        Ok(Raw { size: image.size.map(|v| v as u32), format: GUID_WICPixelFormat32bppPRGBA, bytes, icc: None, original })
    }
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(head)
    }

    fn be(&mut self, n: usize) -> Option<usize> {
        Some(self.take(n)?.iter().fold(0, |all, &b| all << 8 | b as usize))
    }

    fn le16(&mut self) -> Option<usize> {
        let b = self.take(2)?;
        Some(b[0] as usize | (b[1] as usize) << 8)
    }
}

fn unpack(mut packed: &[u8], out: &mut Vec<u8>, row: usize) -> Option<()> {
    let end = out.len() + row;
    while out.len() < end {
        let (&head, rest) = packed.split_first()?;
        match head as i8 {
            n @ 0.. => {
                let (run, rest) = rest.split_at_checked(n as usize + 1)?;
                out.extend(run);
                packed = rest;
            }
            -128 => packed = rest,
            n => {
                let (&value, rest) = rest.split_first()?;
                out.resize(out.len() + (1 - n as isize) as usize, value);
                packed = rest;
            }
        }
    }
    (out.len() == end).then_some(())
}

fn psd(bytes: &[u8]) -> Option<Raw> {
    let mut b = Bytes(bytes);
    if b.take(4)? != b"8BPS" {
        return None;
    }
    let long = match b.be(2)? { 1 => 4, 2 => 8, _ => return None };
    b.take(6)?;
    let (channels, h, w, depth, mode) = (b.be(2)?, b.be(4)?, b.be(4)?, b.be(2)?, b.be(2)?);
    let len = b.be(4)?;
    let palette = b.take(len)?;
    let len = b.be(4)?;
    let mut about = Bytes(b.take(len)?);
    let len = b.be(long)?;
    let mut layers = Bytes(b.take(len)?);
    let (colors, cmyk) = match mode { 0 | 1 | 2 | 8 => (1, false), 3 => (3, false), 4 => (4, true), _ => return None };
    if w == 0 || h == 0 || w.checked_mul(h)? > PIXELS || channels < colors || channels > 56 || !matches!(depth, 1 | 8 | 16 | 32) || (depth == 1) != (mode == 0) || mode == 2 && palette.len() < 768 {
        return None;
    }
    let mut icc = None;
    while let Some(b"8BIM") = about.take(4) {
        let id = about.be(2)?;
        let name = about.be(1)?;
        about.take(name | 1)?;
        let len = about.be(4)?;
        let data = about.take(len)?;
        about.take((len & 1).min(about.0.len()))?;
        match id {
            1039 => icc = Some(data.to_vec()),
            1057 if data.get(4) == Some(&0) => return None,
            _ => {}
        }
    }
    let clear = layers.be(long).is_some_and(|n| n > 0) && layers.be(2).is_some_and(|n| n as u16 as i16 <= -1) && channels > colors && !cmyk;
    let used = colors + clear as usize;
    let row = (w * depth).div_ceil(8);
    let mut data = vec![];
    match b.be(2)? {
        0 => data = b.take(row.checked_mul(h)?.checked_mul(used)?)?.to_vec(),
        1 => {
            let mut sizes = Bytes(b.take(channels * h * long / 2)?);
            data.try_reserve(row * h * used).ok()?;
            for _ in 0..used * h {
                let packed = b.take(sizes.be(long / 2)?)?;
                unpack(packed, &mut data, row)?;
            }
        }
        _ => return None,
    }
    let part = row * h;
    let value = |c: usize, x: usize, y: usize| -> u8 {
        let at = c * part + y * row;
        match depth {
            1 => if data[at + x / 8] >> (7 - x % 8) & 1 == 1 { 0 } else { 255 },
            8 => data[at + x],
            16 => data[at + x * 2],
            _ => {
                let v = f32::from_be_bytes(data[at + x * 4..][..4].try_into().unwrap()).clamp(0.0, 1.0);
                let v = if c >= colors { v } else if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
                (v * 255.0).round() as u8
            }
        }
    };
    let mut out = Vec::new();
    out.try_reserve(w * h * 4).ok()?;
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
        if cmyk {
            out.extend([0, 1, 2, 3].map(|c| 255 - value(c, x, y)));
            continue;
        }
        let first = value(0, x, y);
        let mut rgb = match mode {
            2 => [0, 256, 512].map(|c| palette[c + first as usize]),
            3 => [first, value(1, x, y), value(2, x, y)],
            _ => [first; 3],
        };
        let a = if clear { value(colors, x, y) } else { 255 };
        if a < 255 {
            rgb = rgb.map(|v| if a == 0 { 0 } else { (v.saturating_sub(255 - a) as u32 * 255 / a as u32).min(255) as u8 });
        }
        out.extend([rgb[2], rgb[1], rgb[0], a]);
    }
    let format = if cmyk { GUID_WICPixelFormat32bppCMYK } else { GUID_WICPixelFormat32bppBGRA };
    let icc = icc.filter(|i| depth != 32 && i.get(16..20) == Some(if cmyk { b"CMYK" } else { b"RGB " }));
    Some(Raw { size: [w as u32, h as u32], format, bytes: out, icc, original: vec2(w as f32, h as f32) })
}

fn tga(bytes: &[u8]) -> Option<Raw> {
    let mut b = Bytes(bytes);
    let (id, mapped, kind) = (b.be(1)?, b.be(1)?, b.be(1)?);
    let (first, count, entry) = (b.le16()?, b.le16()?, b.be(1)?);
    b.take(4)?;
    let (w, h, bits, about) = (b.le16()?, b.le16()?, b.be(1)?, b.be(1)?);
    b.take(id)?;
    let table = b.take(if mapped == 1 { count * entry.div_ceil(8) } else { 0 })?;
    let plain = kind & 7;
    let fits = match plain { 1 => mapped == 1 && matches!(bits, 8 | 16) && matches!(entry, 15 | 16 | 24 | 32), 2 => matches!(bits, 15 | 16 | 24 | 32), 3 => matches!(bits, 8 | 16), _ => false };
    if !fits || !matches!(kind, 1..=3 | 9..=11) || w == 0 || h == 0 || w * h > PIXELS {
        return None;
    }
    let color = |p: &[u8], bits: usize| -> [u8; 4] {
        match bits {
            15 | 16 => {
                let v = p[0] as u32 | (p[1] as u32) << 8;
                let five = |v: u32| ((v & 31) * 255 / 31) as u8;
                [five(v), five(v >> 5), five(v >> 10), 255]
            }
            24 => [p[0], p[1], p[2], 255],
            _ => [p[0], p[1], p[2], p[3]],
        }
    };
    let step = bits.div_ceil(8);
    let pixel = |p: &[u8]| -> Option<[u8; 4]> {
        Some(match plain {
            1 => {
                let at = p.iter().rev().fold(0, |all, &b| all << 8 | b as usize).checked_sub(first)?;
                let size = entry.div_ceil(8);
                color(table.get(at * size..(at + 1) * size)?, entry)
            }
            2 => color(p, bits),
            _ => [p[0], p[0], p[0], if bits == 16 { p[1] } else { 255 }],
        })
    };
    let mut line = Vec::new();
    line.try_reserve(w * h).ok()?;
    while line.len() < w * h {
        if kind < 8 {
            line.push(pixel(b.take(step)?)?);
            continue;
        }
        let head = b.be(1)?;
        let run = ((head & 127) + 1).min(w * h - line.len());
        if head & 128 != 0 {
            let one = pixel(b.take(step)?)?;
            line.resize(line.len() + run, one);
        } else {
            for _ in 0..run {
                line.push(pixel(b.take(step)?)?);
            }
        }
    }
    let solid = line.iter().all(|p| p[3] == 0);
    let mut out = Vec::with_capacity(w * h * 4);
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
        let y = if about & 32 != 0 { y } else { h - 1 - y };
        let x = if about & 16 != 0 { w - 1 - x } else { x };
        let [b, g, r, a] = line[y * w + x];
        out.extend([b, g, r, if solid { 255 } else { a }]);
    }
    Some(Raw { size: [w as u32, h as u32], format: GUID_WICPixelFormat32bppBGRA, bytes: out, icc: None, original: vec2(w as f32, h as f32) })
}

pub struct Motion {
    pub key: (PathBuf, TextureId),
    frames: mpsc::Receiver<(ColorImage, f64)>,
    texture: Option<TextureHandle>,
    due: f64,
}

impl Motion {
    pub fn new(key: (PathBuf, TextureId), screen: Option<Arc<Vec<u8>>>, ctx: &Context) -> Self {
        let (tx, frames) = mpsc::sync_channel(2);
        let (path, ctx) = (key.0.clone(), ctx.clone());
        thread::spawn(move || {
            let most = ctx.input(|i| i.max_texture_side) as u32;
            let _ = play(&path, screen, most, |frame, delay| {
                let sent = tx.send((frame, delay)).is_ok();
                ctx.request_repaint();
                sent
            });
        });
        Self { key, frames, texture: None, due: 0.0 }
    }

    pub fn show(&mut self, ctx: &Context) -> Option<TextureHandle> {
        let now = ctx.input(|i| i.time);
        if now >= self.due {
            if let Ok((frame, delay)) = self.frames.try_recv() {
                self.due = if now - self.due > 0.1 { now } else { self.due } + delay;
                match &mut self.texture {
                    Some(texture) => texture.set(frame, TextureOptions::LINEAR),
                    None => self.texture = Some(ctx.load_texture("motion", frame, TextureOptions::LINEAR)),
                }
            }
        }
        if self.due > now {
            ctx.request_repaint_after_secs((self.due - now) as f32);
        }
        self.texture.clone()
    }
}

fn play(path: &Path, screen: Option<Arc<Vec<u8>>>, most: u32, mut send: impl FnMut(ColorImage, f64) -> bool) -> Result<()> {
    if std::fs::metadata(path)?.len() > MOST {
        return Ok(());
    }
    let bytes = std::fs::read(path)?;
    let mut decoder = Decoder::new()?;
    decoder.set_screen(screen.as_ref().map(|s| s.as_slice()));
    unsafe {
        let stream = SHCreateMemStream(Some(&bytes)).ok_or(Error::from(E_OUTOFMEMORY))?;
        let file = decoder.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        let (count, gif) = (file.GetFrameCount()?, file.GetContainerFormat()? == GUID_ContainerFormatGif);
        let (mut w, mut h) = (0, 0);
        file.GetFrame(0)?.GetSize(&mut w, &mut h)?;
        if gif {
            let reader = file.GetMetadataQueryReader()?;
            w = number(&reader, "/logscrdesc/Width").unwrap_or(w).max(1);
            h = number(&reader, "/logscrdesc/Height").unwrap_or(h).max(1);
        }
        if count < 2 || w.max(h) > most || (w * h) as usize > PIXELS / 8 {
            return Ok(());
        }
        let size = [w as usize, h as usize];
        let mut canvas = ColorImage::filled(size, Color32::TRANSPARENT);
        loop {
            canvas.pixels.fill(Color32::TRANSPARENT);
            for i in 0..count {
                let frame = file.GetFrame(i)?;
                let about = frame.GetMetadataQueryReader()?;
                let part = decoder.managed(&frame.cast()?, None)?;
                if !gif {
                    let delay = number(&about, "/ANMF/FrameDuration").unwrap_or(100);
                    if !send(part, pace(delay)) {
                        return Ok(());
                    }
                    continue;
                }
                let get = |name| number(&about, name).unwrap_or(0) as usize;
                let (left, top) = (get("/imgdesc/Left"), get("/imgdesc/Top"));
                let after = get("/grctlext/Disposal");
                let before = (after == 3).then(|| canvas.clone());
                let across = part.size[0].min(size[0].saturating_sub(left));
                let rows = (0..part.size[1].min(size[1].saturating_sub(top))).map(|y| ((top + y) * size[0] + left, y * part.size[0]));
                for (to, from) in rows.clone() {
                    for x in 0..across {
                        let new = part.pixels[from + x];
                        if new.a() > 0 {
                            canvas.pixels[to + x] = new;
                        }
                    }
                }
                if !send(canvas.clone(), pace(get("/grctlext/Delay") as u32 * 10)) {
                    return Ok(());
                }
                match before {
                    Some(old) => canvas = old,
                    None if after == 2 => rows.for_each(|(to, _)| canvas.pixels[to..to + across].fill(Color32::TRANSPARENT)),
                    None => {}
                }
            }
        }
    }
}

fn pace(milliseconds: u32) -> f64 {
    if milliseconds <= 10 { 0.1 } else { milliseconds as f64 / 1000.0 }
}

pub fn moves(path: &Path) -> bool {
    is(path, &["gif", "webp"]) && !files::in_cloud(path)
}

pub unsafe fn number(reader: &IWICMetadataQueryReader, name: &str) -> Option<u32> {
    let (name, mut value) = (HSTRING::from(name), PROPVARIANT::default());
    reader.GetMetadataByName(PCWSTR(name.as_ptr()), &mut value).ok()?;
    u32::try_from(&value).ok()
}

pub fn icon(path: &Path) -> Option<Vec<u8>> {
    if !is(path, &["ico"]) || std::fs::metadata(path).ok()?.len() > MOST {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let entries = bytes.get(6..)?.chunks_exact(16).take(*bytes.get(4)? as usize);
    let number = |e: &[u8]| u32::from_le_bytes(e.try_into().unwrap()) as usize;
    let inside = entries.filter_map(|e| bytes.get(number(&e[12..16])..)?.get(..number(&e[8..12])));
    inside.filter(|p| p.starts_with(b"\x89PNG") && p.len() > 24).max_by_key(|p| u32::from_be_bytes(p[16..20].try_into().unwrap())).map(<[u8]>::to_vec)
}

pub unsafe fn main_frame(decoder: &IWICBitmapDecoder) -> Result<IWICBitmapFrameDecode> {
    let first = decoder.GetFrame(0)?;
    if decoder.GetContainerFormat()? != GUID_ContainerFormatIco {
        return Ok(first);
    }
    let area = |frame: &IWICBitmapFrameDecode| {
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).map_or(0, |_| w * h)
    };
    let all = (0..decoder.GetFrameCount()?).filter_map(|i| decoder.GetFrame(i).ok());
    Ok(all.max_by_key(area).unwrap_or(first))
}

pub unsafe fn bitmap(wic: &IWICImagingFactory, raw: &Raw) -> Result<(IWICBitmapSource, Option<IWICColorContext>)> {
    let [w, h] = raw.size;
    let bitmap = wic.CreateBitmapFromMemory(w, h, &raw.format, w * 4, &raw.bytes)?;
    let profile = raw.icc.as_ref().filter(|i| !image::is_srgb(i)).and_then(|icc| {
        let context = wic.CreateColorContext().ok()?;
        context.InitializeFromMemory(icc).ok().map(|_| context)
    });
    Ok((bitmap.cast()?, profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("viewer-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn data(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)
    }

    fn near(a: Color32, b: [u8; 4]) -> bool {
        a.to_array().iter().zip(b).all(|(&a, b)| a.abs_diff(b) < 6)
    }

    fn photoshop(mode: u16, depth: u16, planes: &[Vec<u8>], packed: bool, clear: bool, merged: bool) -> Vec<u8> {
        let mut out = b"8BPS\0\x01\0\0\0\0\0\0".to_vec();
        out.extend((planes.len() as u16).to_be_bytes());
        out.extend([0, 0, 0, 2, 0, 0, 0, 3]);
        out.extend(depth.to_be_bytes());
        out.extend(mode.to_be_bytes());
        let palette: Vec<u8> = if mode == 2 { (0..768).map(|i| if i / 256 == 1 { (i % 256) as u8 } else { 0 }).collect() } else { vec![] };
        out.extend((palette.len() as u32).to_be_bytes());
        out.extend(palette);
        let mut about = b"8BIM\x04\x21\0\0\0\0\0\x05\0\0\0\x01".to_vec();
        about.extend([merged as u8, 0]);
        out.extend((about.len() as u32).to_be_bytes());
        out.extend(about);
        let layers: &[u8] = if clear { &[0, 0, 0, 2, 0xff, 0xff] } else { &[] };
        out.extend((layers.len() as u32).to_be_bytes());
        out.extend(layers);
        out.extend([0, packed as u8]);
        if packed {
            let rows = || planes.iter().flat_map(|p| p.chunks(p.len() / 2));
            rows().for_each(|r| out.extend((r.len() as u16 + 1).to_be_bytes()));
            rows().for_each(|r| { out.push(r.len() as u8 - 1); out.extend(r) });
        } else {
            planes.iter().for_each(|p| out.extend(p));
        }
        out
    }

    #[test]
    fn photoshop_pictures() {
        let dir = folder("psd");
        let path = dir.join("1.psd");
        let flat = |v: u8| vec![v; 6];
        let float = |v: f32| v.to_be_bytes().repeat(6);
        for (name, bytes, want) in [
            ("rgb", photoshop(3, 8, &[flat(200), flat(100), flat(50)], false, false, true), [200, 100, 50, 255]),
            ("сжатый", photoshop(3, 8, &[flat(200), flat(100), flat(50)], true, false, true), [200, 100, 50, 255]),
            ("16 бит", photoshop(3, 16, &[[200, 9].repeat(6), [100, 9].repeat(6), [50, 9].repeat(6)], true, false, true), [200, 100, 50, 255]),
            ("32 бита", photoshop(3, 32, &[float(1.0), float(0.2140), float(0.0)], false, false, true), [255, 128, 0, 255]),
            ("серый", photoshop(1, 8, &[flat(77)], false, false, true), [77, 77, 77, 255]),
            ("палитра", photoshop(2, 8, &[flat(90)], false, false, true), [0, 90, 0, 255]),
            ("чёрно-белый", photoshop(0, 1, &[vec![0b0101_1111, 0b0101_1111]], false, false, true), [255, 255, 255, 255]),
            ("прозрачный", photoshop(3, 8, &[flat(255), flat(127), flat(127), flat(128)], false, true, true), [128, 0, 0, 128]),
            ("лишний канал", photoshop(3, 8, &[flat(200), flat(100), flat(50), flat(0)], false, false, true), [200, 100, 50, 255]),
            ("cmyk", photoshop(4, 8, &[flat(255), flat(255), flat(255), flat(0)], false, false, true), [0, 0, 0, 255]),
        ] {
            std::fs::write(&path, &bytes).unwrap();
            let image = Decoder::new().unwrap().load(&path, 4096).unwrap();
            assert_eq!(image.size, [3, 2], "{name}");
            let far = if name == "cmyk" { image.pixels[0].r() < 60 } else { near(image.pixels[0], want) };
            assert!(far, "{name}: {:?}", image.pixels[0]);
            for cut in 0..bytes.len() {
                psd(&bytes[..cut]);
                let mut bad = bytes.clone();
                bad[cut] ^= 0xff;
                psd(&bad);
            }
        }
        assert!(psd(&photoshop(3, 8, &[flat(9), flat(9), flat(9)], false, false, false)).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tga_pictures() {
        let head = |kind: u8, bits: u8, about: u8| [&[0, (kind & 7 == 1) as u8, kind, 0, 0, if kind & 7 == 1 { 2 } else { 0 }, 0, 24, 0, 0, 0, 0, 2, 0, 2, 0, bits, about][..], if kind & 7 == 1 { &[1, 2, 3, 40, 50, 60] } else { &[] }].concat();
        let px = |raw: &Raw, i: usize| raw.bytes[i * 4..][..4].to_vec();
        let files = [
            [head(2, 24, 0), vec![1, 1, 1, 2, 2, 2, 9, 8, 7, 4, 4, 4]].concat(),
            [head(2, 24, 32), vec![9, 8, 7, 2, 2, 2, 1, 1, 1, 4, 4, 4]].concat(),
            [head(10, 24, 48), vec![0x81, 9, 8, 7, 0x01, 1, 1, 1, 4, 4, 4]].concat(),
            [head(2, 32, 32), [9, 8, 7, 0].repeat(4)].concat(),
        ];
        for file in &files {
            let raw = tga(file).unwrap();
            assert_eq!((raw.size, px(&raw, 0)), ([2, 2], vec![9, 8, 7, 255]));
            for cut in 0..file.len() {
                assert!(tga(&file[..cut]).is_none());
                let mut bad = file.clone();
                bad[cut] ^= 0xff;
                tga(&bad);
            }
        }
        assert_eq!(px(&tga(&[head(1, 8, 32), vec![1, 0, 0, 0]].concat()).unwrap(), 0), [40, 50, 60, 255]);
        assert_eq!(px(&tga(&[head(3, 8, 32), vec![33, 0, 0, 0]].concat()).unwrap(), 0), [33, 33, 33, 255]);
        assert_eq!(px(&tga(&[head(2, 16, 32), vec![0, 0x7c, 0, 0, 0, 0, 0, 0]].concat()).unwrap(), 0), [0, 0, 255, 255]);
    }

    #[test]
    fn vector_pictures() {
        let dir = folder("svg");
        let decoder = Decoder::new().unwrap();
        let secret = dir.join("secret.png");
        std::fs::write(&secret, image::encode(&ColorImage::filled([8, 8], Color32::RED), false, Path::new("")).unwrap()).unwrap();
        let load = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            decoder.load(&path, 256)
        };
        let half = br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="10" height="10" fill="#00f"/></svg>"##;
        let image = load("a.svg", half).unwrap();
        assert_eq!((image.size, image.source_size), ([256, 128], vec2(4096.0, 2048.0)));
        assert!(near(image[(20, 20)], [0, 0, 255, 255]) && near(image[(200, 20)], [0; 4]));
        let mut zip = flate2::write::GzEncoder::new(vec![], Default::default());
        std::io::Write::write_all(&mut zip, half).unwrap();
        assert_eq!(load("a.svgz", &zip.finish().unwrap()).unwrap().pixels, image.pixels);

        let text = load("t.svg", br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="40"><text x="5" y="30" font-family="Arial" font-size="30">Mg</text></svg>"##).unwrap();
        assert!(text.pixels.iter().filter(|p| p.a() > 200).count() > 500);

        let outside = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image width="8" height="8" xlink:href="{}"/><image width="8" height="8" href="secret.png"/></svg>"#, secret.display());
        assert!(load("o.svg", outside.as_bytes()).unwrap().pixels.iter().all(|p| p.a() == 0));
        let jpeg = image::encode(&ColorImage::filled([8, 8], Color32::RED), true, Path::new("")).unwrap();
        let line: String = jpeg.iter().map(|b| format!("%{b:02x}")).collect();
        let inside = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image width="8" height="8" href="data:image/jpeg,{line}"/></svg>"#);
        assert!(near(load("j.svg", inside.as_bytes()).unwrap()[(128, 128)], [254, 0, 0, 255]));

        let deep = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">{}{}</svg>"#, "<g>".repeat(50_000), "</g>".repeat(50_000));
        assert!(load("d.svg", deep.as_bytes()).is_err());
        let level = |n: usize| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">{}<rect width="8" height="8"/>{}</svg>"#, r#"<g opacity=".99">"#.repeat(n), "</g>".repeat(n));
        assert!(load("l.svg", level(240).as_bytes()).is_ok());
        let bomb = br#"<!DOCTYPE s [<!ENTITY a "aaaaaaaaaaaaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;"><!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;"><!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;"><!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;"><!ENTITY f "&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;"><!ENTITY g "&f;&f;&f;&f;&f;&f;&f;&f;&f;&f;">]><svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><text>&g;</text></svg>"#;
        let _ = load("b.svg", bomb);
        assert!(load("x.svg", b"<svg").is_err() && load("e.svg", b"").is_err());

        let mut dark = ColorImage::new([2, 1], vec![Color32::BLACK, Color32::TRANSPARENT]);
        sheet(&mut dark);
        assert_eq!(dark.pixels, [Color32::BLACK, Color32::WHITE]);
        let mut light = ColorImage::new([2, 1], vec![Color32::WHITE, Color32::TRANSPARENT]);
        sheet(&mut light);
        assert_eq!(light.pixels[1], Color32::TRANSPARENT);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn illustrator_and_icons() {
        let decoder = Decoder::new().unwrap();
        let page = decoder.load(&data("page.ai"), 1024).unwrap();
        assert_eq!((page.size, page.source_size), ([1024, 512], vec2(4096.0, 2048.0)));
        assert!(near(page[(500, 250)], [0, 128, 0, 255]), "{:?}", page[(500, 250)]);
        assert_eq!(decoder.load(&data("icon.ico"), 1024).unwrap().size, [256, 256]);
        assert_eq!(decoder.load(&data("rgb.ico"), 1024).unwrap().size, [256, 256]);
        assert_eq!(decoder.size(&data("icon.ico")).unwrap(), [256, 256]);
        let dir = folder("ai");
        std::fs::write(dir.join("old.ai"), "%!PS-Adobe-3.0").unwrap();
        std::fs::write(dir.join("bad.ai"), "%PDF-1.4 oops").unwrap();
        assert!(decoder.load(&dir.join("old.ai"), 64).is_err() && decoder.load(&dir.join("bad.ai"), 64).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pictures_move() {
        for name in ["moving.gif", "moving.webp"] {
            let mut seen = vec![];
            play(&data(name), None, 4096, |frame, delay| {
                seen.push((frame.size, [10, 30, 50].map(|x| frame[(x, 20)]), delay));
                seen.len() < 4
            }).unwrap();
            let off = Color32::TRANSPARENT;
            let want = [([Color32::RED, off, off], 0.05), ([off, Color32::GREEN, off], 0.12), ([off, off, Color32::BLUE], 0.2), ([Color32::RED, off, off], 0.05)];
            for (got, (colors, delay)) in seen.iter().zip(want) {
                assert_eq!((got.0, got.1, got.2), ([60, 40], colors, delay), "{name}");
            }
            assert_eq!(seen.len(), 4, "{name}");
        }
        let mut still = 0;
        play(&data("dated.webp"), None, 4096, |_, _| { still += 1; false }).unwrap();
        assert_eq!(still, 0);
        assert!(keeps_original(&data("moving.webp")) && !keeps_original(&data("dated.webp")) && !keeps_original(&data("plain.jpg")) && keeps_original(Path::new("a.PEF")));
    }
}
