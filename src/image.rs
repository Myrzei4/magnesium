use crate::lang::{tr, tf};
use eframe::egui::{vec2, ColorImage};
use crate::{formats, library::{Date, Inside}};
use std::path::Path;
use windows::{
    core::{w, Interface, Result, BSTR, GUID, HSTRING, PCSTR, PCWSTR, PSTR, PWSTR},
    Win32::{
        Foundation::{COLORREF, FILETIME, GENERIC_READ, HWND, RECT, SIZE, SYSTEMTIME},
        Graphics::{Gdi::*, Imaging::*},
        Storage::EnhancedStorage::{PKEY_Media_DateEncoded, PKEY_Media_Duration, PKEY_Video_FrameHeight, PKEY_Video_FrameWidth},
        System::{
            Com::{
                StructuredStorage::{InitPropVariantFromStringVector, PROPBAG2, PROPVARIANT},
                *,
            },
            Variant::{VT_LPSTR, VT_UI8, VT_VECTOR},
            Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
        },
        UI::{ColorSystem::GetICMProfileW, Shell::*},
    },
};

pub struct Decoder {
    pub wic: IWICImagingFactory,
    screen: Option<IWICColorContext>,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let wic = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Self { wic, screen: None })
        }
    }

    pub fn set_screen(&mut self, icc: Option<&[u8]>) {
        self.screen = icc.and_then(|icc| unsafe {
            let context = self.wic.CreateColorContext().ok()?;
            context.InitializeFromMemory(icc).ok()?;
            Some(context)
        });
    }

    pub fn thumbnail(&self, path: &Path, side: u32) -> Result<ColorImage> {
        let small = || {
            let bytes = crate::ora::Zip::open(path).and_then(|mut z| z.read("Thumbnails/thumbnail.png")).map_err(broken)?;
            self.read(&bytes, side)
        };
        if formats::own(path) && !crate::files::in_cloud(path) {
            return self.load(path, side);
        }
        self.shell_thumbnail(path, side).or_else(|e| if crate::files::in_cloud(path) { Err(e) } else if crate::ora::is_ora(path) { small().or_else(|_| self.load(path, side)) } else { self.load(path, side) })
    }

    pub fn size(&self, path: &Path) -> Result<[u32; 2]> {
        if formats::own(path) {
            let size = self.load(path, 64)?.source_size;
            return Ok([size.x as u32, size.y as u32]);
        }
        let (mut w, mut h) = (0, 0);
        unsafe {
            let file = self.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
            formats::main_frame(&file)?.GetSize(&mut w, &mut h)?;
        }
        Ok([w, h])
    }

    fn shell_thumbnail(&self, path: &Path, side: u32) -> Result<ColorImage> {
        unsafe {
            let item: IShellItemImageFactory =
                SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            let size = SIZE { cx: side as i32, cy: side as i32 };
            let bitmap = item.GetImage(size, SIIGBF_THUMBNAILONLY)?;
            let source =
                self.wic.CreateBitmapFromHBITMAP(bitmap, HPALETTE::default(), WICBitmapUsePremultipliedAlpha);
            let _ = DeleteObject(bitmap.into());
            self.managed(&source?.cast()?, None)
        }
    }

    fn taken(&self, path: &Path) -> Option<String> {
        if crate::ora::is_ora(path) {
            let source = path.with_file_name(Path::new(&crate::ora::open(path).ok()?.1.source?).file_name()?);
            return if crate::ora::is_ora(&source) || crate::files::in_cloud(&source) { None } else { self.taken(&source) };
        }
        unsafe {
            let decoder = self.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
            let reader = decoder.GetFrame(0).ok()?.GetMetadataQueryReader().ok()?;
            let places = [
                w!("/app1/ifd/exif/{ushort=36867}"),
                w!("/ifd/exif/{ushort=36867}"),
                w!("/app1/ifd/exif/{ushort=36868}"),
                w!("/ifd/exif/{ushort=36868}"),
            ];
            places.into_iter().find_map(|place| {
                let mut value = PROPVARIANT::default();
                reader.GetMetadataByName(place, &mut value).ok()?;
                exif_date(&BSTR::try_from(&value).ok()?.to_string())
            })
        }
    }

    pub fn load(&self, path: &Path, max_side: u32) -> Result<ColorImage> {
        if crate::ora::is_ora(path) {
            let bytes = crate::ora::Zip::open(path).and_then(|mut z| z.read("mergedimage.png")).map_err(broken)?;
            return self.read(&bytes, max_side);
        }
        if formats::own(path) {
            let raw = formats::read(path, max_side)?;
            unsafe {
                let (source, profile) = formats::bitmap(&self.wic, &raw)?;
                let mut image = self.finish(source, profile, WICBitmapTransformRotate0, max_side)?;
                image.source_size = raw.original;
                return Ok(image);
            }
        }
        let whole = self.decode(max_side, |wic| unsafe {
            wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
        });
        whole.or_else(|e| self.read(&formats::icon(path).ok_or(e)?, max_side))
    }

    pub fn read(&self, bytes: &[u8], max_side: u32) -> Result<ColorImage> {
        let stream = unsafe { SHCreateMemStream(Some(bytes)) }.ok_or(windows::Win32::Foundation::E_OUTOFMEMORY)?;
        self.read_stream(&stream, max_side)
    }

    pub fn read_stream(&self, stream: &IStream, max_side: u32) -> Result<ColorImage> {
        self.decode(max_side, |wic| unsafe { wic.CreateDecoderFromStream(stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand) })
    }

    fn decode(&self, max_side: u32, open: impl Fn(&IWICImagingFactory) -> Result<IWICBitmapDecoder>) -> Result<ColorImage> {
        unsafe {
            let frame = formats::main_frame(&open(&self.wic)?)?;
            self.finish(frame.cast()?, self.profile(&frame), orientation(&frame), max_side)
        }
    }

    unsafe fn finish(&self, mut source: IWICBitmapSource, profile: Option<IWICColorContext>, transform: WICBitmapTransformOptions, max_side: u32) -> Result<ColorImage> {
        {
            let (mut w, mut h) = (0, 0);
            source.GetSize(&mut w, &mut h)?;
            let sideways = transform.0 & WICBitmapTransformRotate90.0 != 0;
            let original = if sideways { vec2(h as f32, w as f32) } else { vec2(w as f32, h as f32) };
            if w.max(h) > max_side {
                let k = max_side as f64 / w.max(h) as f64;
                let fit = |v: u32| ((v as f64 * k).round() as u32).max(1);
                let scaler = self.wic.CreateBitmapScaler()?;
                scaler.Initialize(&source, fit(w), fit(h), WICBitmapInterpolationModeFant)?;
                source = scaler.cast()?;
            }
            if transform != WICBitmapTransformRotate0 {
                let cached = self.wic.CreateBitmapFromSource(&source, WICBitmapCacheOnLoad)?;
                let rotator = self.wic.CreateBitmapFlipRotator()?;
                rotator.Initialize(&cached, transform)?;
                source = rotator.cast()?;
            }
            let mut image = self.managed(&source, profile)?;
            image.source_size = original;
            Ok(image)
        }
    }

    unsafe fn profile(&self, frame: &IWICBitmapFrameDecode) -> Option<IWICColorContext> {
        let mut count = 0;
        let _ = frame.GetColorContexts(&mut [], &mut count);
        let mut contexts = (0..count).map(|_| self.wic.CreateColorContext().ok()).collect::<Vec<_>>();
        frame.GetColorContexts(&mut contexts, &mut count).ok()?;
        let contexts: Vec<_> = contexts.into_iter().flatten().collect();
        if let Some(icc) = contexts.iter().find(|c| c.GetType() == Ok(WICColorContextProfile)) {
            let mut len = 0;
            let _ = icc.GetProfileBytes(&mut [], &mut len);
            let mut bytes = vec![0; len as usize];
            icc.GetProfileBytes(&mut bytes, &mut len).ok()?;
            return (!is_srgb(&bytes)).then(|| icc.clone());
        }
        let adobe_rgb = |c: &IWICColorContext| c.GetType() == Ok(WICColorContextExifColorSpace) && c.GetExifColorSpace() == Ok(2);
        contexts.into_iter().find(adobe_rgb)
    }

    pub unsafe fn managed(&self, source: &IWICBitmapSource, profile: Option<IWICColorContext>) -> Result<ColorImage> {
        if let Some(image) = profile.and_then(|p| self.transform(source, &p).ok()) {
            return Ok(image);
        }
        let to_screen = || {
            let bgra = self.convert(source, &GUID_WICPixelFormat32bppBGRA)?;
            self.transform(&bgra.cast()?, &self.srgb()?)
        };
        match self.screen.is_some().then(to_screen) {
            Some(Ok(image)) => Ok(image),
            _ => self.pixels(source),
        }
    }

    unsafe fn srgb(&self) -> Result<IWICColorContext> {
        let srgb = self.wic.CreateColorContext()?;
        srgb.InitializeFromExifColorSpace(1)?;
        Ok(srgb)
    }

    unsafe fn transform(&self, source: &IWICBitmapSource, profile: &IWICColorContext) -> Result<ColorImage> {
        let screen = match &self.screen {
            Some(screen) => screen.clone(),
            None => self.srgb()?,
        };
        let transform = self.wic.CreateColorTransformer()?;
        transform.Initialize(source, profile, &screen, &GUID_WICPixelFormat32bppBGRA)?;
        self.pixels(&transform.cast()?)
    }

    unsafe fn convert(&self, source: &IWICBitmapSource, format: &GUID) -> Result<IWICFormatConverter> {
        let converter = self.wic.CreateFormatConverter()?;
        converter.Initialize(source, format, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        Ok(converter)
    }

    unsafe fn pixels(&self, source: &IWICBitmapSource) -> Result<ColorImage> {
        let converter = self.convert(source, &GUID_WICPixelFormat32bppPRGBA)?;
        let (mut w, mut h) = (0, 0);
        converter.GetSize(&mut w, &mut h)?;
        let mut bytes = vec![0; w as usize * h as usize * 4];
        converter.CopyPixels(std::ptr::null(), w * 4, &mut bytes)?;
        Ok(ColorImage::from_rgba_premultiplied([w as usize, h as usize], &bytes))
    }
}

