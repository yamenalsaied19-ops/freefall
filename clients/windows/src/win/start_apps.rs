//! The Start menu's app list (shell:AppsFolder) and starting one of them,
//! for Store apps that ShellExecute cannot find by name (start_apps.rs).

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SEE_MASK_FLAG_NO_UI,
    SHELLEXECUTEINFOW, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PWSTR, w};

use crate::start_apps::{StartApp, apps_folder_path, best_match};

fn take(p: PWSTR) -> String {
    // SAFETY: a string the shell allocated for us; freed once copied.
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

/// Every Start menu app (name and parsing id). Runs on its own thread with
/// its own COM apartment.
pub fn list() -> Vec<StartApp> {
    std::thread::spawn(|| {
        // SAFETY: this thread's own COM init, undone before it ends.
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let out = enumerate().unwrap_or_default();
        if init.is_ok() {
            unsafe { CoUninitialize() };
        }
        out
    })
    .join()
    .unwrap_or_default()
}

fn enumerate() -> windows::core::Result<Vec<StartApp>> {
    // SAFETY: COM calls on this thread's apartment; every string is copied and freed.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut got = [None];
            let mut n = 0u32;
            if items.Next(&mut got, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(item) = got[0].take() else { break };
            let name = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(take).unwrap_or_default();
            let id = item
                .GetDisplayName(SIGDN_PARENTRELATIVEPARSING)
                .map(take)
                .unwrap_or_default();
            if !name.is_empty() && !id.is_empty() {
                out.push(StartApp { name, id });
            }
            if out.len() >= 2000 {
                break;
            }
        }
        Ok(out)
    }
}

/// ShellExecute "open" with no error dialog: true when Windows started it.
pub fn shell_open(file: &str) -> bool {
    let file = HSTRING::from(file);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the strings outlive the call; no arguments are passed.
    unsafe { ShellExecuteExW(&mut info) }.is_ok()
}

/// Start `name` as the Run dialog would, then, if Windows has no program by
/// that name, as the Start menu entry of that name (Store apps).
pub fn open_by_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if shell_open(name) {
        return Ok("shell".into());
    }
    let apps = list();
    let Some(app) = best_match(&apps, name) else {
        return Err(format!(
            "open_not_found: Windows found no program or Start menu app named {name:?}"
        ));
    };
    let path = apps_folder_path(&app.id).ok_or_else(|| format!("{:?} cannot be started from here", app.name))?;
    if shell_open(&path) {
        crate::diag::line("open", &format!("{name:?} started as the Start app {:?}", app.name));
        Ok(format!("start_app:{}", app.name))
    } else {
        Err(format!("Windows could not start the Start app {:?}", app.name))
    }
}
