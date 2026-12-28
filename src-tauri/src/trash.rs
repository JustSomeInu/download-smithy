//! Move a file to the system's trash. Never deletes: where there is no trash
//! (a network drive, some sticks), it fails and the file stays.

use std::path::Path;

/// Moves one file to the trash, or says why it cannot.
pub type Trash = Box<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

#[cfg(target_os = "linux")]
pub fn put(file: &Path) -> Result<(), String> {
    use gtk::gio::{self, prelude::FileExt};
    gio::File::for_path(file).trash(gio::Cancellable::NONE).map_err(|err| err.message().to_string())
}

#[cfg(target_os = "macos")]
pub fn put(file: &Path) -> Result<(), String> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let path = file.to_str().ok_or("unreadable file name")?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    // Not through Finder: that would ask for a permission.
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|err| err.localizedDescription().to_string())
}

#[cfg(windows)]
pub fn put(file: &Path) -> Result<(), String> {
    // COM is set up per thread, and this must not disturb the caller's.
    // The shell knows only backslashes; collecting the parts puts them in.
    let file: std::path::PathBuf = file.components().collect();
    std::thread::spawn(move || recycle::put(&file).map_err(|err| err.message().to_string()))
        .join()
        .unwrap_or_else(|_| Err("the recycle bin did not answer".into()))
}

#[cfg(windows)]
mod recycle {
    use std::path::Path;

    use windows::core::{implement, Ref, Result, HRESULT, HSTRING, PCWSTR};
    use windows::Win32::Foundation::E_ABORT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::UI::Shell::{
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
        SHCreateItemFromParsingName, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_NO_UI,
        TSF_DELETE_RECYCLE_IF_POSSIBLE,
    };

    /// Windows deletes for good what does not fit into the recycle bin. It says
    /// so before it starts, and that is the moment to stop it.
    #[implement(IFileOperationProgressSink)]
    struct OnlyRecycle;

    impl IFileOperationProgressSink_Impl for OnlyRecycle_Impl {
        fn PreDeleteItem(&self, flags: u32, _: Ref<IShellItem>) -> Result<()> {
            if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32 == 0 {
                return Err(E_ABORT.into());
            }
            Ok(())
        }
        fn StartOperations(&self) -> Result<()> {
            Ok(())
        }
        fn FinishOperations(&self, _: HRESULT) -> Result<()> {
            Ok(())
        }
        fn PreRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostRenameItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
            Ok(())
        }
        fn PreMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostMoveItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
            Ok(())
        }
        fn PreCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostCopyItem(&self, _: u32, _: Ref<IShellItem>, _: Ref<IShellItem>, _: &PCWSTR, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
            Ok(())
        }
        fn PostDeleteItem(&self, _: u32, _: Ref<IShellItem>, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
            Ok(())
        }
        fn PreNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR) -> Result<()> {
            Ok(())
        }
        fn PostNewItem(&self, _: u32, _: Ref<IShellItem>, _: &PCWSTR, _: &PCWSTR, _: u32, _: HRESULT, _: Ref<IShellItem>) -> Result<()> {
            Ok(())
        }
        fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> {
            Ok(())
        }
        fn ResetTimer(&self) -> Result<()> {
            Ok(())
        }
        fn PauseTimer(&self) -> Result<()> {
            Ok(())
        }
        fn ResumeTimer(&self) -> Result<()> {
            Ok(())
        }
    }

    pub fn put(file: &Path) -> Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
            let result = operate(file);
            CoUninitialize();
            result
        }
    }

    unsafe fn operate(file: &Path) -> Result<()> {
        let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        operation.SetOperationFlags(FOF_NO_UI | FOFX_ADDUNDORECORD | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE)?;
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(file), None)?;
        let sink: IFileOperationProgressSink = OnlyRecycle.into();
        operation.DeleteItem(&item, &sink)?;
        operation.PerformOperations()?;
        if operation.GetAnyOperationsAborted()?.as_bool() {
            return Err(E_ABORT.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// Leaves an empty file in the trash, so it runs only when asked for.
    #[test]
    #[ignore = "puts a file into the real trash"]
    fn a_file_goes_to_the_real_trash() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/trash test ä");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("smithy trash test ü {}.txt", std::process::id()));
        std::fs::write(&file, "").unwrap();
        super::put(&file).unwrap();
        assert!(!file.exists());
        assert!(super::put(&file).is_err(), "not there any more");
    }
}