pub fn full(path: &Path, turns: u8, screen: Option<&[u8]>) -> Result<ColorImage> {
    let mut decoder = Decoder::new()?;
    decoder.set_screen(screen);
    Ok(turn(decoder.load(path, u32::MAX)?, turns))
}

fn broken(why: String) -> windows::core::Error {
    windows::core::Error::new(windows::Win32::Foundation::E_FAIL, why)
}

pub fn turn(photo: ColorImage, turns: u8) -> ColorImage {
    let [w, h] = photo.size;
    let (size, from): (_, &dyn Fn(usize, usize) -> usize) = match turns % 4 {
        0 => return photo,
        1 => ([h, w], &|x, y| (h - 1 - x) * w + y),
        2 => ([w, h], &|x, y| (h - 1 - y) * w + w - 1 - x),
        _ => ([h, w], &|x, y| x * w + w - 1 - y),
    };
    let pixels = (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (x, y))).map(|(x, y)| photo.pixels[from(x, y)]).collect();
    ColorImage::new(size, pixels)
}

pub fn from_screen(image: &ColorImage, icc: &[u8]) -> Result<ColorImage> {
    unsafe {
        let decoder = Decoder::new()?;
        let screen = decoder.wic.CreateColorContext()?;
        screen.InitializeFromMemory(icc)?;
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| { let [r, g, b, a] = c.to_srgba_unmultiplied(); [b, g, r, a] }).collect();
        let [w, h] = image.size.map(|v| v as u32);
        let bitmap = decoder.wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, &bytes)?;
        decoder.transform(&bitmap.cast()?, &screen)
    }
}

