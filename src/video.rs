use crate::{
    clip, files, fit,
    lang::{tf, tr},
    look::{self, icon},
    library, shell, sketch, App, Offer,
};
use eframe::egui::*;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{implement, Interface, Result, BSTR},
    Win32::{
        Foundation::{E_FAIL, HMODULE, RECT, S_OK},
        Graphics::{Direct3D::*, Direct3D10::ID3D10Multithread, Direct3D11::*, Dxgi::Common::*},
        Media::MediaFoundation::*,
        System::Com::*,
    },
};

static EJECT: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicUsize = AtomicUsize::new(0);
const IDLE: f64 = 2.5;
const MOST: f32 = 2560.0;
const RATES: [f64; 5] = [0.25, 0.5, 1.0, 1.5, 2.0];

pub fn let_go() {
    EJECT.store(true, SeqCst);
    for _ in 0..200 {
        if OPEN.load(SeqCst) == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    EJECT.store(false, SeqCst);
}

enum Order {
    Toggle,
    Seek(f64),
    Step(i32),
    Volume(f64),
    Fit(Vec2),
    Rate(f64),
    Again(bool),
    Shot(mpsc::Sender<ColorImage>),
    Stop,
}

#[derive(Default)]
struct Now {
    frame: Option<ColorImage>,
    size: Vec2,
    time: f64,
    length: f64,
    playing: bool,
    seeking: bool,
    closed: Option<Result<()>>,
}

pub struct Player {
    pub path: PathBuf,
    orders: mpsc::Sender<Order>,
    now: Arc<Mutex<Now>>,
    thread: Option<thread::JoinHandle<()>>,
    cloud: bool,
    texture: Option<TextureHandle>,
    wanted: Vec2,
    target: Option<(f64, f64)>,
    moved: f64,
    rate: f64,
    again: bool,
    trim: Option<[f64; 2]>,
    strip: Strip,
}

#[implement(IMFMediaEngineNotify)]
struct Quiet;

impl IMFMediaEngineNotify_Impl for Quiet_Impl {
    fn EventNotify(&self, _: u32, _: usize, _: u32) -> Result<()> {
        Ok(())
    }
}

struct Screen {
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    pair: Option<(ID3D11Texture2D, ID3D11Texture2D, [u32; 2])>,
}

impl Screen {
    fn new() -> Result<Self> {
        let make = |kind, flags| unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(None, kind, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
            let device: ID3D11Device = device.unwrap();
            let _ = device.cast::<ID3D10Multithread>()?.SetMultithreadProtected(true);
            Ok(Self { context: context.unwrap(), device, pair: None })
        };
        make(D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT).or_else(|_: windows::core::Error| make(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT))
    }

    fn textures(&mut self, size: [u32; 2]) -> Result<(ID3D11Texture2D, ID3D11Texture2D)> {
        if let Some((a, b, _)) = self.pair.as_ref().filter(|p| p.2 == size) {
            return Ok((a.clone(), b.clone()));
        }
        let make = |usage, bind: u32, access: u32| {
            let about = D3D11_TEXTURE2D_DESC {
                Width: size[0],
                Height: size[1],
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: usage,
                BindFlags: bind,
                CPUAccessFlags: access,
                MiscFlags: 0,
            };
            let mut texture = None;
            unsafe { self.device.CreateTexture2D(&about, None, Some(&mut texture)) }.map(|_| texture.unwrap())
        };
        let drawn = make(D3D11_USAGE_DEFAULT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32, 0)?;
        let read = make(D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32)?;
        self.pair = Some((drawn.clone(), read.clone(), size));
        Ok((drawn, read))
    }

    fn take(&mut self, engine: &IMFMediaEngine, size: [u32; 2]) -> Result<ColorImage> {
        let (drawn, read) = self.textures(size)?;
        unsafe {
            engine.TransferVideoFrame(&drawn, None, &RECT { left: 0, top: 0, right: size[0] as i32, bottom: size[1] as i32 }, None)?;
            self.context.CopyResource(&read, &drawn);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let mut pixels = Vec::with_capacity((size[0] * size[1]) as usize);
            for y in 0..size[1] as usize {
                let row = std::slice::from_raw_parts(map.pData.cast::<u8>().add(y * map.RowPitch as usize), size[0] as usize * 4);
                pixels.extend(row.chunks_exact(4).map(|p| Color32::from_rgb(p[2], p[1], p[0])));
            }
            self.context.Unmap(&read, 0);
            Ok(ColorImage::new(size.map(|s| s as usize), pixels))
        }
    }
}

struct Engine {
    engine: IMFMediaEngine,
    file: IMFByteStream,
    _manager: IMFDXGIDeviceManager,
}

impl Drop for Engine {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
            let _ = self.file.Close();
        }
    }
}

fn open(path: &Path, screen: &Screen) -> Result<Engine> {
    unsafe {
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.unwrap();
        manager.ResetDevice(&screen.device, token)?;
        let mut about = None;
        MFCreateAttributes(&mut about, 3)?;
        let about = about.unwrap();
        about.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &IMFMediaEngineNotify::from(Quiet))?;
        about.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
        about.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
        let factory: IMFMediaEngineClassFactory = CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
        let file = MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, &files::long(path))?;
        let engine = factory.CreateInstance(0, &about)?;
        let engine = Engine { engine, file, _manager: manager };
        let name = path.extension().map_or_else(String::new, |e| format!("video.{}", e.to_string_lossy()));
        engine.engine.cast::<IMFMediaEngineEx>()?.SetSourceFromByteStream(&engine.file, &BSTR::from(name))?;
        Ok(engine)
    }
}

fn fresh(engine: &IMFMediaEngine) -> Option<f64> {
    let mut time = 0;
    unsafe { (Interface::vtable(engine).OnVideoStreamTick)(Interface::as_raw(engine), &mut time) == S_OK }.then_some(time as f64 / 1e7)
}

fn arrive(engine: &IMFMediaEngine, wanted: impl Fn(f64) -> bool) -> Option<f64> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(1000) && !EJECT.load(SeqCst) {
        let (still, clock) = unsafe { (!engine.IsSeeking().as_bool(), engine.GetCurrentTime()) };
        if let Some(time) = fresh(engine).filter(|&t| still && wanted(t) && (t - clock).abs() < 0.002) {
            return Some(time);
        }
        if unsafe { engine.IsEnded() }.as_bool() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    None
}

