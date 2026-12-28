use crate::{import, import::Source, App, Offer};
use crate::lang::tf;
use eframe::egui::Context;
use std::{
    fs::File,
    os::windows::io::AsRawHandle,
    sync::{
        atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering::SeqCst},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::Duration,
};
use windows::{
    core::w,
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM},
        System::IO::CancelIoEx,
        UI::WindowsAndMessaging::*,
    },
};

static CHANGES: AtomicU64 = AtomicU64::new(1);
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static HELD: Mutex<Vec<Arc<Held>>> = Mutex::new(vec![]);
static SCREEN: OnceLock<Context> = OnceLock::new();

pub struct Held {
    file: Mutex<Option<File>>,
    handle: isize,
    note: isize,
    pub stop: AtomicBool,
    pub ended: AtomicBool,
}

impl Held {
    pub fn new(file: File) -> Arc<Self> {
        let handle = HANDLE(file.as_raw_handle());
        let window = WINDOW.load(SeqCst);
        let ask = DEV_BROADCAST_HANDLE { dbch_size: size_of::<DEV_BROADCAST_HANDLE>() as u32, dbch_devicetype: DBT_DEVTYP_HANDLE.0, dbch_handle: handle, ..Default::default() };
        let note = if window == 0 { None } else { unsafe { RegisterDeviceNotificationW(HANDLE(window as _), (&raw const ask).cast(), DEVICE_NOTIFY_WINDOW_HANDLE) }.ok() };
        let held = Arc::new(Self {
            file: Mutex::new(Some(file)),
            handle: handle.0 as isize,
            note: note.map_or(0, |n| n.0 as isize),
            stop: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        });
        if held.note != 0 {
            HELD.lock().unwrap().push(held.clone());
        }
        held
    }

    pub fn handle(&self) -> HANDLE {
        HANDLE(self.handle as _)
    }

    pub fn cancel(&self) {
        self.stop.store(true, SeqCst);
        if let Some(file) = &*self.file.lock().unwrap() {
            let _ = unsafe { CancelIoEx(HANDLE(file.as_raw_handle()), None) };
        }
    }

    fn release(&self) {
        for _ in 0..200 {
            self.cancel();
            if self.ended.load(SeqCst) {
                self.file.lock().unwrap().take();
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn forget(&self) {
        if self.note != 0 {
            let _ = unsafe { UnregisterDeviceNotification(HDEVNOTIFY(self.note as _)) };
            HELD.lock().unwrap().retain(|h| h.note != self.note);
        }
    }
}

unsafe extern "system" fn listen(window: HWND, message: u32, what: WPARAM, about: LPARAM) -> LRESULT {
    if message != WM_DEVICECHANGE {
        return DefWindowProcW(window, message, what, about);
    }
    let what = what.0 as u32;
    if what == DBT_DEVICEQUERYREMOVE {
        let head = about.0 as *const DEV_BROADCAST_HDR;
        if !head.is_null() && (*head).dbch_devicetype == DBT_DEVTYP_HANDLE {
            let note = (*about_handle(about)).dbch_hdevnotify.0 as isize;
            let held = HELD.lock().unwrap().iter().find(|h| h.note == note).cloned();
            if let Some(held) = held {
                held.release();
                crate::video::let_go();
            }
        }
    } else {
        CHANGES.fetch_add(1, SeqCst);
        if let Some(ctx) = SCREEN.get() {
            ctx.request_repaint();
        }
    }
    LRESULT(1)
}

fn about_handle(about: LPARAM) -> *const DEV_BROADCAST_HANDLE {
    about.0 as *const _
}

pub fn start(ctx: &Context) {
    let _ = SCREEN.set(ctx.clone());
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || unsafe {
        let class = WNDCLASSW { lpfnWndProc: Some(listen), lpszClassName: w!("ViewerDevices"), ..Default::default() };
        RegisterClassW(&class);
        let window = CreateWindowExW(WINDOW_EX_STYLE(0), class.lpszClassName, None, WS_OVERLAPPED, 0, 0, 0, 0, None, None, None, None);
        WINDOW.store(window.as_ref().map_or(0, |w| w.0 as isize), SeqCst);
        let _ = tx.send(());
        let mut message = MSG::default();
        while window.is_ok() && GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    });
    let _ = rx.recv();
}

#[derive(Default)]
pub struct Devices {
    pub found: Option<Vec<Source>>,
    seen: u64,
    since: Option<f64>,
    looking: Option<mpsc::Receiver<(Vec<Source>, bool)>>,
}

impl App {
    pub fn watch_devices(&mut self, ctx: &Context) {
        if !self.watching {
            return;
        }
        let news = self.devices.looking.as_ref().map(|rx| rx.try_recv());
        if let Some(Ok((sources, alive))) = news {
            self.devices.looking = None;
            if let (Some(old), false) = (&self.devices.found, self.alone) {
                if let Some(new) = sources.iter().find(|s| !old.contains(s)) {
                    let text = tf!("Подключено: {}", new.name);
                    self.offer = Some((text.clone(), Offer::Import(new.clone())));
                    self.say(Ok(text));
                }
            }
            self.devices.found = Some(sources);
            if alive {
                self.watch(ctx);
            }
        } else if let Some(Err(mpsc::TryRecvError::Disconnected)) = news {
            self.devices.looking = None;
        }
        let (now, changes) = (ctx.input(|i| i.time), CHANGES.load(SeqCst));
        if changes != self.devices.seen {
            (self.devices.seen, self.devices.since) = (changes, Some(now));
        }
        let Some(since) = self.devices.since else { return };
        if now - since < 1.0 || self.devices.looking.is_some() {
            return ctx.request_repaint_after_secs(0.3);
        }
        self.devices.since = None;
        let (tx, rx) = mpsc::channel();
        self.devices.looking = Some(rx);
        let (root, ctx) = (self.root.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send((import::sources(&root), root.is_dir()));
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};

    #[test]
    fn lets_the_drive_go() {
        start(&Context::default());
        let dir = std::env::temp_dir().join(format!("viewer-eject-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let alone = || OpenOptions::new().read(true).share_mode(0).custom_flags(0x0200_0000).open(&dir).is_ok();
        let watch = crate::watch::Watch::new(&dir, true, &Default::default(), &Context::default()).unwrap();
        let note = HELD.lock().unwrap().iter().map(|h| h.note).max().expect("Windows не взяла папку под наблюдение");
        assert!(!alone());
        let ask = DEV_BROADCAST_HANDLE { dbch_size: size_of::<DEV_BROADCAST_HANDLE>() as u32, dbch_devicetype: DBT_DEVTYP_HANDLE.0, dbch_hdevnotify: HDEVNOTIFY(note as _), ..Default::default() };
        unsafe { SendMessageW(HWND(WINDOW.load(SeqCst) as _), WM_DEVICECHANGE, Some(WPARAM(DBT_DEVICEQUERYREMOVE as usize)), Some(LPARAM(&raw const ask as isize))) };
        assert!(alone(), "папка осталась занятой");
        assert!(watch.finished());
        drop(watch);
        assert!(HELD.lock().unwrap().iter().all(|h| h.note != note));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