pub fn for_screen(image: ColorImage, icc: Option<&[u8]>) -> ColorImage {
    let Some(icc) = icc else { return image };
    let convert = || unsafe {
        let mut decoder = Decoder::new()?;
        decoder.set_screen(Some(icc));
        let bytes: Vec<u8> = image.pixels.iter().flat_map(|c| { let [r, g, b, a] = c.to_srgba_unmultiplied(); [b, g, r, a] }).collect();
        let [w, h] = image.size.map(|v| v as u32);
        let bitmap = decoder.wic.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGRA, w * 4, &bytes)?;
        decoder.managed(&bitmap.cast()?, None)
    };
    let shown: Result<ColorImage> = convert();
    shown.unwrap_or(image)
}

pub fn encode(photo: &ColorImage, jpeg: bool, source: &Path) -> Result<Vec<u8>> {
    write(photo, jpeg, source, false)
}

pub fn encode_small(photo: &ColorImage, source: &Path) -> Result<Vec<u8>> {
    write(photo, true, source, true)
}

fn write(photo: &ColorImage, jpeg: bool, source: &Path, send: bool) -> Result<Vec<u8>> {
    unsafe {
        let decoder = Decoder::new()?;
        let wic = &decoder.wic;
        let stream = SHCreateMemStream(None).ok_or(windows::Win32::Foundation::E_OUTOFMEMORY)?;
        let format = if jpeg { &GUID_ContainerFormatJpeg } else { &GUID_ContainerFormatPng };
        let encoder = wic.CreateEncoder(format, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let (frame, options) = (frame.unwrap(), options.unwrap());
        if jpeg {
            let (quality, color) = if send { (0.85_f32, WICJpegYCrCbSubsampling420) } else { (0.95, WICJpegYCrCbSubsampling444) };
            for (name, value) in [(w!("ImageQuality"), quality.into()), (w!("JpegYCrCbSubsampling"), (color.0 as u8).into())] {
                let option = PROPBAG2 { pstrName: PWSTR(name.as_ptr() as *mut u16), ..Default::default() };
                options.Write(1, &option, &value)?;
            }
        }
        frame.Initialize(&options)?;
        let [w, h] = photo.size;
        frame.SetSize(w as u32, h as u32)?;
        let mut pixel = if jpeg { GUID_WICPixelFormat24bppBGR } else { GUID_WICPixelFormat32bppBGRA };
        frame.SetPixelFormat(&mut pixel)?;
        if jpeg {
            let _ = copy_details(wic, source, &frame, !send);
            if let (Some(date), Ok(writer)) = (film(source).and_then(|f| f.date), frame.GetMetadataQueryWriter()) {
                let text = std::ffi::CString::new(date).unwrap_or_default();
                let mut value = std::mem::ManuallyDrop::new(PROPVARIANT::default());
                let inner = &mut *value.Anonymous.Anonymous;
                (inner.vt, inner.Anonymous.pszVal) = (windows::Win32::System::Variant::VT_LPSTR, windows::core::PSTR(text.as_ptr() as *mut u8));
                let _ = writer.SetMetadataByName(w!("/app1/ifd/exif/{ushort=36867}"), &*value);
            }
        }
        for rows in photo.pixels.chunks(w * 256) {
            let bytes: Vec<u8> = if jpeg {
                let white = |v: u8, a: u8| v.saturating_add(255 - a);
                rows.iter().flat_map(|c| [white(c.b(), c.a()), white(c.g(), c.a()), white(c.r(), c.a())]).collect()
            } else {
                rows.iter().flat_map(|c| { let [r, g, b, a] = c.to_srgba_unmultiplied(); [b, g, r, a] }).collect()
            };
            // Строки в WIC выровнены только по байту.
            frame.WritePixels((rows.len() / w) as u32, (bytes.len() / (rows.len() / w)) as u32, &bytes)?;
        }
        frame.Commit()?;
        encoder.Commit()?;
        let mut size = 0;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut size))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut bytes = vec![0; size as usize];
        let mut read = 0;
        stream.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut read)).ok()?;
        if read as usize != bytes.len() {
            return Err(windows::Win32::Foundation::E_FAIL.into());
        }
        Ok(bytes)
    }
}

unsafe fn copy_details(wic: &IWICImagingFactory, source: &Path, frame: &IWICBitmapFrameEncode, with_place: bool) -> Result<()> {
    let decoder = wic.CreateDecoderFromFilename(&crate::files::long(source), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
    let reader = decoder.GetFrame(0)?.GetMetadataQueryReader()?;
    let writer = frame.GetMetadataQueryWriter()?;
    if let Some(text) = caption_in(&reader).filter(|_| with_place) {
        let _ = writer.SetMetadataByName(w!("System.Title"), &PROPVARIANT::from(&text[..]));
    }
    let tags: Vec<HSTRING> = crate::tags::split(&tags_in(&reader)).iter().filter(|_| with_place).map(HSTRING::from).collect();
    if !tags.is_empty() {
        let list: Vec<PCWSTR> = tags.iter().map(|t| PCWSTR(t.as_ptr())).collect();
        let _ = InitPropVariantFromStringVector(Some(&list)).and_then(|v| writer.SetMetadataByName(w!("System.Keywords"), &v));
    }
    let main = [271, 272, 315, 33432].map(|t| ("", t));
    let exif = [33434, 33437, 34850, 34855, 36867, 36868, 37380, 37385, 37386, 41989, 42036].map(|t| ("/exif", t));
    let place = [0, 1, 2, 3, 4, 5, 6, 7, 29].map(|t| ("/gps", t));
    for (group, tag) in main.into_iter().chain(exif).chain(place.into_iter().filter(|_| with_place)) {
        for root in ["/app1/ifd", "/ifd"] {
            let mut value = PROPVARIANT::default();
            if reader.GetMetadataByName(&HSTRING::from(format!("{root}{group}/{{ushort={tag}}}")), &mut value).is_ok() {
                let _ = writer.SetMetadataByName(&HSTRING::from(format!("/app1/ifd{group}/{{ushort={tag}}}")), &value);
                break;
            }
        }
    }
    Ok(())
}

pub fn text_mask(text: &str, size: f32) -> Option<(usize, usize, Vec<u8>)> {
    unsafe {
        let dc = CreateCompatibleDC(None);
        let font = CreateFontW(-(size.round() as i32), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let old_font = SelectObject(dc, font.into());
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT::default();
        let how = DT_NOPREFIX | DT_NOCLIP;
        if !wide.is_empty() {
            DrawTextW(dc, &mut wide, &mut rect, how | DT_CALCRECT);
        }
        let (w, h) = (rect.right + (size / 4.0) as i32, rect.bottom);
        let mut out = None;
        if rect.right > 0 && h > 0 && (w as i64 * h as i64) < 200_000_000 {
            let header = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            if let Ok(bitmap) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                let old = SelectObject(dc, bitmap.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0xFF_FFFF));
                DrawTextW(dc, &mut wide, &mut rect, how);
                let _ = GdiFlush();
                let pixels = std::slice::from_raw_parts(bits as *const [u8; 4], (w * h) as usize);
                out = Some((w as usize, h as usize, pixels.iter().map(|p| p[1]).collect()));
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
            }
        }
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        out
    }
}

