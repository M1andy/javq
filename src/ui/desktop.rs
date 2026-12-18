use anyhow::{ensure, Context, Result};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{
        Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED},
        Console::GetConsoleWindow,
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
    },
    UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW},
};

const CF_UNICODETEXT: u32 = 13;

pub fn copy(value: &str, label: &str) -> Result<String> {
    ensure!(!value.contains('\0'), "文本包含空字符");
    let text: Vec<u16> = value.encode_utf16().chain([0]).collect();
    // Transfer ownership to Windows only after SetClipboardData succeeds.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2);
        if block.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let result = (|| -> Result<()> {
            let dest = GlobalLock(block);
            if dest.is_null() {
                return Err(io::Error::last_os_error().into());
            }
            dest.cast::<u16>()
                .copy_from_nonoverlapping(text.as_ptr(), text.len());
            GlobalUnlock(block);
            let window = GetConsoleWindow();
            ensure!(
                !window.is_null() && OpenClipboard(window) != 0,
                "剪贴板忙或不可用"
            );
            let ok = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, block).is_null();
            let error = io::Error::last_os_error();
            CloseClipboard();
            ensure!(ok, "写入剪贴板失败 {error}");
            Ok(())
        })();
        if result.is_err() {
            GlobalFree(block);
        }
        result?;
    }
    Ok(format!("已复制{label}"))
}

fn location(value: &str) -> Result<(PathBuf, bool)> {
    ensure!(!value.is_empty() && !value.contains('\0'), "路径无效");
    let absolute = std::path::absolute(Path::new(value))?;
    let parent = absolute.parent().context("没有父目录")?;
    ensure!(parent.is_dir(), "目录不可用");
    let exists = absolute.is_file();
    Ok((if exists { absolute } else { parent.to_owned() }, exists))
}

pub fn locate(value: &str) -> Result<String> {
    let (path, exists) = location(value)?;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // The only target passed to the explore verb is a verified directory.
    // Files are passed as shell item IDs, never as commands.
    unsafe {
        ensure!(
            CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) >= 0,
            "无法初始化资源管理器"
        );
        let ok = if exists {
            let item = ILCreateFromPathW(wide.as_ptr());
            if item.is_null() {
                false
            } else {
                let hr = SHOpenFolderAndSelectItems(item, 0, null(), 0);
                ILFree(item);
                hr >= 0
            }
        } else {
            let verb: Vec<u16> = "explore\0".encode_utf16().collect();
            ShellExecuteW(null_mut(), verb.as_ptr(), wide.as_ptr(), null(), null(), 1) as isize > 32
        };
        CoUninitialize();
        ensure!(ok, "无法在资源管理器定位");
    }
    Ok(if exists {
        "已定位文件"
    } else {
        "文件不存在，已打开父目录"
    }
    .into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_and_directory_fallback() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("中文 名, & 01.mp4");
        let name = path.to_str().unwrap();
        assert_eq!(location(name)?, (tmp.path().to_owned(), false));
        std::fs::write(&path, b"data")?;
        assert_eq!(location(name)?, (path.clone(), true));
        assert!(location(tmp.path().join("missing/file").to_str().unwrap()).is_err());
        Ok(())
    }
}