fn jump(engine: &IMFMediaEngine, to: f64) -> Result<Option<f64>> {
    let go = |to: f64| unsafe { engine.SetCurrentTime(to) }.map(|_| arrive(engine, |t| (t - to).abs() < 0.05));
    // Перемотку короче 15 мс Media Foundation не выполняет, поэтому сначала отходим дальше.
    if (unsafe { engine.GetCurrentTime() } - to).abs() < 0.03 {
        go(if to > 0.1 { to - 0.1 } else { to + 0.1 })?;
    }
    go(to)
}

fn back(engine: &IMFMediaEngine, times: &mut Vec<f64>, shown: f64, by: usize) -> Result<f64> {
    const NEAR: f64 = 0.0005;
    let until = |times: &[f64]| times.partition_point(|&t| t <= shown + NEAR);
    let mut window = 0.25;
    while until(times) < 1 + by || until(times) == times.len() {
        let from = (shown - window).max(0.0);
        times.clear();
        let first = jump(engine, from)?;
        let mut last = first.unwrap_or(from);
        times.extend(first.filter(|_| from == 0.0));
        while times.last().is_none_or(|&t| t <= shown + NEAR) {
            unsafe { engine.cast::<IMFMediaEngineEx>()?.FrameStep(true)? };
            let Some(time) = arrive(engine, |t| t > last + NEAR) else { break };
            last = time;
            times.push(time);
        }
        if from == 0.0 || until(times) > by {
            break;
        }
        window *= 4.0;
    }
    let Some(&to) = times.get(until(times).saturating_sub(1 + by)) else { return Ok(shown) };
    jump(engine, to + NEAR)?;
    Ok(to)
}

fn run(path: &Path, volume: f64, orders: &mpsc::Receiver<Order>, now: &Mutex<Now>, ctx: &Context) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    let mut screen = Screen::new()?;
    let held = open(path, &screen)?;
    let engine = &held.engine;
    unsafe {
        engine.SetVolume(volume)?;
        engine.Play()?;
    }
    let (mut seek, mut wanted, mut redraw, mut awake) = (None, Vec2::splat(1280.0), false, false);
    let (mut steps, mut stepped) = (0_i32, None::<Instant>);
    let (mut shown, mut times, mut shot) = (0.0, vec![], None);
    loop {
        let mut order = orders.recv_timeout(Duration::from_millis(if awake { 4 } else { 15 })).ok();
        unsafe {
            while let Some(next) = order {
                if let Order::Toggle = next {
                    steps = 0;
                }
                match next {
                    Order::Toggle if engine.IsEnded().as_bool() => {
                        engine.SetCurrentTime(0.0)?;
                        engine.Play()?;
                    }
                    Order::Toggle => if engine.IsPaused().as_bool() { engine.Play()? } else { engine.Pause()? },
                    Order::Seek(time) => (seek, steps) = (Some(time), 0),
                    Order::Step(by) => {
                        engine.Pause()?;
                        steps += by;
                    }
                    Order::Volume(volume) => engine.SetVolume(volume)?,
                    Order::Fit(size) => (wanted, redraw) = (size, true),
                    Order::Rate(rate) => {
                        engine.SetDefaultPlaybackRate(rate)?;
                        engine.SetPlaybackRate(rate)?;
                    }
                    Order::Again(on) => engine.SetLoop(on)?,
                    Order::Shot(to) => shot = Some(to),
                    Order::Stop => return Ok(()),
                }
                order = orders.try_recv().ok();
            }
            if EJECT.load(SeqCst) {
                return Ok(());
            }
            if let Ok(e) = engine.GetError() {
                return Err(e.GetExtendedErrorCode().err().unwrap_or_else(|| E_FAIL.into()));
            }
            if engine.GetReadyState() < MF_MEDIA_ENGINE_READY_HAVE_CURRENT_DATA.0 as u16 {
                continue;
            }
            if !engine.HasVideo().as_bool() {
                return Err(MF_E_TOPO_CODEC_NOT_FOUND.into());
            }
            if !engine.IsSeeking().as_bool() {
                if let Some(time) = seek.take() {
                    engine.SetCurrentTime(time)?;
                }
            }
            let (mut w, mut h) = (0, 0);
            engine.GetNativeVideoSize(Some(&mut w), Some(&mut h))?;
            let (mut x, mut y) = (w, h);
            let _ = engine.GetVideoAspectRatio(Some(&mut x), Some(&mut y));
            let size = vec2(h.max(1) as f32 * x.max(1) as f32 / y.max(1) as f32, h.max(1) as f32);
            let playing = !engine.IsPaused().as_bool() && !engine.IsEnded().as_bool();
            let mut frame = None;
            let new = fresh(engine);
            shown = new.unwrap_or(shown);
            stepped.take_if(|t| new.is_some() || t.elapsed() > Duration::from_millis(500));
            if steps != 0 && stepped.is_none() && seek.is_none() && !engine.IsSeeking().as_bool() {
                if steps > 0 {
                    engine.cast::<IMFMediaEngineEx>()?.FrameStep(true)?;
                    steps -= 1;
                    stepped = Some(Instant::now());
                } else {
                    shown = back(engine, &mut times, shown, steps.unsigned_abs() as usize)?;
                    (steps, redraw) = (0, true);
                }
            }
            if let Some(to) = shot.take_if(|_| steps == 0 && stepped.is_none() && seek.is_none() && !engine.IsSeeking().as_bool()) {
                let _ = to.send(screen.take(engine, [size.x.round() as u32, size.y.round() as u32])?);
                redraw = true;
            }
            if new.is_some() || redraw {
                let k = (wanted.x / size.x).min(wanted.y / size.y).min(MOST / size.max_elem()).min(1.0);
                let part = (size * k).round().max(Vec2::splat(2.0));
                frame = screen.take(engine, [part.x as u32, part.y as u32]).ok();
                redraw = false;
            }
            let mut now = now.lock().unwrap();
            let changed = frame.is_some() || now.playing != playing;
            if frame.is_some() {
                now.frame = frame;
            }
            now.size = size;
            now.time = engine.GetCurrentTime();
            now.length = Some(engine.GetDuration()).filter(|d| d.is_finite()).unwrap_or(0.0);
            now.seeking = seek.is_some() || engine.IsSeeking().as_bool();
            now.playing = playing;
            drop(now);
            if awake != playing {
                awake = playing;
                files::keep_awake(awake);
            }
            if changed {
                ctx.request_repaint();
            }
        }
    }
}

const HALF: usize = 24;
const TALL: f32 = 112.0;

#[derive(Default)]
struct Reel {
    frames: Vec<(f64, ColorImage)>,
    first: bool,
    last: bool,
}