struct Film {
    date: Option<String>,
    size: [u32; 2],
    length: u64,
}

fn film(path: &Path) -> Option<Film> {
    if !crate::library::is_video(path) || crate::files::in_cloud(path) {
        return None;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let item: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let date = item.GetFileTime(&PKEY_Media_DateEncoded).ok().map(|t| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64);
        let side = |key| item.GetUInt32(key).unwrap_or(0);
        Some(Film {
            date: date.and_then(local_time).filter(|d| &d[..4] > "1980"),
            size: [side(&PKEY_Video_FrameWidth), side(&PKEY_Video_FrameHeight)],
            length: item.GetUInt64(&PKEY_Media_Duration).unwrap_or(0) / 10_000_000,
        })
    }
}

pub fn details(path: &Path) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let file = std::fs::metadata(path);
    if let Some(film) = film(path) {
        if film.length > 0 {
            let (h, m, s) = (film.length / 3600, film.length / 60 % 60, film.length % 60);
            out.push((tr("Длительность"), if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }));
        }
        if film.size[0] > 0 {
            out.push((tr("Размер"), format!("{} × {}", film.size[0], film.size[1])));
        }
    }
    if !file.as_ref().is_ok_and(crate::files::cloud_only) {
        if let Ok(decoder) = Decoder::new() {
            let _ = unsafe { decoder.shot(path, &mut out) };
        }
    }
    if let Ok(file) = file {
        let kind = path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
        out.push((tr("Файл"), format!("{kind}, {}", file_size(file.len()))));
    }
    out
}

pub fn place(path: &Path) -> Option<[f64; 2]> {
    if crate::files::in_cloud(path) {
        return None;
    }
    unsafe {
        let file = Decoder::new().ok()?.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let reader = file.GetFrame(0).ok()?.GetMetadataQueryReader().ok()?;
        let degrees = |tag: u32, back: &str| ["/app1/ifd/gps", "/ifd/gps"].iter().find_map(|root| {
            let (name, side) = (HSTRING::from(format!("{root}/{{ushort={tag}}}")), HSTRING::from(format!("{root}/{{ushort={}}}", tag - 1)));
            let mut value = PROPVARIANT::default();
            reader.GetMetadataByName(PCWSTR(name.as_ptr()), &mut value).ok()?;
            let inner = &value.Anonymous.Anonymous;
            let list = &inner.Anonymous.cauh;
            if inner.vt.0 != VT_UI8.0 | VT_VECTOR.0 || list.pElems.is_null() {
                return None;
            }
            let parts = std::slice::from_raw_parts(list.pElems.cast::<[u32; 2]>(), list.cElems as usize);
            let part = |i: usize| parts.get(i).filter(|p| p[1] > 0).map(|p| p[0] as f64 / p[1] as f64);
            let all = part(0)? + part(1).unwrap_or(0.0) / 60.0 + part(2).unwrap_or(0.0) / 3600.0;
            Some(if plain(&reader, PCWSTR(side.as_ptr())).first().is_some_and(|s| s.eq_ignore_ascii_case(back)) { -all } else { all })
        });
        let place = [degrees(2, "S")?, degrees(4, "W")?];
        (place[0].abs() <= 90.0 && place[1].abs() <= 180.0 && place != [0.0, 0.0]).then_some(place)
    }
}

pub fn caption(path: &Path) -> Option<String> {
    if std::fs::metadata(path).as_ref().is_ok_and(crate::files::cloud_only) {
        return None;
    }
    unsafe {
        let decoder = Decoder::new().ok()?.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        caption_in(&decoder.GetFrame(0).ok()?.GetMetadataQueryReader().ok()?)
    }
}

unsafe fn caption_in(reader: &IWICMetadataQueryReader) -> Option<String> {
    let names = [
        w!("/app13/irb/8bimiptc/iptc/{str=Caption}"), w!("/ifd/iptc/{str=Caption}"), w!("/ifd/irb/8bimiptc/iptc/{str=Caption}"),
        w!("/xmp/dc:description/x-default"), w!("/ifd/xmp/dc:description/x-default"), w!("/xmp/dc:title/x-default"), w!("/ifd/xmp/dc:title/x-default"),
    ];
    names.into_iter().find_map(|name| {
        plain(reader, name).into_iter().next()
    })
}

