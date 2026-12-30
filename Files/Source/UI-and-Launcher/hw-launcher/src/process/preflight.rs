//! Probe only the permissions needed by the plan. Opening a handle never edits the file.
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::location;

pub(crate) fn directory(dir: &Path) -> Result<()> {
    OpenOptions::new()
        .access_mode(FILE_ADD_FILE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir)
        .with_context(|| format!("无法在 {} 创建文件", dir.display()))?;
    Ok(())
}

/// Atomic replacement and removal both need deletion rights and compatible sharing.
pub(crate) fn replaceable(path: &Path) -> Result<()> {
    let file = location::plain_file(path)?.with_context(|| format!("{} 已被移走，请重新检查", path.display()))?;
    ensure!(
        !file.metadata()?.permissions().readonly(),
        "{} 是只读文件。请核对文件来源和属性，确认允许更改后取消只读，再重试。无需强删文件",
        path.display()
    );
    OpenOptions::new()
        .access_mode(DELETE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .with_context(|| format!("无法替换或移除 {}", path.display()))?;
    Ok(())
}

/// Keep the original error chain for both the dialog and the exported log.
pub(crate) fn explain(e: anyhow::Error) -> anyhow::Error {
    let code = e.downcast_ref::<std::io::Error>().and_then(|io| io.raw_os_error()).or_else(|| {
        e.downcast_ref::<windows::core::Error>().and_then(|err| {
            let raw = err.code().0 as u32;
            (raw >> 16 == 0x8007).then_some((raw & 0xffff) as i32)
        })
    });
    let hint = match code {
        Some(5) => "访问被拒绝。请退出游戏，检查下方路径的只读属性和所在目录的修改权限，再重试。仍失败时可按时间和路径核对系统防护记录。仅凭错误码无法确认原因",
        Some(32 | 33) => "文件共享或锁定冲突。请退出游戏，按下方完整路径查找正在使用该文件的程序，正常关闭后重试。仍有冲突可重启电脑后再试",
        Some(39 | 112) => "磁盘空间不足。请在下方路径所在磁盘释放空间后重试",
        _ => return e,
    };
    e.context(hint)
}
