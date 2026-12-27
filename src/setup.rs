use crate::{
    image::known_folder,
    lang::{tf, tr},
    library,
};
use std::{
    fs,
    io::{self, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    core::{Interface, HSTRING, PCWSTR},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR},
        System::{Com::*, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const NAME: &str = "Magnesium";
const FORMER: &str = "Viewer";

type Value = (String, String, String);

#[derive(Clone)]
pub enum State {
    Missing,
    Other,
    Ready,
    Failed(String),
}

struct Places {
    name: &'static str,
    dir: PathBuf,
    menu: PathBuf,
    desktop: PathBuf,
    registry: String,
}

impl Places {
    fn real(name: &'static str) -> Option<Self> {
        Some(Self {
            name,
            dir: known_folder(&FOLDERID_UserProgramFiles)?.join(name),
            menu: known_folder(&FOLDERID_Programs)?,
            desktop: known_folder(&FOLDERID_Desktop)?,
            registry: "Software".into(),
        })
    }

    fn exe(&self) -> PathBuf {
        self.dir.join(format!("{}.exe", self.name.to_lowercase()))
    }

    fn old_exe(&self) -> PathBuf {
        beside(&self.exe(), "old")
    }

    fn links(&self) -> [PathBuf; 2] {
        [&self.menu, &self.desktop].map(|d| d.join(format!("{}.lnk", self.name)))
    }

    fn kind(&self) -> String {
        format!("{}.Photo", self.name)
    }

    fn keys(&self) -> [String; 3] {
        [format!("Classes\\{}", self.kind()), self.name.into(), format!("Microsoft\\Windows\\CurrentVersion\\Uninstall\\{}", self.name)].map(|k| format!("{}\\{k}", self.registry))
    }

    fn shared(&self) -> Vec<Value> {
        let root = &self.registry;
        let mut all = vec![(format!("{root}\\RegisteredApplications"), self.name.into(), format!("{root}\\{}\\Capabilities", self.name))];
        all.extend(library::EXTENSIONS.iter().map(|e| (format!("{root}\\Classes\\.{e}\\OpenWithProgids"), self.kind(), String::new())));
        all
    }

    fn values(&self) -> Vec<Value> {
        let exe = self.exe().display().to_string();
        let [class, own, uninstall] = self.keys();
        let icon = format!("\"{exe}\",0");
        let mut all: Vec<Value> = [
            (class.clone(), "", tr("Фото")),
            (format!("{class}\\DefaultIcon"), "", &icon),
            (format!("{class}\\shell\\open\\command"), "", &format!("\"{exe}\" \"%1\"")),
            (format!("{own}\\Capabilities"), "ApplicationName", self.name),
            (format!("{own}\\Capabilities"), "ApplicationDescription", tr("Просмотр фотографий")),
            (format!("{own}\\Capabilities"), "ApplicationIcon", &icon),
            (uninstall.clone(), "DisplayName", self.name),
            (uninstall.clone(), "DisplayIcon", &exe),
            (uninstall.clone(), "DisplayVersion", env!("CARGO_PKG_VERSION")),
            (uninstall.clone(), "InstallLocation", &self.dir.display().to_string()),
            (uninstall, "UninstallString", &format!("\"{exe}\" --uninstall")),
        ].map(|(key, name, value)| (key, name.into(), value.into())).into();
        all.extend(library::EXTENSIONS.iter().map(|e| (format!("{own}\\Capabilities\\FileAssociations"), format!(".{e}"), self.kind())));
        all.extend(self.shared());
        all
    }
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code.is_ok() { Ok(()) } else { Err(io::Error::from_raw_os_error(code.0 as i32)) }
}

fn write((key, name, value): &Value) -> io::Result<()> {
    let text = HSTRING::from(value.as_str());
    let size = (text.len() as u32 + 1) * 2;
    check(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key.as_str()), &HSTRING::from(name.as_str()), REG_SZ.0, Some(text.as_ptr().cast()), size) })
}

fn gone(code: WIN32_ERROR) -> io::Result<()> {
    if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND].contains(&code) { Ok(()) } else { check(code) }
}

fn shortcut(at: &Path, exe: &Path) -> windows::core::Result<()> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(exe))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
    }
}

fn beside(exe: &Path, end: &str) -> PathBuf {
    exe.with_file_name(format!("{}-{end}.exe", exe.file_stem().unwrap_or_default().to_string_lossy()))
}

