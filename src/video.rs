use crate::{
    files, fit,
    lang::tr,
    look::{self, icon},
    library, shell, App, Offer,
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

#[derive(Clone, Copy)]
enum Order {
    Toggle,
    Seek(f64),
    Step(i32),
    Volume(f64),
    Fit(Vec2),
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
    texture: Option<TextureHandle>,
    wanted: Vec2,
    target: Option<(f64, f64)>,
    moved: f64,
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
    let (mut shown, mut times) = (0.0, vec![]);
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
        Self { path: path.to_owned(), orders: tx, now, thread: Some(thread), texture: None, wanted: Vec2::ZERO, target: None, moved: ctx.input(|i| i.time) }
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
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

impl App {
    pub fn mind_player(&mut self, ctx: &Context) {
        let Some(player) = &self.player else { return };
        let away = !self.viewing || self.show.is_some() || self.asking.is_some() || self.rename.is_some() || self.transfer.is_some() || self.selected_path().as_ref() != Some(&player.path);
        let closed = player.now.lock().unwrap().closed.take();
        if let Some(Err(_)) = &closed {
            let text = tr("Windows не может проиграть это видео здесь. Возможно, поможет другой проигрыватель").to_owned();
            let path = player.path.clone();
            self.say(Err(text.clone()));
            self.offer = Some((text, Offer::Player(path)));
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
        } else if response.clicked() {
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
            ui.label(RichText::new(clock(at)).color(look::secondary()));
            ui.add_space(6.0);
            ui.spacing_mut().slider_width = (area.width() - 400.0).clamp(80.0, 520.0);
            ui.visuals_mut().slider_trailing_fill = true;
            let line = ui.add(Slider::new(&mut at, 0.0..=length.max(0.1)).show_value(false));
            line.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, tr("Перемотка")));
            if line.changed() {
                player.seek(at, clock_now);
            }
            line.on_hover_text(tr("Shift и стрелки: на 5 секунд"));
            ui.add_space(6.0);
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
            ui.add_space(6.0);
        });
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
