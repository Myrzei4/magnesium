use crate::{
    lang::{tf, tr},
    look::{self, icon},
    map::fetch,
    setup, App,
};
use eframe::egui::{Context, ViewportCommand};
use std::{path::PathBuf, sync::{mpsc, Mutex}, thread};
use windows::Win32::Security::Cryptography::*;

const REPO: &str = "Myrzei4/magnesium";
const KEY: &str = "0ece663fa7b880bdafb65d7aff02037f891b6ec059974d8203910b7989a07c01edb67bf9b5c8696708497c3bc30679f3139512fda1014bd0c822adb2e0fd3013";
pub static RESTART: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    version: String,
    hash: String,
}

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Asking(mpsc::Receiver<Result<Option<Release>, String>>),
    Latest,
    Found(Release),
    Loading(Release, mpsc::Receiver<Result<PathBuf, String>>),
    Done(Release, PathBuf),
    Failed(String),
}

#[derive(Default)]
pub struct Update {
    pub on: Option<bool>,
    pub day: String,
    pub tried: String,
    pub hidden: bool,
    pub state: State,
}

fn bytes(hex: &str) -> Option<Vec<u8>> {
    hex.is_ascii().then(|| hex.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect())?
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.ok().unwrap();
    out
}

fn signed(text: &str, signature: &[u8], key: &str) -> bool {
    let mut blob = [&BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes()[..], &32u32.to_le_bytes()].concat();
    blob.extend(bytes(key).unwrap_or_default());
    let mut handle = BCRYPT_KEY_HANDLE::default();
    unsafe {
        if BCryptImportKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, None, BCRYPT_ECCPUBLIC_BLOB, &mut handle, &blob, 0).is_err() {
            return false;
        }
        let good = BCryptVerifySignature(handle, None, &sha256(text.as_bytes()), signature, BCRYPT_FLAGS(0)).is_ok();
        let _ = BCryptDestroyKey(handle);
        good
    }
}

fn number(version: &str) -> Option<[u32; 3]> {
    let parts: Option<Vec<u32>> = version.split('.').map(|p| p.parse().ok()).collect();
    parts?.try_into().ok()
}

fn read(text: &str, key: &str) -> Option<Release> {
    let mut lines = text.lines().map(str::trim);
    let (version, hash, signature) = (lines.next()?, lines.next()?, bytes(lines.next()?)?);
    number(version)?;
    signed(&format!("Magnesium {version} {hash}"), &signature, key).then(|| Release { version: version.into(), hash: hash.into() })
}

fn newer(release: &Release, than: &str) -> bool {
    number(&release.version) > number(than)
}

fn get(path: &str, most: usize) -> Option<Vec<u8>> {
    fetch("github.com", &format!("/{REPO}/releases/{path}"), most).ok()
}

fn ask() -> Result<Option<Release>, String> {
    let text = get("latest/download/latest.txt", 4096).ok_or_else(|| tr("Не удалось проверить обновления. Попробуйте позже").to_owned())?;
    let release = read(&String::from_utf8_lossy(&text), KEY).ok_or_else(|| tr("Обновление не прошло проверку подписи, оно не установлено").to_owned())?;
    Ok(newer(&release, env!("CARGO_PKG_VERSION")).then_some(release))
}

fn bring(release: &Release) -> Result<PathBuf, String> {
    let data = get(&format!("download/v{}/magnesium.exe", release.version), 100 << 20).ok_or_else(|| tr("Обновление не скачалось. Попробуйте позже").to_owned())?;
    if bytes(&release.hash).as_deref() != Some(&sha256(&data)) {
        return Err(tr("Обновление не прошло проверку подписи, оно не установлено").into());
    }
    let exe = std::env::current_exe().map_err(|e| tf!("Не обновлено: {}", e))?;
    setup::swap(&exe, &data).map_err(|e| tf!("Не обновлено: {}", e))?;
    Ok(exe)
}

fn start<T: Send + 'static>(ctx: &Context, work: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
    let ((tx, rx), ctx) = (mpsc::channel(), ctx.clone());
    thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    rx
}

impl App {
    pub fn check_update(&mut self, ctx: &Context) {
        self.update.hidden = false;
        self.update.state = State::Asking(start(ctx, ask));
    }

    pub fn load_update(&mut self, ctx: &Context) {
        if let State::Found(release) = std::mem::take(&mut self.update.state) {
            let wanted = release.clone();
            self.update.hidden = false;
            self.update.state = State::Loading(release, start(ctx, move || bring(&wanted)));
        }
    }

    pub fn update_about(&self) -> Option<String> {
        Some(match &self.update.state {
            State::Idle => return None,
            State::Asking(_) => tr("Проверяю обновления…").into(),
            State::Latest => tr("У вас последняя версия").into(),
            State::Found(r) => tf!("Вышла версия {}", r.version),
            State::Loading(r, _) => tf!("Скачиваю версию {}…", r.version),
            State::Done(r, _) => tf!("Версия {} готова", r.version),
            State::Failed(e) => e.clone(),
        })
    }