pub fn swap(exe: &Path, data: &[u8]) -> io::Result<()> {
    let (new, old) = (beside(exe, "new"), beside(exe, "old"));
    let written = fs::File::create(&new).and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()));
    if let Err(e) = written {
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    // Запущенный файл Windows не даёт перезаписать, но даёт переименовать.
    let moved = if exe.exists() { fs::rename(exe, &old) } else { Ok(()) };
    if let Err(e) = moved.and_then(|_| fs::rename(&new, exe)) {
        if !exe.exists() {
            let _ = fs::rename(&old, exe);
        }
        let _ = fs::remove_file(&new);
        return Err(e);
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

pub fn settle() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = beside(&exe, "old");
    if old.exists() {
        std::thread::spawn(move || (0..20).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(500));
            fs::remove_file(&old).is_ok()
        }));
    }
    if let Some(places) = Places::real(NAME).filter(|p| p.exe() == exe) {
        if read(&places.keys()[2], "DisplayVersion").as_deref() != Some(env!("CARGO_PKG_VERSION")) && places.values().iter().try_for_each(write).is_ok() {
            announce();
        }
    }
}

fn read(key: &str, name: &str) -> Option<String> {
    let (mut text, mut size) = ([0u16; 512], 1024);
    let code = unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
    code.is_ok().then(|| unsafe { PCWSTR(text.as_ptr()).to_string().ok() })?
}

fn install(places: &Places, former: &Places, from: &Path) -> io::Result<()> {
    let exe = places.exe();
    let (first, data) = (!exe.exists(), fs::read(from)?);
    fs::create_dir_all(&places.dir)?;
    swap(&exe, &data)?;
    let [menu, desktop] = places.links();
    shortcut(&menu, &exe)?;
    if first && (!former.exe().exists() || former.links()[1].exists()) {
        shortcut(&desktop, &exe)?;
    }
    places.values().iter().try_for_each(write)?;
    if former.exe().exists() {
        forget(former)?;
        let _ = fs::remove_file(former.old_exe());
        let _ = fs::remove_file(former.exe());
        let _ = fs::remove_dir(&former.dir);
    }
    Ok(())
}

fn forget(places: &Places) -> io::Result<()> {
    for link in places.links() {
        if link.exists() {
            fs::remove_file(link)?;
        }
    }
    for (key, name, _) in places.shared() {
        gone(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) })?;
    }
    for key in places.keys() {
        gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) })?;
    }
    Ok(())
}

pub fn bring_settings() {
    let place = |name| eframe::storage_dir(name).and_then(|d| Some(d.parent()?.to_owned()));
    if let (Some(former), Some(new)) = (place(FORMER), place(NAME)) {
        bring(&former, &new);
    }
}

fn bring(former: &Path, new: &Path) {
    if !new.exists() && former.exists() {
        let _ = fs::rename(former, new);
    }
}

fn announce() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

pub fn state() -> State {
    let (Some(places), Some(former), Ok(here)) = (Places::real(NAME), Places::real(FORMER), std::env::current_exe()) else { return State::Missing };
    let exe = places.exe();
    let same = || Some(fs::metadata(&exe).ok()?.len() == fs::metadata(&here).ok()?.len() && fs::read(&exe).ok()? == fs::read(&here).ok()?);
    match exe.exists() {
        false if former.exe().exists() => State::Other,
        false => State::Missing,
        true if here == exe || same() == Some(true) => State::Ready,
        true => State::Other,
    }
}

pub fn run() -> State {
    let result = Places::real(NAME).zip(Places::real(FORMER)).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)).and_then(|(places, former)| install(&places, &former, &std::env::current_exe()?));
    announce();
    match result {
        Ok(()) => State::Ready,
        Err(e) => State::Failed(e.to_string()),
    }
}

pub fn choose_default() -> io::Result<()> {
    // Не через explorer.exe: адрес с параметром он не понимает и открывает обычную папку.
    Ok(crate::files::open("ms-settings:defaultapps?registeredAppUser=Magnesium")?)
}