unsafe fn plain(reader: &IWICMetadataQueryReader, name: PCWSTR) -> Vec<String> {
    let mut value = PROPVARIANT::default();
    if reader.GetMetadataByName(name, &mut value).is_err() {
        return vec![];
    }
    let decode = |text: PSTR| {
        if text.is_null() {
            return String::new();
        }
        String::from_utf8(text.as_bytes().to_vec()).unwrap_or_else(|_| {
            let mut wide = vec![0; text.as_bytes().len() + 1];
            SHAnsiToUnicode(PCSTR(text.0), &mut wide);
            String::from_utf16_lossy(&wide)
        })
    };
    let inner = &value.Anonymous.Anonymous;
    let texts = if inner.vt == VT_LPSTR {
        vec![decode(inner.Anonymous.pszVal)]
    } else if inner.vt.0 == VT_LPSTR.0 | VT_VECTOR.0 && !inner.Anonymous.calpstr.pElems.is_null() {
        let list = &inner.Anonymous.calpstr;
        std::slice::from_raw_parts(list.pElems, list.cElems as usize).iter().map(|t| decode(*t)).collect()
    } else {
        BSTR::try_from(&value).map(|t| t.to_string()).into_iter().collect()
    };
    let clean = |t: String| t.split(|c: char| c.is_control() || c.is_whitespace()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    texts.into_iter().map(clean).filter(|t| !t.is_empty()).collect()
}

unsafe fn gear(reader: &IWICMetadataQueryReader) -> (Option<String>, Option<String>) {
    let text = |name| plain(reader, name).into_iter().next();
    let camera = match (text(w!("System.Photo.CameraManufacturer")), text(w!("System.Photo.CameraModel"))) {
        (Some(a), Some(b)) if !b.to_lowercase().starts_with(&a.to_lowercase()) => Some(format!("{a} {b}")),
        (a, b) => b.or(a),
    };
    (camera, text(w!("/app1/ifd/exif/{ushort=42036}")).or_else(|| text(w!("/ifd/exif/{ushort=42036}"))))
}

pub fn inside(decoder: Option<&Decoder>, path: &Path) -> Inside {
    if let Some(film) = film(path) {
        let date = film.date.map(|text| Date { text, taken: true }).unwrap_or_else(|| date(None, path));
        return Inside { date: Some(date), size: film.size, ..Default::default() };
    }
    let date = Some(date(decoder, path));
    let Some(decoder) = decoder.filter(|_| !crate::files::in_cloud(path)) else { return Inside { date, ..Default::default() } };
    if formats::own(path) {
        return Inside { date, size: decoder.size(path).unwrap_or_default(), ..Default::default() };
    }
    let read = || unsafe {
        let decoder = decoder.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frame = formats::main_frame(&decoder)?;
        let mut found = Inside::default();
        let [w, h] = &mut found.size;
        frame.GetSize(w, h)?;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            let (camera, lens) = gear(&reader);
            found.gear = [camera, lens].into_iter().flatten().collect::<Vec<_>>().join(" ");
            (found.tags, found.caption) = (tags_in(&reader), caption_in(&reader).unwrap_or_default());
        }
        Result::Ok(found)
    };
    Inside { date, ..read().unwrap_or_default() }
}

unsafe fn tags_in(reader: &IWICMetadataQueryReader) -> String {
    let mut all = vec![];
    for name in [w!("/app13/irb/8bimiptc/iptc/{str=Keywords}"), w!("/ifd/iptc/{str=Keywords}"), w!("/ifd/irb/8bimiptc/iptc/{str=Keywords}")] {
        all.extend(plain(reader, name));
    }
    for root in ["/xmp", "/ifd/xmp"] {
        for n in 0..1000 {
            let name = HSTRING::from(format!("{root}/dc:subject/{{ulong={n}}}"));
            let found = plain(reader, PCWSTR(name.as_ptr()));
            if found.is_empty() {
                break;
            }
            all.extend(found);
        }
    }
    crate::tags::split(&all.join(",")).join(",")
}

pub fn file_size(bytes: u64) -> String {
    match bytes as f64 / 1024.0 {
        kb if kb < 1000.0 => tf!("{} КБ", kb.ceil()),
        kb => tf!("{} МБ", number(kb / 1024.0)),
    }
}

pub fn number(x: f64) -> String {
    let x = (x * 10.0).round() / 10.0;
    if crate::lang::english() { x.to_string() } else { x.to_string().replace('.', ",") }
}

fn exposure(seconds: f64) -> String {
    if seconds < 0.3 { tf!("1/{} с", (1.0 / seconds).round()) } else { tf!("{} с", number(seconds)) }
}