    pub fn receive_update(&mut self, ctx: &Context) {
        let lost = || Err(tr("ошибка в программе").to_owned());
        self.update.state = match std::mem::take(&mut self.update.state) {
            State::Asking(rx) => match rx.try_recv().or_else(|e| if e == mpsc::TryRecvError::Empty { Err(()) } else { Ok(lost().map(|_: ()| None)) }) {
                Err(()) => State::Asking(rx),
                Ok(Err(e)) => State::Failed(e),
                Ok(Ok(found)) => {
                    self.update.day = crate::safety::today()[..10].to_owned();
                    found.map_or(State::Latest, State::Found)
                }
            },
            State::Loading(release, rx) => match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => State::Loading(release, rx),
                Ok(Ok(exe)) => State::Done(release, exe),
                failed => {
                    let e = failed.unwrap_or_else(|_| lost().map(|_: ()| PathBuf::new())).unwrap_err();
                    self.say(Err(e.clone()));
                    State::Failed(e)
                }
            },
            other => other,
        };
        if self.update.on != Some(true) || !matches!(self.update.state, State::Idle | State::Latest | State::Failed(_)) {
            return;
        }
        let today = &crate::safety::today()[..10];
        if self.update.day != today && self.update.tried != today {
            self.update.tried = today.into();
            self.check_update(ctx);
        }
    }

    pub fn update_line(&mut self, ctx: &Context) {
        if self.alone || self.update.hidden {
            return;
        }
        let title = self.update_about().unwrap_or_default();
        match &self.update.state {
            State::Found(_) => {
                let (open, close) = look::strip(ctx, "update", icon::UPDATE, &title, "", tr("Обновить"), tr("Скрыть до завтра"));
                self.update.hidden = close;
                if open {
                    self.load_update(ctx);
                }
            }
            State::Loading(..) => drop(look::strip(ctx, "update", icon::UPDATE, &title, "", "", "")),
            State::Done(_, exe) if self.job.is_none() && self.transfer.is_none() && self.packing.is_none() && self.repair.is_none() && self.import.is_none() && self.asking.is_none() => {
                *RESTART.lock().unwrap() = Some(exe.clone());
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            State::Done(..) => drop(look::strip(ctx, "update", icon::UPDATE, &title, tr("Откроется сама, когда закончится текущая работа"), "", "")),
            _ if self.update.on.is_none() => {
                let (yes, no) = look::strip(ctx, "update", icon::UPDATE, tr("Проверять обновления раз в день?"), tr("Только на github.com, фото не отправляются"), tr("Проверять"), tr("Не проверять"));
                if yes || no {
                    self.update.on = Some(yes);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANOTHER: &str = "76820595c9562ed1b9dd805f028226aec9572037d4c1cfc20e62b70adc811ac6c4434a8c048c3b0ef56c2b04318dd301ce8bc2e14d481d713664528fced5f775";
    const LATEST: &str = "0.10.0\nbed48b44066883c10714d14715a668ac482884f8aaf10d84bce58c6b88ffa8a9\neeb4257efa3db800f5b71134a026145e8e92a4fbf361af39cce9c0e6ca6e18dd092426d9b786baadef03db1e964054f690eb58577902af5aa8b93488f412d929\n";

    #[test]
    fn only_a_signed_newer_version_is_taken() {
        let release = read(LATEST, ANOTHER).unwrap();
        assert_eq!(release, Release { version: "0.10.0".into(), hash: "bed48b44066883c10714d14715a668ac482884f8aaf10d84bce58c6b88ffa8a9".into() });
        assert_eq!(["0.2.0", "0.9.9", "0.10.0", "1.0.0"].map(|v| newer(&release, v)), [true, true, false, false]);
        assert_eq!(bytes(&release.hash).unwrap(), sha256(b"new program"));
        assert!(read(LATEST, KEY).is_none());
        for bad in [LATEST.replace("0.10.0", "0.11.0"), LATEST.replacen(&release.hash[..2], "00", 1), LATEST.replace("0.10.0", "x"), "0.10.0\n".into(), "<html>\nnot\nfound".into(), "0.10.0\n12\nя".into()] {
            assert!(read(&bad, ANOTHER).is_none(), "{bad}");
        }
    }

    #[test]
    fn nothing_is_asked_without_consent() {
        let ctx = Context::default();
        let mut app = App::new(&ctx, PathBuf::new(), None, 160.0);
        for on in [None, Some(false)] {
            app.update.on = on;
            app.receive_update(&ctx);
            assert!(matches!(app.update.state, State::Idle));
        }
    }
}
