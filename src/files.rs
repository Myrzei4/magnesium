use crate::lang::{tr, tf};
use std::{
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicI32, Ordering::Relaxed},
        Arc, Mutex,
    },
    thread::sleep,
    time::Duration,
};
use windows::{
    core::{implement, Ref, Result, HRESULT, HSTRING, PCWSTR},
    Win32::{
        Foundation::{E_ABORT, HANDLE, HWND},
        System::{Com::*, DataExchange::*, Memory::*, Power::*},
        UI::Shell::*,
    },
};

#[implement(IFileOperationProgressSink)]
struct Watcher(Arc<Outcome>);

#[derive(Default)]
struct Outcome {
    no_bin: AtomicBool,
    code: AtomicI32,
    moving: bool,
    done: Mutex<Vec<(PathBuf, PathBuf)>>,
}

impl Outcome {
    fn placed(&self, old: Ref<IShellItem>, new: Ref<IShellItem>, code: HRESULT) {
        let path = |item: Ref<IShellItem>| unsafe {
            let raw = item.ok().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let path = raw.to_string();
            CoTaskMemFree(Some(raw.0 as _));
            Some(PathBuf::from(path.ok()?))
        };
        if let (true, Some(old), Some(new)) = (code.is_ok(), path(old), path(new)) {
            self.done.lock().unwrap().push((old, new));
        }
    }
}

#[allow(non_snake_case)]
impl IFileOperationProgressSink_Impl for Watcher_Impl {
    fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
        if !self.0.moving && flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
            self.0.no_bin.store(true, Relaxed);
            return Err(E_ABORT.into());
        }
        Ok(())
    }
    fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, code: HRESULT, _: Ref<IShellItem>) -> Result<()> {
        if code.is_err() {
            self.0.code.store(code.0, Relaxed);
        }
        Ok(())
    }
    fn StartOperations(&self) -> Result<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostMoveItem(&self, _: u32, old: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, code: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.0.placed(old, new, code);
        Ok(())
    }
    fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostCopyItem(&self, _: u32, old: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, code: HRESULT, new: Ref<IShellItem>) -> Result<()> {
        self.0.placed(old, new, code);
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> { Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
    fn ResetTimer(&self) -> Result<()> { Ok(()) }
    fn PauseTimer(&self) -> Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> Result<()> { Ok(()) }
}

fn operation(flags: FILEOPERATION_FLAGS, window: isize) -> Result<IFileOperation> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags)?;
        if window != 0 {
            op.SetOwnerWindow(HWND(window as _))?;
        }
        Ok(op)
    }
}

pub fn recycle(paths: &[PathBuf], window: isize) -> std::result::Result<bool, String> {
    const CANCELLED: HRESULT = HRESULT(0x8027_0000_u32 as i32);
    let outcome = Arc::new(Outcome::default());
    let delete = |paths: &[&PathBuf]| unsafe {
        outcome.code.store(0, Relaxed);
        let op = operation(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_NOERRORUI, window)?;
        for path in paths {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path.as_path()), None)?;
            let sink: IFileOperationProgressSink = Watcher(outcome.clone()).into();
            op.DeleteItem(&item, &sink)?;
        }
        op.PerformOperations()?;
        let code = HRESULT(outcome.code.load(Relaxed));
        if code != CANCELLED {
            code.ok()?;
        }
        Ok(!op.GetAnyOperationsAborted()?.as_bool())
    };
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().map_err(|e| e.message())?;
    let mut result: Result<bool> = delete(&paths.iter().collect::<Vec<_>>());
    for _ in 0..5 {
        let left: Vec<_> = paths.iter().filter(|p| p.exists()).collect();
        if result.is_ok() || outcome.no_bin.load(Relaxed) || left.is_empty() {
            break;
        }
        sleep(Duration::from_millis(200));
        let mut all = Ok(true);
        for path in left {
            match delete(&[path]) {
                Ok(true) => {}
                Ok(false) => {
                    all = Ok(false);
                    break;
                }
                e => all = e,
            }
        }
        result = all;
    }
    unsafe { CoUninitialize() };
    if outcome.no_bin.load(Relaxed) {
        return Err(tr("на этом диске нет корзины, файл оставлен на месте").into());
    }
    let left = paths.iter().any(|p| p.exists());
    match result {
        Ok(true) if left => Err(tr("Windows не удалила файл").into()),
        Ok(done) => Ok(done || !left),
        Err(e) if e.message().is_empty() => Err(tf!("файл занят или защищён (код {})", format!("{:#x}", e.code().0))),
        Err(e) => Err(e.message()),
    }
}

