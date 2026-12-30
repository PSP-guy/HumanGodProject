//! Windows paths selected by the player. Never follow a redirect while installing or restoring files.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, Prefix};

use anyhow::{ensure, Context, Result};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use super::GAME_EXE;

pub(crate) fn plain_file(path: &Path) -> Result<Option<File>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("无法检查 {}", path.display())),
    };
    ensure!(
        meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "{} 不是普通文件或存在重定向，已停止操作",
        path.display()
    );
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .with_context(|| format!("无法读取 {}", path.display()))?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file owns the live handle and info is writable for the duration of the call.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info)? };
    ensure!(
        info.nNumberOfLinks == 1 && info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "{} 是链接文件，已停止操作",
        path.display()
    );
    Ok(Some(file))
}

/// Hold every non-root directory without FILE_SHARE_DELETE for the entire mutation.
pub(crate) fn pin(dir: &Path) -> Result<Vec<File>> {
    let mut parts = dir.components();
    ensure!(
        matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            && matches!(parts.next(), Some(Component::RootDir))
            && dir.parent().is_some()
            && parts.all(|p| matches!(p, Component::Normal(s) if !s.to_string_lossy().contains(':')
            && !s.to_string_lossy().ends_with([' ', '.']))),
        "请选择本地磁盘上的完整游戏目录，不要使用盘符根目录、网络路径或上级目录"
    );
    dir.ancestors().collect::<Vec<_>>().into_iter().rev().skip(1).map(directory_handle).collect()
}

pub(crate) fn directory_handle(part: &Path) -> Result<File> {
    let handle = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(part)
        .with_context(|| format!("无法检查目录 {}", part.display()))?;
    let meta = handle.metadata()?;
    ensure!(
        meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "{} 存在路径重定向，请直接选择游戏的真实目录",
        part.display()
    );
    Ok(handle)
}

pub(crate) fn validate(dir: &Path) -> Result<Vec<File>> {
    let mut handles = pin(dir)?;
    let mut exe = plain_file(&dir.join(GAME_EXE))?.context("游戏目录缺少 HorizonWalker.exe")?;
    let mut header = [0; 2];
    exe.read_exact(&mut header).context("游戏程序不完整")?;
    ensure!(header == *b"MZ", "游戏程序格式不正确");
    // Steam build 27643473, HorizonWalker_Data/app.info (Unity company and product).
    let data = dir.join("HorizonWalker_Data");
    handles.push(directory_handle(&data).context("请选择含 HorizonWalker_Data 的游戏根目录")?);
    let identity = plain_file(&data.join("app.info"))?.context("缺少 HorizonWalker_Data/app.info")?;
    let mut text = String::new();
    identity.take(1025).read_to_string(&mut text)?;
    ensure!(text.len() <= 1024, "游戏标识文件过大");
    ensure!(
        text.trim_start_matches('\u{feff}').lines().eq(["GentleManiac", "HorizonWalker"]),
        "app.info 与地平线行者不匹配，请重新选择游戏目录"
    );
    Ok(handles)
}