pub fn uninstall() {
    let Some(places) = Places::real(NAME) else { return };
    let result = forget(&places);
    announce();
    let (text, icon) = match &result {
        Ok(()) => (tr("Magnesium удалён. Фото, звёздочки и настройки остались на месте.").to_owned(), MB_ICONINFORMATION),
        Err(e) => (tf!("Magnesium удалён не полностью: {}", e), MB_ICONWARNING),
    };
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(NAME), icon) };
    let (exe, old) = (places.exe(), places.old_exe());
    let line = format!("/d /c ping -n 3 127.0.0.1 >nul & del /q \"{}\" \"{}\" & rmdir \"{}\"", exe.display(), old.display(), places.dir.display());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("cmd.exe").raw_arg(line).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_updates_and_leaves_nothing() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let dir = std::env::temp_dir().join(format!("viewer-setup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = format!("Software\\ViewerTest{}", std::process::id());
        let place = |name: &'static str| Places { name, dir: dir.join("Мои программы").join(name), menu: dir.join("menu"), desktop: dir.join("desktop"), registry: root.clone() };
        let (places, former) = (place(NAME), place(FORMER));
        let kind = &places.kind()[..];
        for d in [&places.menu, &places.desktop] {
            fs::create_dir_all(d).unwrap();
        }
        let new = dir.join("new.exe");
        fs::write(&new, "1").unwrap();
        let other = (format!("{root}\\Classes\\.jpg\\OpenWithProgids"), "Other.Photo".to_owned(), String::from("x"));
        write(&other).unwrap();
        install(&former, &places, &new).unwrap();
        assert!(former.exe().ends_with("viewer.exe") && former.links().iter().all(|l| l.exists()));
        install(&places, &former, &new).unwrap();
        assert!(!former.dir.exists() && former.links().iter().all(|l| !l.exists()) && read(&other.0, "Viewer.Photo").is_none());
        assert!(former.keys().iter().all(|k| read(k, "").is_none() && read(k, "DisplayName").is_none()));
        let exe = places.exe();
        assert_eq!(read(&format!("{root}\\Classes\\{kind}\\shell\\open\\command"), ""), Some(format!("\"{}\" \"%1\"", exe.display())));
        assert_eq!(read(&format!("{root}\\{NAME}\\Capabilities\\FileAssociations"), ".jpg").as_deref(), Some(kind));
        assert_eq!(read(&other.0, kind).as_deref(), Some(""));
        let links = || places.links().map(|l| l.exists());
        assert_eq!(links(), [true, true]);
        fs::remove_file(&places.links()[1]).unwrap();
        fs::write(&new, "2").unwrap();
        install(&places, &former, &new).unwrap();
        assert_eq!((fs::read_to_string(&exe).unwrap().as_str(), links(), fs::read_dir(&places.dir).unwrap().count()), ("2", [true, false], 1));
        assert!(install(&places, &former, &dir.join("нет.exe")).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "2");
        forget(&places).unwrap();
        forget(&places).unwrap();
        assert_eq!((links(), read(&other.0, kind), read(&other.0, &other.1).as_deref()), ([false, false], None, Some("x")));
        assert!(places.keys().iter().all(|k| read(k, "").is_none() && read(k, "DisplayName").is_none()));
        gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root)) }).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_swap_keeps_the_program() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("viewer-swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("magnesium.exe");
        fs::write(&exe, "1").unwrap();
        let busy = fs::OpenOptions::new().read(true).share_mode(0).open(&exe).unwrap();
        assert!(swap(&exe, b"2").is_err());
        drop(busy);
        assert_eq!((fs::read_to_string(&exe).unwrap().as_str(), fs::read_dir(&dir).unwrap().count()), ("1", 1));
        swap(&exe, b"2").unwrap();
        assert_eq!((fs::read_to_string(&exe).unwrap().as_str(), fs::read_dir(&dir).unwrap().count()), ("2", 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn settings_move_once() {
        let dir = std::env::temp_dir().join(format!("viewer-bring-{}", std::process::id()));
        let (old, new) = (dir.join(FORMER), dir.join(NAME));
        fs::create_dir_all(old.join("data/map")).unwrap();
        fs::write(old.join("data/app.ron"), "1").unwrap();
        bring(&old, &new);
        assert!(!old.exists() && new.join("data/map").exists());
        fs::create_dir_all(old.join("data")).unwrap();
        fs::write(old.join("data/app.ron"), "2").unwrap();
        bring(&old, &new);
        assert_eq!(fs::read_to_string(new.join("data/app.ron")).unwrap(), "1");
        fs::remove_dir_all(&dir).unwrap();
    }
}
