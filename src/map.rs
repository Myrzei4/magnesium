use crate::{
    image,
    lang::{tf, tr},
    look, App,
};
use eframe::egui::*;
use std::{collections::{HashMap, HashSet}, path::Path, sync::mpsc, thread};
use windows::{
    core::{w, Error, Result, HSTRING, PCWSTR},
    Win32::Networking::WinHttp::*,
};

const ZOOM: u32 = 14;
const SIDE: f64 = 256.0;
type Tile = (u32, u32);
type Loaded = (Tile, Option<ColorImage>);

pub struct Map {
    pub on: bool,
    tiles: HashMap<Tile, Option<TextureHandle>>,
    asked: HashSet<Tile>,
    pipe: (mpsc::Sender<Loaded>, mpsc::Receiver<Loaded>),
}

impl Default for Map {
    fn default() -> Self {
        Self { on: false, tiles: HashMap::new(), asked: HashSet::new(), pipe: mpsc::channel() }
    }
}

struct Handle(*mut std::ffi::c_void);

impl Handle {
    fn new(raw: *mut std::ffi::c_void) -> Result<Self> {
        if raw.is_null() { Err(Error::from_thread()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub fn fetch(host: &str, path: &str, most: usize) -> Result<Vec<u8>> {
    unsafe {
        let session = Handle::new(WinHttpOpen(&HSTRING::from(concat!("Magnesium/", env!("CARGO_PKG_VERSION"))), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 20_000)?;
        let server = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(server.0, w!("GET"), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let (mut status, mut size) = (0u32, 4);
        WinHttpQueryHeaders(request.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(), Some((&raw mut status).cast()), &mut size, std::ptr::null_mut())?;
        let (mut out, mut block) = (vec![], vec![0; 64 << 10]);
        loop {
            let mut n = 0;
            WinHttpReadData(request.0, block.as_mut_ptr().cast(), block.len() as u32, &mut n)?;
            out.extend_from_slice(&block[..n as usize]);
            if status != 200 || out.len() > most {
                return Err(windows::Win32::Foundation::E_FAIL.into());
            }
            if n == 0 {
                return Ok(out);
            }
        }
    }
}

fn load(tile: Tile, cache: Option<&Path>) -> Option<ColorImage> {
    let decoder = image::Decoder::new().ok()?;
    let file = cache.map(|c| c.join(format!("{ZOOM}-{}-{}.png", tile.0, tile.1)));
    if let Some(photo) = file.as_ref().and_then(|f| decoder.read(&std::fs::read(f).ok()?, 256).ok()) {
        return Some(photo);
    }
    let bytes = fetch("tile.openstreetmap.org", &format!("/{ZOOM}/{}/{}.png", tile.0, tile.1), 2 << 20).ok()?;
    let photo = decoder.read(&bytes, 256).ok()?;
    if let Some(file) = file {
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, &bytes);
    }
    Some(photo)
}

fn project([lat, lon]: [f64; 2]) -> [f64; 2] {
    let world = SIDE * (1u32 << ZOOM) as f64;
    let y = lat.clamp(-85.0511, 85.0511).to_radians().tan().asinh();
    [(lon + 180.0) / 360.0 * world, (1.0 - y / std::f64::consts::PI) / 2.0 * world]
}

impl App {
    pub fn place_field(&mut self, ui: &mut Ui, place: [f64; 2]) {
        let [lat, lon] = place;
        ui.add_space(12.0);
        ui.label(RichText::new(tr("Место съёмки")).small().color(look::muted()));
        let mut open = false;
        if self.map.on {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 160.0), Sense::click());
            self.draw_map(ui, rect, place);
            open = response.on_hover_cursor(CursorIcon::PointingHand).clicked();
        }
        let link = ui.add(Link::new(RichText::new(format!("{lat:.5}, {lon:.5}")).color(look::accent())));
        open |= link.on_hover_text(tr("Открыть карту в браузере")).clicked();
        if open {
            let address = format!("https://www.openstreetmap.org/?mlat={lat:.5}&mlon={lon:.5}#map=16/{lat:.5}/{lon:.5}");
            if let Err(e) = crate::files::open(&address) {
                self.say(Err(tf!("Не открылось: {}", e)));
            }
        }
    }

    fn draw_map(&mut self, ui: &Ui, rect: Rect, place: [f64; 2]) {
        while let Ok((tile, photo)) = self.map.pipe.1.try_recv() {
            let texture = photo.map(|p| ui.ctx().load_texture("map", p, TextureOptions::LINEAR));
            self.map.asked.remove(&tile);
            self.map.tiles.insert(tile, texture);
        }
        if self.map.tiles.len() > 200 {
            self.map.tiles.clear();
        }
        let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
        painter.rect_filled(rect, 0.0, look::raised());
        let [x, y] = project(place);
        let corner = [x - rect.width() as f64 / 2.0, y - rect.height() as f64 / 2.0];
        let last = (1i64 << ZOOM) - 1;
        let (mut wanted, mut lost) = (vec![], false);
        for ty in (corner[1] / SIDE).floor() as i64..=((corner[1] + rect.height() as f64) / SIDE).floor() as i64 {
            for tx in (corner[0] / SIDE).floor() as i64..=((corner[0] + rect.width() as f64) / SIDE).floor() as i64 {
                if !(0..=last).contains(&ty) {
                    continue;
                }
                let tile = (tx.rem_euclid(last + 1) as u32, ty as u32);
                match self.map.tiles.get(&tile) {
                    Some(Some(texture)) => {
                        let min = rect.min + vec2((tx as f64 * SIDE - corner[0]) as f32, (ty as f64 * SIDE - corner[1]) as f32);
                        painter.image(texture.id(), Rect::from_min_size(min, Vec2::splat(SIDE as f32)), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
                    }
                    Some(None) => lost = true,
                    None => if self.map.asked.insert(tile) { wanted.push(tile) },
                }
            }
        }
        if lost {
            painter.text(rect.center_top() + vec2(0.0, 16.0), Align2::CENTER_TOP, tr("Карта не загрузилась"), FontId::proportional(12.0), look::secondary());
        }
        painter.circle(rect.center(), 7.0, look::accent(), Stroke::new(2.0_f32, Color32::WHITE));
        let credit = painter.layout_no_wrap("© OpenStreetMap".into(), FontId::proportional(10.0), Color32::from_gray(40));
        let area = Rect::from_min_max(rect.max - credit.size() - vec2(6.0, 2.0), rect.max);
        painter.rect_filled(area, 0.0, Color32::from_white_alpha(200));
        painter.galley(area.min + vec2(3.0, 1.0), credit, Color32::from_gray(40));
        if wanted.is_empty() {
            return;
        }
        let (tx, ctx) = (self.map.pipe.0.clone(), ui.ctx().clone());
        let cache = self.store.as_ref().map(|s| s.with_file_name("map"));
        thread::spawn(move || {
            for tile in wanted {
                let _ = tx.send((tile, load(tile, cache.as_deref())));
                ctx.request_repaint();
            }
        });
    }

    pub fn retry_map(&mut self) {
        self.map.tiles.retain(|_, t| t.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_on_the_map() {
        let tile = |place| project(place).map(|v| (v / SIDE) as u32);
        assert_eq!((tile([0.0, 0.0]), tile([52.2297, 21.0122])), ([8192, 8192], [9148, 5394]));
        assert_eq!(tile([89.0, -180.0]), [0, 0]);
    }

    #[test]
    fn waiting_is_not_a_failure() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, std::path::PathBuf::new(), None, 160.0);
        app.map.on = true;
        app.map.asked = (0..25).map(|i| (9146 + i % 5, 5392 + i / 5)).collect();
        let lost = |app: &mut App| {
            let out = ctx.run(RawInput::default(), |ctx| drop(CentralPanel::default().show(ctx, |ui| app.place_field(ui, [52.2297, 21.0122]))));
            out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == tr("Карта не загрузилась")))
        };
        assert!(!lost(&mut app));
        app.map.pipe.0.send(((9148, 5394), None)).unwrap();
        assert!(lost(&mut app));
    }

    #[test]
    #[ignore]
    fn follows_github_to_the_file() {
        let list = fetch("github.com", "/cli/cli/releases/download/v2.0.0/gh_2.0.0_checksums.txt", 1 << 20).unwrap();
        assert!(String::from_utf8(list).unwrap().contains("gh_2.0.0_windows_amd64.zip"));
        assert!(fetch("github.com", "/cli/cli/releases/download/v2.0.0/none.txt", 1 << 20).is_err());
    }

    #[test]
    #[ignore]
    fn loads_a_real_tile() {
        let photo = load((9148, 5394), None).unwrap();
        assert_eq!(photo.size, [256, 256]);
    }
}