pub fn transfer(files: &[(PathBuf, PathBuf)], moving: bool, window: isize) -> (Vec<(PathBuf, PathBuf)>, Option<String>) {
    let outcome = Arc::new(Outcome { moving: true, ..Default::default() });
    let run = || unsafe {
        let op = operation(FOF_ALLOWUNDO | FOF_RENAMEONCOLLISION, window)?;
        for (path, target) in files {
            let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(path.as_path()), None) else { continue };
            let to: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(target.parent().unwrap_or(target)), None)?;
            let name = HSTRING::from(target.file_name().unwrap_or_default());
            let sink: IFileOperationProgressSink = Watcher(outcome.clone()).into();
            if moving {
                op.MoveItem(&item, &to, &name, &sink)?;
            } else {
                op.CopyItem(&item, &to, &name, &sink)?;
            }
        }
        op.PerformOperations()
    };
    let result: Result<()> = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().and_then(|_| {
        let result = run();
        unsafe { CoUninitialize() };
        result
    });
    let mut done = std::mem::take(&mut *outcome.done.lock().unwrap());
    done.retain(|(old, new)| new.exists() && old.exists() != moving);
    let trouble = result.err().filter(|_| done.len() < files.len()).map(|e| e.message()).filter(|m| !m.is_empty());
    (done, trouble)
}

pub fn in_cloud(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| cloud_only(&m))
}

pub fn cloud_only(file: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const IN_CLOUD: u32 = 0x40_1000;
    file.file_attributes() & IN_CLOUD != 0
}

pub fn keep_awake(on: bool) {
    let state = if on { ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    unsafe { SetThreadExecutionState(state) };
}

pub fn reveal(path: &Path) -> std::io::Result<()> {
    std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn().map(drop)
}

fn drop_list(paths: &[PathBuf]) -> Vec<u8> {
    let head = [20u32, 0, 0, 0, 1];
    let names = paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]);
    head.into_iter().flat_map(u32::to_le_bytes).chain(names.flat_map(u16::to_le_bytes)).collect()
}

pub fn copy(paths: &[PathBuf], window: isize) -> Result<()> {
    const CF_HDROP: u32 = 15;
    let list = drop_list(paths);
    unsafe {
        let window = (window != 0).then_some(HWND(window as _));
        let mut open = OpenClipboard(window);
        for _ in 0..5 {
            if open.is_ok() {
                break;
            }
            sleep(Duration::from_millis(20));
            open = OpenClipboard(window);
        }
        open?;
        let put = || {
            let memory = GlobalAlloc(GMEM_MOVEABLE, list.len())?;
            let to = GlobalLock(memory);
            if to.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(list.as_ptr(), to as *mut u8, list.len());
            let _ = GlobalUnlock(memory);
            EmptyClipboard()?;
            SetClipboardData(CF_HDROP, Some(HANDLE(memory.0))).map(drop)
        };
        let result = put();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_and_copies_without_replacing() {
        let dir = std::env::temp_dir().join(format!("viewer-transfer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        for name in ["1.jpg", "2.jpg"] {
            std::fs::write(a.join(name), name).unwrap();
        }
        std::fs::write(b.join("1.jpg"), "чужой").unwrap();
        let paths = [a.join("1.jpg"), a.join("2.jpg"), a.join("нет.jpg")];
        for (moving, count) in [(false, 3), (true, 5)] {
            let (done, trouble) = transfer(&paths.each_ref().map(|p| (p.clone(), b.join(p.file_name().unwrap()))), moving, 0);
            assert_eq!((done.len(), trouble), (2, None));
            for ((old, new), name) in done.iter().zip(["1.jpg", "2.jpg"]) {
                assert!(*old == a.join(name) && std::fs::read_to_string(new).unwrap() == name && old.exists() != moving, "{old:?} {new:?}");
            }
            assert_eq!((std::fs::read_to_string(b.join("1.jpg")).unwrap().as_str(), std::fs::read_dir(&b).unwrap().count()), ("чужой", count));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn clipboard_format() {
        let paths = ["C:\\Фото\\a b.jpg", "D:\\2.png"].map(PathBuf::from);
        let list = drop_list(&paths);
        unsafe {
            let mut name = [0; 64];
            let memory = GlobalAlloc(GMEM_MOVEABLE, list.len()).unwrap();
            std::ptr::copy_nonoverlapping(list.as_ptr(), GlobalLock(memory) as *mut u8, list.len());
            let _ = GlobalUnlock(memory);
            assert_eq!(DragQueryFileW(HDROP(memory.0), u32::MAX, None), 2);
            for (i, path) in paths.iter().enumerate() {
                let n = DragQueryFileW(HDROP(memory.0), i as u32, Some(&mut name)) as usize;
                assert_eq!(String::from_utf16_lossy(&name[..n]), path.to_str().unwrap());
            }
            DragFinish(HDROP(memory.0));
        }
    }
}