#[derive(Default)]
struct Strip {
    frames: Vec<(f64, TextureHandle)>,
    ends: [bool; 2],
    asked: Option<f64>,
    job: Option<(mpsc::Receiver<Reel>, thread::JoinHandle<()>)>,
    stop: Arc<AtomicBool>,
}

impl Drop for Strip {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some((_, thread)) = self.job.take() {
            let _ = thread.join();
        }
    }
}

impl Strip {
    fn show(&mut self, ctx: &Context, path: &Path, area: Rect, size: Vec2, at: f64, still: bool) -> Option<f64> {
        if let Some(reel) = self.job.as_ref().and_then(|j| j.0.try_recv().ok()) {
            self.ends = [reel.first, reel.last];
            self.frames = reel.frames.into_iter().map(|(t, f)| (t, ctx.load_texture("frame", f, TextureOptions::LINEAR))).collect();
        }
        if self.job.as_ref().is_some_and(|j| j.1.is_finished()) {
            self.job = None;
        }
        let tile = vec2((56.0 * size.x / size.y.max(1.0)).clamp(24.0, 140.0), 56.0);
        let side = (((area.width() - 48.0) / (tile.x + 2.0) - 1.0) / 2.0).clamp(1.0, 7.0) as usize;
        let now = self.frames.partition_point(|f| f.0 <= at + 0.002).saturating_sub(1);
        let near = self.frames.first().is_some_and(|f| f.0 <= at + 0.002 || self.ends[0]) && self.frames.last().is_some_and(|f| f.0 > at + 0.002 || self.ends[1]);
        let enough = near && (now >= side || self.ends[0]) && (now + side < self.frames.len() || self.ends[1]);
        if still && !enough && self.job.is_none() && self.asked != Some(at) {
            self.asked = Some(at);
            let ((tx, rx), path, stop, ctx) = (mpsc::channel(), path.to_owned(), self.stop.clone(), ctx.clone());
            OPEN.fetch_add(1, SeqCst);
            let thread = thread::spawn(move || {
                let reel = read_reel(&path, at, &|| stop.load(SeqCst) || EJECT.load(SeqCst));
                OPEN.fetch_sub(1, SeqCst);
                let _ = tx.send(reel.unwrap_or_default());
                ctx.request_repaint();
            });
            self.job = Some((rx, thread));
        }
        if !near {
            return None;
        }
        let from = now.saturating_sub(side).min(self.frames.len().saturating_sub(side * 2 + 1));
        let mut chosen = None;
        let above = area.with_max_y(area.bottom() - 56.0);
        shell::bottom_pill(ctx, "frames", above, |ui| {
            for (i, (time, texture)) in self.frames.iter().enumerate().skip(from).take(side * 2 + 1) {
                let (rect, response) = ui.allocate_exact_size(tile, Sense::click());
                response.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, i == now, tf!("Кадр {}", fine(*time))));
                Image::new((texture.id(), tile)).corner_radius(4.0).paint_at(ui, rect);
                let line = if i == now { Stroke::new(2.0_f32, look::accent()) } else if response.hovered() { Stroke::new(1.0_f32, look::ink()) } else { Stroke::NONE };
                ui.painter().rect_stroke(rect, 4.0, line, StrokeKind::Inside);
                if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && i != now {
                    chosen = Some(time + 0.0005);
                }
            }
        });
        chosen
    }
}

fn read_reel(path: &Path, at: f64, stop: &dyn Fn() -> bool) -> Result<Reel> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        let screen = Screen::new()?;
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.unwrap();
        manager.ResetDevice(&screen.device, token)?;
        let mut about = None;
        MFCreateAttributes(&mut about, 3)?;
        let about = about.unwrap();
        about.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
        about.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        about.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        let reader = MFCreateSourceReaderFromURL(&files::long(path), &about)?;
        let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
        let native = reader.GetNativeMediaType(stream, 0)?;
        let pair = |key| native.GetUINT64(key).map(|v| ((v >> 32) as f32, v as u32 as f32)).ok().filter(|p| p.0 > 0.0 && p.1 > 0.0);
        let (w, h) = pair(&MF_MT_FRAME_SIZE).ok_or(E_FAIL)?;
        let (x, y) = pair(&MF_MT_PIXEL_ASPECT_RATIO).unwrap_or((1.0, 1.0));
        let turns = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) / 90;
        let rate = pair(&MF_MT_FRAME_RATE).map_or(30.0, |(n, d)| (n / d) as f64);
        let ratio = if turns % 2 == 1 { h * y / (w * x) } else { w * x / (h * y) };
        let [w, h] = [TALL * ratio, TALL].map(|s| ((s / 2.0).round() as usize * 2).clamp(16, 1024));
        let kind = MFCreateMediaType()?;
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        kind.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
        kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
        reader.SetCurrentMediaType(stream, None, &kind)?;
        let start = (at - (HALF as f64 + 2.0) / rate.max(1.0)).max(0.0);
        let place = windows::Win32::System::Com::StructuredStorage::PROPVARIANT::from((start * 1e7) as i64);
        reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &place)?;
        let mut reel = Reel { first: start == 0.0, ..Default::default() };
        let mut after = 0;
        while after <= HALF && !stop() {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            reader.ReadSample(stream, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                reel.last = true;
                break;
            }
            let Some(sample) = sample else { continue };
            let time = time as f64 / 1e7;
            if time < start - 0.002 {
                continue;
            }
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let bytes = std::slice::from_raw_parts(data, len as usize);
            let pixels: Vec<_> = bytes.chunks_exact(4).take(w * h).map(|p| Color32::from_rgb(p[2], p[1], p[0])).collect();
            buffer.Unlock()?;
            if pixels.len() < w * h {
                return Err(E_FAIL.into());
            }
            reel.frames.push((time, ColorImage::new([w, h], pixels)));
            after += (time > at + 0.002) as usize;
        }
        let before = reel.frames.len() - after;
        if before > HALF {
            reel.frames.drain(..before - HALF);
            reel.first = false;
        }
        Ok(reel)
    }
}

impl Player {
    fn new(path: &Path, volume: f64, ctx: &Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let now = Arc::new(Mutex::new(Now::default()));
        let (file, state, screen) = (path.to_owned(), now.clone(), ctx.clone());
        OPEN.fetch_add(1, SeqCst);
        let thread = thread::spawn(move || {
            let result = run(&file, volume, &rx, &state, &screen);
            OPEN.fetch_sub(1, SeqCst);
            state.lock().unwrap().closed = Some(result);
            screen.request_repaint();
        });
        Self { path: path.to_owned(), orders: tx, now, thread: Some(thread), cloud: files::in_cloud(path), texture: None, wanted: Vec2::ZERO, target: None, moved: ctx.input(|i| i.time), rate: 1.0, again: false, trim: None, strip: Strip::default() }
    }