impl Decoder {
    unsafe fn shot(&self, path: &Path, out: &mut Vec<(&'static str, String)>) -> Result<()> {
        if formats::vector(path) {
            out.push((tr("Размер"), tr("векторный рисунок").into()));
            return Ok(());
        }
        if formats::own(path) {
            let [w, h] = self.size(path)?;
            out.push((tr("Размер"), tf!("{} × {}, {} Мп", w, h, number(w as f64 * h as f64 / 1e6))));
            return Ok(());
        }
        let decoder = self.wic.CreateDecoderFromFilename(&crate::files::long(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?;
        let frame = formats::main_frame(&decoder)?;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            let value = |name: PCWSTR| {
                let mut value = PROPVARIANT::default();
                reader.GetMetadataByName(name, &mut value).ok().map(|_| value)
            };
            let real = |name| f64::try_from(&value(name)?).ok().filter(|x| x.is_finite() && *x > 0.0);
            let (camera, lens) = gear(&reader);
            out.extend(camera.map(|c| (tr("Камера"), c)));
            out.extend(lens.map(|l| (tr("Объектив"), l)));
            let light = [
                real(w!("System.Photo.ExposureTime")).map(exposure),
                real(w!("System.Photo.FNumber")).map(|f| format!("f/{}", number(f))),
                real(w!("System.Photo.ISOSpeed")).map(|i| format!("ISO {i}")),
            ];
            let light: Vec<_> = light.into_iter().flatten().collect();
            if !light.is_empty() {
                out.push((tr("Экспозиция"), light.join("   ")));
            }
            if let Some(focal) = real(w!("System.Photo.FocalLength")) {
                let film = real(w!("System.Photo.FocalLengthInFilm")).filter(|f| (f - focal).abs() >= 1.0);
                let film = film.map(|f| tf!(", как {} мм на плёнке", number(f))).unwrap_or_default();
                out.push((tr("Фокусное расстояние"), tf!("{} мм{}", number(focal), film)));
            }
        }
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        if orientation(&frame).0 & WICBitmapTransformRotate90.0 != 0 {
            std::mem::swap(&mut w, &mut h);
        }
        out.push((tr("Размер"), tf!("{} × {}, {} Мп", w, h, number(w as f64 * h as f64 / 1e6))));
        Ok(())
    }
}

fn exif_date(text: &str) -> Option<String> {
    let text = text.get(..19)?;
    let fits = std::iter::zip(text.bytes(), b"0000:00:00 00:00:00").all(|(c, p)| if *p == b'0' { c.is_ascii_digit() } else { c == *p });
    (fits && &text[..4] != "0000" && &text[5..7] != "00" && &text[8..10] != "00").then(|| text.to_owned())
}

pub fn date(decoder: Option<&Decoder>, path: &Path) -> Date {
    use std::os::windows::fs::MetadataExt;
    if let Some(text) = film(path).and_then(|f| f.date) {
        return Date { text, taken: true };
    }
    if let Some(text) = decoder.filter(|_| !crate::files::in_cloud(path)).and_then(|d| d.taken(path)) {
        return Date { text, taken: true };
    }
    let changed = std::fs::metadata(path).ok().and_then(|m| local_time(m.last_write_time()));
    Date { text: changed.unwrap_or_default(), taken: false }
}

pub fn local_time(time: u64) -> Option<String> {
    let time = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut t) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&time, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut t).ok()?;
    }
    Some(format!("{:04}:{:02}:{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond))
}

unsafe fn orientation(frame: &IWICBitmapFrameDecode) -> WICBitmapTransformOptions {
    let read = || {
        let mut value = PROPVARIANT::default();
        frame.GetMetadataQueryReader()?.GetMetadataByName(w!("System.Photo.Orientation"), &mut value)?;
        u16::try_from(&value)
    };
    match read().unwrap_or(1) {
        2 => WICBitmapTransformFlipHorizontal,
        3 => WICBitmapTransformRotate180,
        4 => WICBitmapTransformFlipVertical,
        5 => WICBitmapTransformOptions(WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0),
        6 => WICBitmapTransformRotate90,
        7 => WICBitmapTransformOptions(WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0),
        8 => WICBitmapTransformRotate270,
        _ => WICBitmapTransformRotate0,
    }
}

pub fn is_srgb(icc: &[u8]) -> bool {
    let name = b"sRGB IEC61966";
    icc.windows(name.len()).any(|w| w == name)
}

pub fn monitor_of(window: isize) -> isize {
    unsafe { MonitorFromWindow(HWND(window as _), MONITOR_DEFAULTTOPRIMARY).0 as isize }
}

pub fn monitor_profile(monitor: isize) -> Option<Vec<u8>> {
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        GetMonitorInfoW(HMONITOR(monitor as _), &mut info as *mut _ as *mut MONITORINFO).ok().ok()?;
        let device = PCWSTR(info.szDevice.as_ptr());
        let dc = CreateDCW(device, device, None, None);
        let (mut path, mut len) = ([0u16; 1024], 1024);
        let found = GetICMProfileW(dc, &mut len, Some(PWSTR(path.as_mut_ptr()))).as_bool();
        let _ = DeleteDC(dc);
        let path = found.then(|| PCWSTR(path.as_ptr()).to_string().ok())??;
        let mut icc = std::fs::read(path).ok()?;
        if is_srgb(&icc) {
            return None;
        }
        fix_white(&mut icc);
        Some(icc)
    }
}

fn fix_white(icc: &mut [u8]) -> Option<()> {
    const D50: [f64; 3] = [0.9642, 1.0, 0.8249];
    const M: [[f64; 3]; 3] = [[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]];
    const INV: [[f64; 3]; 3] = [[0.9869929, -0.1470543, 0.1599627], [0.4323053, 0.5183603, 0.0492912], [-0.0085287, 0.0400428, 0.9684867]];
    let mul = |m: [[f64; 3]; 3], v: [f64; 3]| m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2]);
    let int = |icc: &[u8], at: usize| Some(i32::from_be_bytes(icc.get(at..at + 4)?.try_into().ok()?));

    let tag = |icc: &[u8], name: &[u8; 4]| {
        (0..int(icc, 128)?.clamp(0, 100) as usize)
            .map(|i| 132 + i * 12)
            .find(|&at| icc.get(at..at + 4) == Some(name))
            .and_then(|at| int(icc, at + 4))
            .map(|at| at as usize + 8)
    };
    let places = [tag(icc, b"rXYZ")?, tag(icc, b"gXYZ")?, tag(icc, b"bXYZ")?];
    let mut colors = [[0.0; 3]; 3];
    for (color, at) in colors.iter_mut().zip(places) {
        for (i, v) in color.iter_mut().enumerate() {
            *v = int(icc, at + i * 4)? as f64 / 65536.0;
        }
    }
    let white = [0, 1, 2].map(|i| colors.iter().map(|c| c[i]).sum::<f64>());
    if std::iter::zip(white, D50).all(|(a, b)| (a - b).abs() < 0.01) || white.iter().any(|v| *v < 0.1) {
        return None;
    }
    let (from, to) = (mul(M, white), mul(M, D50));
    for (color, at) in colors.into_iter().zip(places) {
        let cone = mul(M, color);
        let fixed = mul(INV, [0, 1, 2].map(|i| cone[i] * to[i] / from[i]));
        for (i, v) in fixed.into_iter().enumerate() {
            icc[at + i * 4..][..4].copy_from_slice(&((v * 65536.0).round() as i32).to_be_bytes());
        }
    }
    Some(())
}

pub fn pictures_dir() -> Option<std::path::PathBuf> {
    known_folder(&FOLDERID_Pictures)
}

pub fn known_folder(id: &GUID) -> Option<std::path::PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as _));
        path.map(Into::into)
    }
}

pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let pick = || -> Result<String> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            dialog.SetTitle(&windows::core::HSTRING::from(title))?;
            dialog.Show(None)?;
            let raw = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = raw.to_string();
            CoTaskMemFree(Some(raw.0 as _));
            Ok(path?)
        };
        let path = pick().ok();
        CoUninitialize();
        path.map(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_copy_has_no_place() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("place.jpg");
        let photo = full(&path, 0, None).unwrap();
        for (bytes, place) in [(encode(&photo, true, &path).unwrap(), true), (encode_small(&photo, &path).unwrap(), false)] {
            unsafe {
                let decoder = Decoder::new().unwrap();
                let stream = SHCreateMemStream(Some(&bytes)).unwrap();
                let file = decoder.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand).unwrap();
                let reader = file.GetFrame(0).unwrap().GetMetadataQueryReader().unwrap();
                let has = |name| reader.GetMetadataByName(name, &mut PROPVARIANT::default()).is_ok();
                assert_eq!((has(w!("/app1/ifd/exif/{ushort=36867}")), has(w!("/app1/ifd/gps/{ushort=2}")), has(w!("/app1/ifd/gps"))), (true, place, place));
            }
        }
    }

    #[test]
    fn place_of_photo() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let round = |path: &Path| place(path).map(|p| p.map(|v| (v * 1000.0).round()));
        assert_eq!((round(&data.join("place.jpg")), round(&data.join("plain.jpg"))), (Some([50450.0, 30517.0]), None));
        let mut bytes = std::fs::read(data.join("place.jpg")).unwrap();
        for (from, to) in [(b"N\0\0\0", b'S'), (b"E\0\0\0", b'W')] {
            let at = bytes.windows(4).position(|w| w == from).unwrap();
            bytes[at] = to;
        }
        let file = std::env::temp_dir().join(format!("viewer-south-{}.jpg", std::process::id()));
        std::fs::write(&file, bytes).unwrap();
        assert_eq!(round(&file), Some([-50450.0, -30517.0]));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn shot_details() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let show = |name: &str| details(&data.join(name)).iter().map(|(a, b)| format!("{a}: {b}")).collect::<Vec<_>>();
        let shot = show("shot.jpg");
        assert_eq!(shot[..6], [
            "Камера: Canon EOS 5D", "Объектив: EF 50mm f/1.8", "Экспозиция: 1/125 с   f/2,8   ISO 200",
            "Фокусное расстояние: 50 мм, как 80 мм на плёнке", "Размер: 48 × 64, 0 Мп", "Файл: JPG, 1 КБ",
        ]);
        assert_eq!(show("plain.jpg").len(), 2, "без EXIF только размер и файл");
        assert!(show("нет.jpg").is_empty());
        assert_eq!((exposure(2.5), exposure(0.5), exposure(1.0 / 4000.0)), ("2,5 с".into(), "0,5 с".into(), "1/4000 с".into()));
    }

    #[test]
    fn captions_in_photos() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let plain = std::fs::read(data.join("plain.jpg")).unwrap();
        let file = std::env::temp_dir().join(format!("viewer-caption-{}.jpg", std::process::id()));
        let with = |marker: u8, body: &[u8]| {
            let size = (body.len() as u16 + 2).to_be_bytes();
            std::fs::write(&file, [&plain[..2], &[0xff, marker], &size, body, &plain[2..]].concat()).unwrap();
            caption(&file)
        };
        let iptc = |text: &[u8], utf8: bool| {
            let mut records = if utf8 { b"\x1c\x01\x5a\x00\x03\x1b%G".to_vec() } else { vec![] };
            records.extend([&[0x1c, 2, 120], &(text.len() as u16).to_be_bytes()[..], text].concat());
            let mut body = [&b"Photoshop 3.0\0"[..], b"8BIM\x04\x04\0\0", &(records.len() as u32).to_be_bytes(), &records].concat();
            body.extend(vec![0; records.len() % 2]);
            body
        };
        assert_eq!(with(0xed, &iptc("Море, 2010".as_bytes(), true)).as_deref(), Some("Море, 2010"));
        assert_eq!(with(0xed, &iptc("Закат\r\nв Ялте".as_bytes(), false)).as_deref(), Some("Закат в Ялте"));
        assert_eq!(with(0xed, &iptc(b"Lake", false)).as_deref(), Some("Lake"));
        let photo = Decoder::new().unwrap().load(&file, 64).unwrap();
        let saved = std::env::temp_dir().join(format!("viewer-caption-{}-2.jpg", std::process::id()));
        with(0xed, &iptc("Море".as_bytes(), true));
        std::fs::write(&saved, encode(&photo, true, &file).unwrap()).unwrap();
        assert_eq!(caption(&saved).as_deref(), Some("Море"), "подпись остаётся в изменённом фото");
        std::fs::write(&saved, encode_small(&photo, &file).unwrap()).unwrap();
        assert_eq!(caption(&saved), None);
        let xmp = "http://ns.adobe.com/xap/1.0/\0<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:description><rdf:Alt><rdf:li xml:lang='x-default'>Дом у реки</rdf:li></rdf:Alt></dc:description></rdf:Description></rdf:RDF></x:xmpmeta>";
        assert_eq!(with(0xe1, xmp.as_bytes()).as_deref(), Some("Дом у реки"));
        let words = |bytes: &[&[u8]], utf8: bool| {
            let mut records = if utf8 { b"\x1c\x01\x5a\x00\x03\x1b%G".to_vec() } else { vec![] };
            bytes.iter().for_each(|t| records.extend([&[0x1c, 2, 25], &(t.len() as u16).to_be_bytes()[..], t].concat()));
            let mut body = [&b"Photoshop 3.0\0"[..], b"8BIM\x04\x04\0\0", &(records.len() as u32).to_be_bytes(), &records].concat();
            body.extend(vec![0; records.len() % 2]);
            body
        };
        let decoder = Decoder::new().unwrap();
        let tags = |decoder, path: &Path| inside(decoder, path).tags;
        let shot = inside(Some(&decoder), &data.join("shot.jpg"));
        assert_eq!((shot.gear.as_str(), shot.size, shot.date.unwrap().taken), ("Canon EOS 5D EF 50mm f/1.8", [64, 48], true));
        with(0xed, &words(&["Море".as_bytes(), "дом у реки".as_bytes(), "море".as_bytes()], true));
        assert_eq!(tags(Some(&decoder), &file), "Море,дом у реки");
        std::fs::write(&saved, encode(&photo, true, &file).unwrap()).unwrap();
        assert_eq!(tags(Some(&decoder), &saved), "Море,дом у реки", "метки остаются в изменённом фото");
        std::fs::write(&saved, encode_small(&photo, &file).unwrap()).unwrap();
        assert_eq!(tags(Some(&decoder), &saved), "");
        with(0xed, &words(&[b"lake"], false));
        assert_eq!(tags(Some(&decoder), &file), "lake");
        with(0xe1, xmp.replace("dc:description", "dc:subject").replace("rdf:Alt", "rdf:Bag").replace("</rdf:li>", "</rdf:li><rdf:li>лето</rdf:li>").replace(" xml:lang='x-default'", "").as_bytes());
        assert_eq!(tags(Some(&decoder), &file), "Дом у реки,лето");
        assert_eq!((caption(&data.join("plain.jpg")), caption(&data.join("p3.png"))), (None, None));
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_file(&saved).unwrap();
    }

    #[test]
    fn capture_date() {
        assert_eq!(exif_date("2024:05:01 12:33:10\0").as_deref(), Some("2024:05:01 12:33:10"));
        for bad in ["", "0000:00:00 00:00:00", "    :  :     :  :  ", "2024-05-01 12:33:10", "дата неизвестна никому"] {
            assert_eq!(exif_date(bad), None, "{bad}");
        }
        let decoder = Decoder::new().unwrap();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let date_of = |name: &str| date(Some(&decoder), &data.join(name));
        assert_eq!(date_of("dated.jpg").to_string(), "снято 03.02.2019 04:05");
        assert_eq!(date_of("dated.webp").to_string(), "снято 03.02.2019 04:05");
        let file = date_of("plain.jpg").to_string();
        assert!(file.starts_with("файл от ") && file.len() == "файл от 01.01.2024 00:00".len(), "{file}");
        assert_eq!(date_of("нет.jpg").to_string(), "дата неизвестна");
    }

    fn sample(path: &Path, tag: u16) -> Result<()> {
        unsafe {
            let wic = Decoder::new()?.wic;
            let stream = wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path), 0x4000_0000)?;
            let encoder = wic.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.unwrap();
            frame.Initialize(None)?;
            frame.SetSize(32, 16)?;
            let mut format = GUID_WICPixelFormat24bppBGR;
            frame.SetPixelFormat(&mut format)?;
            frame.GetMetadataQueryWriter()?
                .SetMetadataByName(w!("/app1/ifd/{ushort=274}"), &PROPVARIANT::from(tag))?;
            let mut px = vec![0u8; 32 * 16 * 3];
            for y in 0..8 {
                for x in 0..16 {
                    px[(y * 32 + x) * 3 + 2] = 255;
                }
            }
            frame.WritePixels(16, 96, &px)?;
            frame.Commit()?;
            encoder.Commit()
        }
    }

    #[test]
    fn exif_orientation() {
        let corners = [(0, 0), (1, 0), (1, 1), (0, 1), (0, 0), (1, 0), (1, 1), (0, 1)];
        for (i, (right, bottom)) in corners.into_iter().enumerate() {
            let tag = i as u16 + 1;
            let path = std::env::temp_dir().join(format!("viewer-exif-{}-{tag}.jpg", std::process::id()));
            sample(&path, tag).unwrap();
            let image = Decoder::new().unwrap().load(&path, 4096).unwrap();
            std::fs::remove_file(&path).unwrap();
            let [w, h] = image.size;
            assert_eq!([w, h], if tag < 5 { [32, 16] } else { [16, 32] }, "tag {tag}");
            for (r, b) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let c = image[(w / 4 + r * w / 2, h / 4 + b * h / 2)];
                assert_eq!(c.r() > 128, (r, b) == (right, bottom), "tag {tag} at {r},{b}");
            }
        }
    }

    #[test]
    fn color_profiles() {
        let colors = |name: &str| {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name);
            let image = Decoder::new().unwrap().load(&path, 4096).unwrap();
            [8, 24, 40, 56].map(|x| {
                let c = image[(x, 8)];
                [c.r(), c.g(), c.b()]
            })
        };
        let adobe = [[173, 57, 57], [36, 151, 74], [46, 79, 164], [212, 172, 129]];
        let p3 = [[164, 49, 53], [66, 153, 69], [51, 80, 167], [207, 170, 125]];
        let plain = [[150, 60, 60], [90, 150, 80], [60, 80, 160], [200, 170, 130]];
        for (name, expected) in [
            ("adobe.jpg", adobe),
            ("adobe-exif.jpg", adobe),
            ("p3.png", p3),
            ("plain.jpg", plain),
            ("gray-bad-profile.png", [[128; 3]; 4]),
        ] {
            let got = colors(name);
            let far = |(a, b): (&u8, &u8)| a.abs_diff(*b) > 3;
            assert!(!std::iter::zip(got.as_flattened(), expected.as_flattened()).any(far), "{name}: {got:?}");
        }
    }

    #[test]
    fn screen_profile() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
        let mut decoder = Decoder::new().unwrap();
        let icc = std::fs::read(data.join("p3.icc")).unwrap();
        decoder.set_screen(Some(&icc));
        let show = |d: &Decoder, name: &str| {
            let image = d.load(&data.join(name), 4096).unwrap();
            [8, 24, 40, 56].map(|x| image[(x, 8)].to_array())
        };
        let near = |got: [[u8; 4]; 4], expected: [[u8; 4]; 4]| {
            let far = |(a, b): (&u8, &u8)| a.abs_diff(*b) > 3;
            assert!(!std::iter::zip(got.as_flattened(), expected.as_flattened()).any(far), "{got:?}");
        };
        let rgb = |c: [[u8; 3]; 4]| c.map(|[r, g, b]| [r, g, b, 255]);
        let white = [[255; 4], [128, 128, 128, 255], [128; 4], [0; 4]];
        near(show(&decoder, "p3.png"), rgb([[150, 60, 60], [90, 150, 80], [60, 80, 160], [200, 170, 130]]));
        let plain = rgb([[138, 68, 65], [104, 147, 88], [66, 80, 153], [194, 170, 134]]);
        near(show(&decoder, "plain.jpg"), plain);
        near(show(&decoder, "white-alpha.png"), white);
        assert!(fix_white(&mut icc.clone()).is_none());
        let mut bad = std::fs::read(data.join("p3-d65.icc")).unwrap();
        fix_white(&mut bad).unwrap();
        decoder.set_screen(Some(&bad));
        near(show(&decoder, "plain.jpg"), plain);
        near(show(&decoder, "white-alpha.png"), white);
        for len in [0, 100, 130, 200, 400] {
            assert!(fix_white(&mut bad[..len].to_vec()).is_none());
        }
    }
}
