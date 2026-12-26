use crate::{
    image::known_folder,
    lang::{tf, tr},
    library,
};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    core::{Interface, HSTRING},
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, WIN32_ERROR},
        System::{Com::*, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const TYPE: &str = "Viewer.Photo";

type Value = (String, String, String);

#[derive(Clone)]
pub enum State {
    Missing,
    Other,
    Ready,
    Failed(String),
}

struct Places {
    dir: PathBuf,
    menu: PathBuf,
    desktop: PathBuf,
    registry: String,
}

impl Places {
    fn real() -> Option<Self> {
        Some(Self {
            dir: known_folder(&FOLDERID_UserProgramFiles)?.join("Viewer"),
            menu: known_folder(&FOLDERID_Programs)?,
            desktop: known_folder(&FOLDERID_Desktop)?,
            registry: "Software".into(),
        })
    }

    fn exe(&self) -> PathBuf {
        self.dir.join("viewer.exe")
    }

    fn keys(&self) -> [String; 3] {
        [format!("Classes\\{TYPE}"), "Viewer".into(), "Microsoft\\Windows\\CurrentVersion\\Uninstall\\Viewer".into()].map(|k| format!("{}\\{k}", self.registry))
    }

    fn shared(&self) -> Vec<Value> {
        let root = &self.registry;
        let mut all = vec![(format!("{root}\\RegisteredApplications"), "Viewer".into(), format!("{root}\\Viewer\\Capabilities"))];
        all.extend(library::EXTENSIONS.iter().map(|e| (format!("{root}\\Classes\\.{e}\\OpenWithProgids"), TYPE.into(), String::new())));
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
            (format!("{own}\\Capabilities"), "ApplicationName", "Viewer"),
            (format!("{own}\\Capabilities"), "ApplicationDescription", tr("Просмотр фотографий")),
            (format!("{own}\\Capabilities"), "ApplicationIcon", &icon),
            (uninstall.clone(), "DisplayName", "Viewer"),
            (uninstall.clone(), "DisplayIcon", &exe),
            (uninstall.clone(), "DisplayVersion", env!("CARGO_PKG_VERSION")),
            (uninstall.clone(), "InstallLocation", &self.dir.display().to_string()),
            (uninstall, "UninstallString", &format!("\"{exe}\" --uninstall")),
        ].map(|(key, name, value)| (key, name.into(), value.into())).into();
        all.extend(library::EXTENSIONS.iter().map(|e| (format!("{own}\\Capabilities\\FileAssociations"), format!(".{e}"), TYPE.into())));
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

fn install(places: &Places, from: &Path) -> io::Result<()> {
    let exe = places.exe();
    let first = !exe.exists();
    fs::create_dir_all(&places.dir)?;
    // Запущенный файл Windows не даёт перезаписать, но даёт переименовать.
    let old = places.dir.join("viewer-old.exe");
    if !first {
        fs::rename(&exe, &old)?;
    }
    if let Err(e) = fs::copy(from, &exe) {
        let _ = fs::remove_file(&exe);
        let _ = fs::rename(&old, &exe);
        return Err(e);
    }
    let _ = fs::remove_file(&old);
    shortcut(&places.menu.join("Viewer.lnk"), &exe)?;
    if first {
        shortcut(&places.desktop.join("Viewer.lnk"), &exe)?;
    }
    places.values().iter().try_for_each(write)
}

fn forget(places: &Places) -> io::Result<()> {
    for dir in [&places.menu, &places.desktop] {
        let link = dir.join("Viewer.lnk");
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

fn announce() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

pub fn state() -> State {
    let (Some(places), Ok(here)) = (Places::real(), std::env::current_exe()) else { return State::Missing };
    let exe = places.exe();
    let same = || Some(fs::metadata(&exe).ok()?.len() == fs::metadata(&here).ok()?.len() && fs::read(&exe).ok()? == fs::read(&here).ok()?);
    match exe.exists() {
        false => State::Missing,
        true if here == exe || same() == Some(true) => State::Ready,
        true => State::Other,
    }
}

pub fn run() -> State {
    let result = Places::real().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound)).and_then(|places| install(&places, &std::env::current_exe()?));
    announce();
    match result {
        Ok(()) => State::Ready,
        Err(e) => State::Failed(e.to_string()),
    }
}

pub fn choose_default() -> io::Result<()> {
    // Не через explorer.exe: адрес с параметром он не понимает и открывает обычную папку.
    let page = HSTRING::from("ms-settings:defaultapps?registeredAppUser=Viewer");
    let code = unsafe { ShellExecuteW(None, None, &page, None, None, SW_SHOWNORMAL) }.0 as i32;
    if code > 32 { Ok(()) } else { Err(io::Error::from_raw_os_error(code)) }
}

pub fn uninstall() {
    let Some(places) = Places::real() else { return };
    let result = forget(&places);
    announce();
    let (text, icon) = match &result {
        Ok(()) => (tr("Viewer удалён. Фото, звёздочки и настройки остались на месте.").to_owned(), MB_ICONINFORMATION),
        Err(e) => (tf!("Viewer удалён не полностью: {}", e), MB_ICONWARNING),
    };
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Viewer"), icon) };
    let (exe, old) = (places.exe(), places.dir.join("viewer-old.exe"));
    let line = format!("/d /c ping -n 3 127.0.0.1 >nul & del /q \"{}\" \"{}\" & rmdir \"{}\"", exe.display(), old.display(), places.dir.display());
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = Command::new("cmd.exe").raw_arg(line).current_dir(std::env::temp_dir()).creation_flags(CREATE_NO_WINDOW).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::PCWSTR;

    fn read(key: &str, name: &str) -> Option<String> {
        let (mut text, mut size) = ([0u16; 512], 1024);
        let code = unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name), RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) };
        code.is_ok().then(|| unsafe { PCWSTR(text.as_ptr()).to_string().unwrap() })
    }

    #[test]
    fn installs_updates_and_leaves_nothing() {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
        let dir = std::env::temp_dir().join(format!("viewer-setup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let root = format!("Software\\ViewerTest{}", std::process::id());
        let places = Places { dir: dir.join("Мои программы"), menu: dir.join("menu"), desktop: dir.join("desktop"), registry: root.clone() };
        for d in [&places.menu, &places.desktop] {
            fs::create_dir_all(d).unwrap();
        }
        let new = dir.join("new.exe");
        fs::write(&new, "1").unwrap();
        let other = (format!("{root}\\Classes\\.jpg\\OpenWithProgids"), "Other.Photo".to_owned(), String::from("x"));
        write(&other).unwrap();
        install(&places, &new).unwrap();
        let exe = places.exe();
        assert_eq!(read(&format!("{root}\\Classes\\{TYPE}\\shell\\open\\command"), ""), Some(format!("\"{}\" \"%1\"", exe.display())));
        assert_eq!(read(&format!("{root}\\Viewer\\Capabilities\\FileAssociations"), ".jpg").as_deref(), Some(TYPE));
        assert_eq!(read(&other.0, TYPE).as_deref(), Some(""));
        let links = || [&places.menu, &places.desktop].map(|d| d.join("Viewer.lnk").exists());
        assert_eq!(links(), [true, true]);
        fs::remove_file(places.desktop.join("Viewer.lnk")).unwrap();
        fs::write(&new, "2").unwrap();
        install(&places, &new).unwrap();
        assert_eq!((fs::read_to_string(&exe).unwrap().as_str(), links(), fs::read_dir(&places.dir).unwrap().count()), ("2", [true, false], 1));
        assert!(install(&places, &dir.join("нет.exe")).is_err());
        assert_eq!(fs::read_to_string(&exe).unwrap(), "2");
        forget(&places).unwrap();
        forget(&places).unwrap();
        assert_eq!((links(), read(&other.0, TYPE), read(&other.0, &other.1).as_deref()), ([false, false], None, Some("x")));
        assert!(places.keys().iter().all(|k| read(k, "").is_none() && read(k, "DisplayName").is_none()));
        gone(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root)) }).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }
}