    fn tell(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    fn time(&self) -> f64 {
        self.target.map_or_else(|| self.now.lock().unwrap().time, |t| t.0)
    }

    fn seek(&mut self, time: f64, clock: f64) {
        let time = time.clamp(0.0, self.now.lock().unwrap().length);
        self.target = Some((time, clock));
        self.tell(Order::Seek(time));
    }

    fn step(&mut self, by: i32, clock: f64) {
        (self.target, self.moved) = (None, clock);
        self.tell(Order::Step(by));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.tell(Order::Stop);
        if self.cloud {
            self.strip.job = None;
        }
        // Чтение из облака может надолго застрять в Windows, его не ждём.
        if let Some(thread) = self.thread.take().filter(|_| !self.cloud) {
            let _ = thread.join();
        }
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn fine(seconds: f64) -> String {
    let tenths = (seconds.max(0.0) * 10.0 + 0.01) as u64;
    format!("{}{}{}", clock(tenths as f64 / 10.0), if crate::lang::english() { '.' } else { ',' }, tenths % 10)
}

struct Kept {
    from: PathBuf,
    copy: PathBuf,
    open: bool,
}

pub struct Films {
    done: (mpsc::Sender<std::result::Result<Kept, String>>, mpsc::Receiver<std::result::Result<Kept, String>>),
    jobs: Vec<thread::JoinHandle<()>>,
    pub strip: bool,
}

impl Films {
    pub fn new(strip: bool) -> Self {
        Self { done: mpsc::channel(), jobs: vec![], strip }
    }

    fn busy(&self) -> bool {
        self.jobs.iter().any(|j| !j.is_finished())
    }

    fn save(&mut self, from: &Path, open: bool, ctx: &Context, work: impl FnOnce(&Path) -> std::result::Result<PathBuf, String> + Send + 'static) {
        self.jobs.retain(|j| !j.is_finished());
        let (from, tx, ctx) = (from.to_owned(), self.done.0.clone(), ctx.clone());
        self.jobs.push(thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&from))).unwrap_or_else(|_| Err(tr("ошибка в программе").into()));
            let _ = tx.send(result.map(|copy| Kept { from, copy, open }));
            ctx.request_repaint();
        }));
    }
}

impl Drop for Films {
    fn drop(&mut self) {
        self.jobs.drain(..).for_each(|j| drop(j.join()));
    }
}

impl App {
    fn save_frame(&mut self, ctx: &Context) {
        let Some(player) = &self.player else { return };
        let (tx, rx) = mpsc::channel();
        player.tell(Order::Shot(tx));
        self.films.save(&player.path, false, ctx, move |path| {
            let frame = rx.recv().map_err(|_| tr("видео закрылось раньше").to_owned())?;
            sketch::write_photo(path, &frame, tr("кадр"))
        });
    }

    fn save_clip(&mut self, [from, to]: [f64; 2], ctx: &Context) {
        let Some(player) = &self.player else { return };
        self.films.save(&player.path, true, ctx, move |path| clip::save(path, from, to));
    }

    pub fn mind_player(&mut self, ctx: &Context) {
        while let Ok(kept) = self.films.done.1.try_recv() {
            match kept {
                Ok(kept) => {
                    self.say(Ok(tf!("Сохранено: {}", library::file_name(&kept.copy))));
                    self.show_copy(&kept.from, kept.copy, kept.open, true);
                }
                Err(e) => self.say(Err(tf!("Не сохранено: {}", e))),
            }
        }
        let Some(player) = &self.player else { return };
        let away = !self.viewing || self.show.is_some() || self.asking.is_some() || self.rename.is_some() || self.transfer.is_some() || self.selected_path().as_ref() != Some(&player.path);
        let closed = player.now.lock().unwrap().closed.take();
        if let Some(Err(_)) = &closed {
            let path = player.path.clone();
            let cloud = files::in_cloud(&path);
            let text = if cloud { crate::formats::why(&path) } else { tr("Windows не может проиграть это видео здесь. Возможно, поможет другой проигрыватель") }.to_owned();
            self.say(Err(text.clone()));
            self.offer = if !cloud { Some((text, Offer::Player(path))) } else { files::cloud_app(&path).map(|app| (text, Offer::Cloud(app))) };
        }
        if away || closed.is_some() {
            self.player = None;
            ctx.request_repaint();
        }
    }

    pub fn toggle_video(&mut self, path: &Path, ctx: &Context) {
        match &mut self.player {
            Some(player) if player.path == path => {
                player.moved = ctx.input(|i| i.time);
                player.tell(Order::Toggle);
            }
            _ => {
                (self.error, self.info) = (None, None);
                self.player = Some(Player::new(path, self.loudness(), ctx));
            }
        }
    }

    fn loudness(&self) -> f64 {
        if self.mute { 0.0 } else { (self.volume as f64).powi(2) }
    }

