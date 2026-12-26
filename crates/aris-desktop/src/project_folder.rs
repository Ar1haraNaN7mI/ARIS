use anyhow::Result;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows::core::{w, HSTRING};
use windows::Win32::{
    Foundation::ERROR_CANCELLED,
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    },
    UI::{
        Shell::{
            FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName,
            FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
            SIGDN_FILESYSPATH,
        },
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        // The dialog and its shell items drop on this same thread first.
        unsafe { CoUninitialize() }
    }
}

/// Call on a blocking worker. Closing the picker leaves the project untouched.
pub fn pick_project_folder(initial: Option<&Path>) -> Result<Option<PathBuf>> {
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
        let _apartment = ComApartment;
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_PICKFOLDERS
                | FOS_FORCEFILESYSTEM
                | FOS_PATHMUSTEXIST
                | FOS_NOCHANGEDIR,
        )?;
        dialog.SetTitle(w!("选择项目文件夹"))?;
        if let Some(folder) = initial.filter(|path| path.is_dir()) {
            // A stale or unavailable starting folder should not block browsing.
            let item =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(folder), None);
            if let Ok(item) = item {
                let _ = dialog.SetFolder(&item);
            }
        }

        // The loopback web app may also be hosted in a separate browser process.
        // Only attach a modal dialog to an ARIS-owned foreground window.
        let foreground = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(foreground, Some(&mut pid));
        let owner = (pid == std::process::id()).then_some(foreground);
        match dialog.Show(owner) {
            Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(error) => return Err(error.into()),
            Ok(()) => {}
        }

        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(OsString::from_wide(name.as_wide()));
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path))
    }
}