    pub fn video_keys(&mut self, ctx: &Context) -> bool {
        let Some(player) = &mut self.player else { return false };
        let (time, keys) = ctx.input(|i| (i.time, [Key::ArrowLeft, Key::ArrowRight].map(|k| i.modifiers.shift && i.key_pressed(k))));
        let mute = ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::M));
        if keys[0] || keys[1] {
            let at = player.time() + if keys[1] { 5.0 } else { -5.0 };
            player.seek(at, time);
            player.moved = time;
            return true;
        }
        let step = ctx.input(|i| if i.modifiers.is_none() { i.num_presses(Key::Period) as i32 - i.num_presses(Key::Comma) as i32 } else { 0 });
        if step != 0 {
            player.step(step, time);
            return true;
        }
        if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::S)) {
            player.moved = time;
            self.save_frame(ctx);
            return true;
        }
        if mute {
            player.moved = time;
            self.mute = !self.mute;
            let volume = self.loudness();
            self.player.as_ref().unwrap().tell(Order::Volume(volume));
        }
        mute
    }

    pub fn cinema(&self, ctx: &Context) -> bool {
        self.player.is_some() && ctx.input(|i| i.viewport().fullscreen.unwrap_or(false))
    }

    pub fn video(&mut self, ui: &mut Ui, path: &Path, area: Rect, response: &Response) -> bool {
        if !library::is_video(path) || self.show.is_some() {
            return false;
        }
        let ctx = ui.ctx().clone();
        if std::mem::take(&mut self.play_now) && self.player.is_none() {
            self.toggle_video(path, &ctx);
        } else if response.clicked() && !Popup::is_any_open(&ctx) {
            self.toggle_video(path, &ctx);
        }
        if response.double_clicked() {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!full));
        }
        let Some(player) = &mut self.player else { return false };
        let ppp = ctx.pixels_per_point();
        let (size, playing, seeking, length, frame) = {
            let mut now = player.now.lock().unwrap();
            (now.size, now.playing, now.seeking, now.length, now.frame.take())
        };
        if let Some(frame) = frame {
            match &mut player.texture {
                Some(texture) => texture.set(frame, TextureOptions::LINEAR),
                None => player.texture = Some(ctx.load_texture("video", frame, TextureOptions::LINEAR)),
            }
        }
        let pixels = (area.size() * ppp).round();
        if player.wanted != pixels {
            player.wanted = pixels;
            player.tell(Order::Fit(pixels));
        }
        let Some(texture) = &player.texture else {
            if player.cloud {
                shell::bottom_pill(&ctx, "loading", area, |ui| {
                    ui.add_space(8.0);
                    ui.add(Spinner::new().size(14.0).color(look::secondary()));
                    ui.add_space(6.0);
                    ui.label(tr("Загружаю из облака…"));
                    ui.add_space(8.0);
                });
            }
            return false;
        };
        (self.shown, self.fade) = (None, None);
        let rect = fit(size, area, f32::INFINITY);
        ui.painter().image(texture.id(), rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);

        let (clock_now, stirred, pressed) = ctx.input(|i| (i.time, i.pointer.delta() != Vec2::ZERO || i.pointer.any_down() || i.any_touches(), i.pointer.any_down()));
        if stirred {
            player.moved = clock_now;
        }
        if !pressed && !seeking && player.target.is_some_and(|t| clock_now - t.1 > 0.15) {
            player.target = None;
        }
        let idle = clock_now - player.moved;
        if playing && idle > IDLE {
            if response.hovered() {
                ctx.set_cursor_icon(CursorIcon::None);
            }
            return true;
        }
        if playing {
            ctx.request_repaint_after_secs((IDLE - idle) as f32 + 0.02);
        }
        let mut at = player.time();
        let (mut toggle, mut volume, mut mute) = (false, self.volume, self.mute);
        let (mut shot, mut mark, mut save, busy, mut strip) = (false, None, None, self.films.busy(), self.films.strip);
        if !playing && (strip || player.trim.is_some()) {
            if let Some(to) = player.strip.show(&ctx, &player.path, area, size, at, !seeking && player.target.is_none() && !pressed) {
                player.seek(to, clock_now);
            }
        }
        shell::bottom_pill(&ctx, "player", area, |ui| {
            if look::icon_button(ui, icon::FRAME_BACK, tr("Кадр назад"), ",").clicked() {
                player.step(-1, clock_now);
            }
            let (glyph, name) = if playing { (icon::PAUSE, tr("Пауза")) } else { (icon::PLAY, tr("Смотреть видео")) };
            toggle = look::icon_button(ui, glyph, name, tr("пробел")).clicked();
            if look::icon_button(ui, icon::FRAME_NEXT, tr("Кадр вперёд"), ".").clicked() {
                player.step(1, clock_now);
            }
            ui.add_space(6.0);
            let trimming = player.trim.is_some();
            ui.label(RichText::new(if trimming { fine(at) } else { clock(at) }).color(look::secondary()));
            ui.add_space(6.0);
            ui.spacing_mut().slider_width = (area.width() - if trimming { 620.0 } else { 440.0 }).clamp(60.0, 520.0);
            ui.visuals_mut().slider_trailing_fill = !trimming;
            let line = ui.add(Slider::new(&mut at, 0.0..=length.max(0.1)).show_value(false));
            line.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, tr("Перемотка")));
            if line.changed() {
                player.seek(at, clock_now);
            }
            if let Some(marks) = player.trim {
                let track = line.rect.x_range().shrink(line.rect.height() / 2.5);
                let x = marks.map(|m| lerp(track.min..=track.max, (m / length.max(0.1)) as f32));
                ui.painter().hline(x[0]..=x[1], line.rect.bottom() - 3.0, Stroke::new(3.0_f32, look::accent()));
            }
            line.on_hover_text(tr("Shift и стрелки: на 5 секунд"));
            ui.add_space(6.0);
            if let Some([from, to]) = &mut player.trim {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ui.button(tf!("Начало {}", fine(*from))).on_hover_text(tr("Начать отсюда. Без потери качества начало встаёт на ближайший опорный кадр, обычно чуть раньше")).clicked() {
                    mark = Some(at);
                }
                if ui.button(tf!("Конец {}", fine(*to))).on_hover_text(tr("Закончить отрезок этим кадром")).clicked() {
                    *to = at;
                    if *from >= at {
                        *from = 0.0;
                    }
                }
                let some = *from > 0.0 || *to < length;
                if look::primary(ui, some && !busy, if busy { tr("Сохраняю…") } else { tr("Сохранить") }).on_hover_text(tr("Новый файл рядом, без потери качества. Исходное видео не меняется")).clicked() {
                    save = Some([*from, if *to < length { *to } else { f64::INFINITY }]);
                }
                if look::icon_button(ui, icon::CLOSE, tr("Не обрезать"), "").clicked() {
                    player.trim = None;
                }
                return;
            }
            ui.label(RichText::new(clock(length)).color(look::secondary()));
            ui.add_space(6.0);
            let (glyph, name) = if mute || volume == 0.0 { (icon::MUTE, tr("Включить звук")) } else { (icon::SOUND, tr("Выключить звук")) };
            if look::icon_button(ui, glyph, name, "M").clicked() {
                mute = !mute;
            }
            ui.spacing_mut().slider_width = 72.0;
            let line = ui.add(Slider::new(&mut volume, 0.0..=1.0).show_value(false));
            line.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, tr("Громкость")));
            if line.changed() {
                mute = false;
            }
            let more = look::icon_button(ui, icon::MORE, tr("Ещё для видео"), "");
            let open = Popup::menu(&more).align(RectAlign::TOP_END).show(|ui| {
                ui.set_width(232.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                let item = |ui: &mut Ui, glyph, name, hint: &str| look::row(ui, glyph, name, hint, 0.0, false).clicked().then(|| ui.close()).is_some();
                let tick = |on| if on { icon::CHECK } else { "" };
                shot = item(ui, icon::OPEN_PHOTO, tr("Сохранить кадр как фото"), "S");
                if clip::fits(&player.path) && length > 0.0 && item(ui, icon::CUT, tr("Обрезать видео"), "") {
                    player.trim = Some([0.0, length]);
                    if playing {
                        player.tell(Order::Toggle);
                    }
                }
                ui.separator();
                if item(ui, tick(strip), tr("Лента кадров на паузе"), "") {
                    strip = !strip;
                }
                if item(ui, tick(player.again), tr("Повторять"), "") {
                    player.again = !player.again;
                    player.tell(Order::Again(player.again));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.label(RichText::new(tr("Скорость")).small().color(look::muted()));
                });
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.spacing_mut().button_padding.x = 6.0;
                    for rate in RATES {
                        let name = format!("{}×", if crate::lang::english() { rate.to_string() } else { rate.to_string().replace('.', ",") });
                        if ui.add(Button::selectable(player.rate == rate, name).min_size(vec2(44.0, look::ROW))).clicked() {
                            player.rate = rate;
                            player.tell(Order::Rate(rate));
                            ui.close();
                        }
                    }
                });
            });
            if open.is_some() {
                player.moved = clock_now;
            }
        });
        self.films.strip = strip;
        if let (Some(at), Some(player)) = (mark, &mut self.player) {
            match clip::start(path, at) {
                Ok(start) => {
                    let to = player.trim.map_or(length, |t| t[1]);
                    player.trim = Some([start, if to > start { to } else { length }]);
                    player.seek(start + 0.0005, clock_now);
                }
                Err(e) => self.say(Err(tf!("Не обрезать: {}", e))),
            }
        }
        if shot {
            self.save_frame(&ctx);
        }
        if let Some(marks) = save {
            self.save_clip(marks, &ctx);
        }
        if (volume, mute) != (self.volume, self.mute) {
            (self.volume, self.mute) = (volume, mute);
            let loudness = self.loudness();
            self.player.as_ref().unwrap().tell(Order::Volume(loudness));
        }
        if toggle {
            self.toggle_video(path, &ctx);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn film(path: &Path, [w, h]: [u32; 2], fps: u32, seconds: u32, turn: u32) -> Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
            let writer = MFCreateSinkWriterFromURL(&windows::core::HSTRING::from(path), None, None)?;
            let kind = |format: &windows::core::GUID| -> Result<IMFMediaType> {
                let kind = MFCreateMediaType()?;
                kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                kind.SetGUID(&MF_MT_SUBTYPE, format)?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                kind.SetUINT64(&MF_MT_FRAME_SIZE, (w as u64) << 32 | h as u64)?;
                kind.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1)?;
                kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1 << 32 | 1)?;
                Ok(kind)
            };
            let out = kind(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, 8_000_000)?;
            out.SetUINT32(&MF_MT_VIDEO_ROTATION, turn)?;
            let stream = writer.AddStream(&out)?;
            writer.SetInputMediaType(stream, &kind(&MFVideoFormat_NV12)?, None)?;
            let sound = |format: &windows::core::GUID| -> Result<IMFMediaType> {
                let kind = MFCreateMediaType()?;
                kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                kind.SetGUID(&MF_MT_SUBTYPE, format)?;
                kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48000)?;
                kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                Ok(kind)
            };
            let track = writer.AddStream(&sound(&MFAudioFormat_AAC)?)?;
            let pcm = sound(&MFAudioFormat_PCM)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000)?;
            writer.SetInputMediaType(track, &pcm, None)?;
            writer.BeginWriting()?;
            let put = |stream: u32, data: &[u8], time: i64, length: i64| -> Result<()> {
                let buffer = MFCreateMemoryBuffer(data.len() as u32)?;
                let mut to = std::ptr::null_mut();
                buffer.Lock(&mut to, None, None)?;
                std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(data.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(time)?;
                sample.SetSampleDuration(length)?;
                writer.WriteSample(stream, &sample)
            };
            let long = 10_000_000 / fps as i64;
            let all = (w * h) as usize;
            for i in 0..fps * seconds {
                let (y, u, v) = if i < fps * seconds / 2 { (82, 90, 240) } else { (145, 54, 34) };
                let mut data = vec![y; all * 3 / 2];
                for (row, line) in data[..all].chunks_exact_mut(w as usize).enumerate() {
                    if row < h as usize / 4 {
                        line[..w as usize / 4].fill(16);
                    }
                }
                data[all..].chunks_exact_mut(2).for_each(|p| p.copy_from_slice(&[u, v]));
                for (row, line) in data[all..].chunks_exact_mut(w as usize).enumerate() {
                    if row < h as usize / 8 {
                        line[..w as usize / 4].fill(128);
                    }
                }
                for (row, line) in data[..all].chunks_exact_mut(w as usize).enumerate() {
                    if row >= h as usize * 7 / 8 {
                        line.iter_mut().enumerate().for_each(|(x, p)| *p = if i >> (x * 8 / w as usize) & 1 == 1 { 235 } else { 16 });
                    }
                }
                data[all + all * 7 / 16..].fill(128);
                put(stream, &data, i as i64 * long, long)?;
                if i % fps == 0 {
                    let tone: Vec<u8> = (0..48000).flat_map(|t| { let s = ((t as f32 * 0.0576).sin() * 6000.0) as i16; [s, s] }).flat_map(i16::to_le_bytes).collect();
                    put(track, &tone, (i / fps) as i64 * 10_000_000, 10_000_000)?;
                }
            }
            writer.Finalize()
        }
    }

    fn wait(player: &Player, what: &str, ready: impl Fn(&mut Now) -> bool) {
        let start = Instant::now();
        while !ready(&mut player.now.lock().unwrap()) {
            assert!(start.elapsed() < Duration::from_secs(15), "{what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn close(pixel: Color32, want: [i32; 3]) -> bool {
        pixel.to_array().iter().zip(want).all(|(&a, b)| (a as i32 - b).abs() < 50)
    }

    #[test]
    fn plays_seeks_and_lets_go() {
        let dir = std::env::temp_dir().join(format!("viewer-film #1 %20 {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = Context::default();
        for (turn, size, dark) in [(0, vec2(320.0, 240.0), [5, 5]), (90, vec2(240.0, 320.0), [234, 5])] {
            let path = dir.join(format!("{turn}.mp4"));
            film(&path, [320, 240], 30, 4, turn).unwrap();
            let player = Player::new(&path, 0.0, &ctx);
            wait(&player, "первый кадр", |now| now.frame.is_some());
            {
                let now = player.now.lock().unwrap();
                let frame = now.frame.as_ref().unwrap();
                assert_eq!((now.size, frame.size), (size, [size.x as usize, size.y as usize]), "поворот {turn}");
                assert!(close(frame[(120, 160)], [255, 0, 0]) && close(frame[(dark[0], dark[1])], [0, 0, 0]), "{:?} {:?}", frame[(120, 160)], frame[(dark[0], dark[1])]);
                assert!((now.length - 4.0).abs() < 0.2);
            }
            wait(&player, "идёт", |now| now.time > 0.3 && now.playing);
            player.tell(Order::Toggle);
            wait(&player, "пауза", |now| !now.playing);
            player.now.lock().unwrap().frame = None;
            player.tell(Order::Seek(3.0));
            wait(&player, "зелёный кадр", |now| now.frame.as_ref().is_some_and(|f| close(f[(120, 160)], [0, 255, 0])) && (now.time - 3.0).abs() < 0.1);
            player.now.lock().unwrap().frame = None;
            player.tell(Order::Fit(vec2(120.0, 120.0)));
            wait(&player, "размер", |now| now.frame.as_ref().is_some_and(|f| f.size.iter().max() == Some(&120)));
            player.tell(Order::Toggle);
            wait(&player, "конец", |now| !now.playing && now.time > 3.8);
            player.tell(Order::Toggle);
            wait(&player, "сначала", |now| now.playing && now.time < 1.0);
            player.tell(Order::Again(true));
            player.tell(Order::Rate(2.0));
            let start = Instant::now();
            wait(&player, "вдвое быстрее", |now| now.time > 3.0);
            assert!(start.elapsed() < Duration::from_millis(2200), "{:?}", start.elapsed());
            wait(&player, "по кругу", |now| now.playing && now.time < 1.0);
            drop(player);
            std::fs::remove_file(&path).unwrap();
        }
        let bad = dir.join("bad.mp4");
        std::fs::write(&bad, [7; 5000]).unwrap();
        let player = Player::new(&bad, 0.0, &ctx);
        wait(&player, "ошибка", |now| matches!(now.closed, Some(Err(_))));
        drop(player);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn steps_by_frames() {
        let dir = std::env::temp_dir().join(format!("viewer-steps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, fps) in [("a.mp4", 30), ("b.mp4", 25), ("c.mp4", 60)] {
            let path = dir.join(name);
            film(&path, [320, 240], fps, 4, 0).unwrap();
            let player = Player::new(&path, 0.0, &Context::default());
            let number = || {
                let mut now = player.now.lock().unwrap();
                let f = now.frame.take()?;
                Some((0..8).filter(|k| f[(k * 40 + 20, 228)].g() > 128).map(|k| 1 << k).sum::<i32>())
            };
            let reach = |want: i32, what: &str| {
                let (start, mut seen) = (Instant::now(), vec![]);
                while seen.last() != Some(&want) {
                    seen.extend(number());
                    assert!(start.elapsed() < Duration::from_secs(5), "{name}, {what}: ждали {want}, показано {seen:?}");
                    thread::sleep(Duration::from_millis(1));
                }
                thread::sleep(Duration::from_millis(60));
                assert_eq!(number().unwrap_or(want), want, "{name}, {what}: дальше");
            };
            wait(&player, "идёт", |now| now.time > 0.5);
            player.tell(Order::Toggle);
            wait(&player, "пауза", |now| !now.playing);
            thread::sleep(Duration::from_millis(150));
            let mut at = number().unwrap();
            for by in [1, 1, 1, -1, -1, -1, -1, -1, 1, 1, 10, -10, -1, -30, 1] {
                player.tell(Order::Step(by));
                at = (at + by).max(0);
                reach(at, &format!("{by:+}"));
            }
            player.tell(Order::Seek(2.51));
            let at = (2.51 * fps as f64) as i32;
            reach(at, "перемотка");
            player.tell(Order::Step(-1));
            reach(at - 1, "после перемотки");
            player.tell(Order::Seek(3.9));
            player.tell(Order::Toggle);
            wait(&player, "конец", |now| !now.playing && now.time > 3.95);
            player.tell(Order::Step(-1));
            reach(fps as i32 * 4 - 2, "с конца");
            drop(player);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn digits(f: &ColorImage) -> i32 {
        let [w, h] = f.size;
        (0..8).filter(|k| f[(w * (2 * k + 1) / 16, h * 19 / 20)].g() > 128).map(|k| 1 << k).sum()
    }

    #[test]
    fn cuts_and_strips() {
        let dir = std::env::temp_dir().join(format!("viewer-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("1.mp4");
        film(&path, [320, 240], 30, 5, 0).unwrap();
        let before = std::fs::read(&path).unwrap();
        let at = |n: i32| n as f64 / 30.0 + 0.0005;
        let numbers = |path: &Path, center: f64| {
            let reel = read_reel(path, center, &|| false).unwrap();
            (reel.frames.iter().map(|(t, f)| ((t * 30.0).round() as i32, digits(f))).collect::<Vec<_>>(), reel.first, reel.last)
        };
        assert_eq!(numbers(&path, at(70)), ((47..=95).map(|n| (n, n)).collect(), false, false));
        assert_eq!(numbers(&path, at(3)), ((0..=28).map(|n| (n, n)).collect(), true, false));
        assert_eq!(numbers(&path, at(149)).0.last(), Some(&(149, 149)));
        let side = dir.join("side.mp4");
        film(&side, [320, 240], 30, 1, 90).unwrap();
        let reel = read_reel(&side, 0.0, &|| false).unwrap();
        let f = &reel.frames[0].1;
        let [w, h] = f.size;
        assert!(w * 4 == h * 3 && close(f[(w - 4, 4)], [0, 0, 0]) && close(f[(30, 4)], [255, 0, 0]), "{:?} {:?} {:?}", f.size, f[(w - 4, 4)], f[(30, 4)]);
        for (a, b) in [(40, 60), (0, 20), (100, 149)] {
            let copy = clip::save(&path, at(a), at(b)).unwrap();
            let player = Player::new(&copy, 0.0, &Context::default());
            wait(&player, "первый кадр", |now| now.frame.is_some());
            let (first, length) = { let now = player.now.lock().unwrap(); (digits(now.frame.as_ref().unwrap()), now.length) };
            let a = (clip::start(&path, at(a)).unwrap() * 30.0).round() as i32;
            assert!(first == a && (length - (b - a + 1) as f64 / 30.0).abs() < 0.05, "{a}: {first}, {length}");
            wait(&player, "конец", |now| !now.playing && now.time > 0.3);
            let last = digits(player.now.lock().unwrap().frame.as_ref().unwrap());
            assert!((last - b).abs() <= 1, "{b}: {last}");
            drop(player);
            let again = clip::save(&copy, at(5), at(10)).unwrap();
            println!("{a}..{b}: {:?}\n{:?}", numbers(&copy, 0.2), numbers(&again, 0.0));
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(clip::save(&path.with_file_name("нет.mp4"), 0.0, 1.0).is_err());
        for cut in [30, 5000, before.len() / 2, before.len() - 400] {
            std::fs::write(dir.join("bad.mp4"), &before[..cut]).unwrap();
            assert!(clip::save(&dir.join("bad.mp4"), 1.0, 2.0).is_err(), "{cut}");
        }
        assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".tmp")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shows_time() {
        assert_eq!([0.0, 9.9, 75.0, 3725.0].map(clock), ["0:00", "0:09", "1:15", "1:02:05"]);
    }

    #[test]
    #[ignore]
    fn big_film() {
        let path = PathBuf::from(std::env::var("VIEWER_FILM").expect("VIEWER_FILM: видео для проверки"));
        if !path.exists() {
            film(&path, [3840, 2160], 60, 6, 0).unwrap();
        }
        let ctx = Context::default();
        let start = Instant::now();
        let reel = read_reel(&path, 3.3, &|| false).unwrap();
        println!("strip of {} in {:?}", reel.frames.len(), start.elapsed());
        let start = Instant::now();
        let player = Player::new(&path, 0.0, &ctx);
        player.tell(Order::Fit(vec2(2560.0, 1440.0)));
        wait(&player, "первый кадр", |now| now.frame.is_some());
        let first = start.elapsed();
        let (mut frames, start) = (0, Instant::now());
        while start.elapsed() < Duration::from_secs(4) {
            frames += player.now.lock().unwrap().frame.take().is_some() as u32;
            thread::sleep(Duration::from_millis(1));
        }
        println!("first frame {first:?}, {} frames per second, time {:.2}", frames / 4, player.now.lock().unwrap().time);
    }

    #[test]
    fn plays_in_the_viewer() {
        let dir = std::env::temp_dir().join(format!("viewer-player-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["1.mp4", "2.mp4"] {
            film(&dir.join(name), [320, 240], 30, 8, 0).unwrap();
        }
        let ctx = Context::default();
        let mut app = App::new(&ctx, dir.clone(), None, 160.0);
        app.mute = true;
        let start = Instant::now();
        let step = |app: &mut App, keys: &[(Key, Modifiers)]| {
            let events = keys.iter().map(|&(key, modifiers)| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }).collect();
            let modifiers = keys.first().map_or(Modifiers::NONE, |k| k.1);
            let _ = ctx.run(RawInput { modifiers, events, time: Some(start.elapsed().as_secs_f64()), screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 800.0))), max_texture_side: Some(8192), ..Default::default() }, |ctx| app.frame(ctx));
            thread::sleep(Duration::from_millis(10));
        };
        let until = |app: &mut App, what: &str, ready: &dyn Fn(&App) -> bool| {
            let from = Instant::now();
            while !ready(app) {
                assert!(from.elapsed() < Duration::from_secs(15), "{what}");
                step(app, &[]);
            }
        };
        let now = |app: &App| app.player.as_ref().map(|p| { let n = p.now.lock().unwrap(); (n.playing, n.time) });
        until(&mut app, "папка", &|a| a.scan.is_none() && !a.folders.is_empty());
        app.view(true);
        until(&mut app, "идёт сам", &|a| now(a).is_some_and(|n| n.0 && n.1 > 0.1) && a.player.as_ref().unwrap().texture.is_some());
        app.toggle_video(&dir.join("1.mp4"), &ctx);
        until(&mut app, "пауза", &|a| now(a).is_some_and(|n| !n.0));
        let at = now(&app).unwrap().1;
        let press = |app: &mut App, key, modifiers| step(app, &[(key, modifiers)]);
        press(&mut app, Key::ArrowRight, Modifiers::SHIFT);
        until(&mut app, "на 5 секунд", &|a| now(a).is_some_and(|n| (n.1 - at - 5.0).abs() < 0.2));
        assert_eq!(app.selected, 0);
        press(&mut app, Key::Comma, Modifiers::NONE);
        until(&mut app, "кадр назад", &|a| now(a).is_some_and(|n| !n.0 && (n.1 - at - 5.0).abs() < 0.3));
        until(&mut app, "лента кадров", &|a| !a.player.as_ref().unwrap().strip.frames.is_empty());
        press(&mut app, Key::S, Modifiers::NONE);
        until(&mut app, "снимок", &|a| a.folders[0].photos.len() == 3);
        let frame = now(&app).unwrap().1;
        let shot = app.folders[0].photos[1].path.clone();
        let photo = crate::image::full(&shot, 0, None).unwrap();
        assert_eq!((photo.size, digits(&photo)), ([320, 240], (frame * 30.0 + 0.05) as i32 & 255));
        assert!(app.player.is_some() && app.selected == 0);
        let film_date = crate::image::date(None, &dir.join("1.mp4"));
        let decoder = crate::image::Decoder::new().unwrap();
        assert!(film_date.taken && crate::image::date(Some(&decoder), &shot).text == film_date.text, "{}", film_date.text);
        app.save_clip([0.0, 1.0], &ctx);
        until(&mut app, "отрезок", &|a| a.folders[0].photos.len() == 4);
        let clip = app.folders[0].photos[1].path.clone();
        assert_eq!(app.selected_path(), Some(clip.clone()));
        app.player = None;
        app.forget(&[shot.clone(), clip.clone()].into());
        [shot, clip].iter().for_each(|p| assert!((0..200).any(|_| std::fs::remove_file(p).is_ok() || { thread::sleep(Duration::from_millis(10)); false })));
        app.selected = 0;
        app.toggle_video(&dir.join("1.mp4"), &ctx);
        until(&mut app, "снова", &|a| now(a).is_some_and(|n| n.0));
        app.player.as_ref().unwrap().tell(Order::Toggle);
        until(&mut app, "снова пауза", &|a| now(a).is_some_and(|n| !n.0));
        press(&mut app, Key::Space, Modifiers::NONE);
        until(&mut app, "дальше", &|a| now(a).is_some_and(|n| n.0));
        assert!(!app.folders[0].photos[0].starred);
        press(&mut app, Key::ArrowRight, Modifiers::NONE);
        until(&mut app, "следующее", &|a| a.player.is_none());
        assert_eq!(app.selected, 1);
        std::fs::remove_file(dir.join("1.mp4")).unwrap();
        press(&mut app, Key::Space, Modifiers::NONE);
        until(&mut app, "второе", &|a| now(a).is_some_and(|n| n.0));
        app.asking = Some(vec![dir.join("2.mp4")]);
        until(&mut app, "перед удалением", &|a| a.player.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
