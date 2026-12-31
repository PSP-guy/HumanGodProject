//! The self-test of the help page.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use anyhow::{ensure, Context, Result};
use hw_core::storage::backup::verify_save;
use serde::Serialize;
use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

use crate::api::LauncherState;
use crate::process;

const LOW_SPACE: u64 = 500 << 20;

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Good,
    Note,
    Bad,
}

#[derive(Serialize)]
pub struct Check {
    pub title: &'static str,
    pub level: Level,
    pub text: String,
}

fn check(title: &'static str, result: Result<String>) -> Check {
    match result {
        Ok(text) => Check { title, level: Level::Good, text },
        Err(e) => Check { title, level: Level::Bad, text: format!("{:#}", process::preflight::explain(e)) },
    }
}

pub(crate) fn space(dir: &Path) -> Result<String> {
    space_result(dir, available(dir)?)
}

pub(crate) fn available(dir: &Path) -> Result<u64> {
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends with zero and outlives the call.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None) }
        .with_context(|| format!("无法检查 {} 的剩余空间", dir.display()))?;
    Ok(free)
}

fn space_result(dir: &Path, free: u64) -> Result<String> {
    ensure!(
        free >= LOW_SPACE,
        "{} 所在磁盘仅剩 {} MiB，请至少留出 {} MiB 后重试",
        dir.display(),
        free >> 20,
        LOW_SPACE >> 20
    );
    Ok(format!("剩余 {:.1} GiB", free as f64 / (1u64 << 30) as f64))
}

fn can_write(dir: &Path) -> Result<String> {
    process::preflight::directory(dir)?;
    Ok("有权限创建文件".into())
}

pub(crate) fn launch(ls: &LauncherState, cfg: &crate::config::LauncherConfig) -> Result<String> {
    let store = &ls.server_state.store;
    let folder = store.db_path().parent().unwrap_or(Path::new("."));
    space(folder)?;
    process::preflight::directory(folder)?;
    process::check_launch(&ls.home, cfg, ls.active_port)
}

pub fn run(ls: &LauncherState) -> Vec<Check> {
    let cfg = ls.patch_config();
    let store = &ls.server_state.store;
    let folder = store.db_path().parent().unwrap_or(Path::new("."));
    let game = process::game_dir(&cfg);
    let mut all = vec![check("游戏位置", process::game_dir(&cfg).map(|d| d.display().to_string()))];
    if let Ok(dir) = &game {
        all.push(match process::ensure_supported_build(dir) {
            Ok(None) => {
                Check {
                    title: "游戏版本", level: Level::Note, text: "未找到 Steam 清单，无法核对版本号".into()
                }
            }
            Ok(Some(build)) => check("游戏版本", Ok(format!("支持当前版本 {build}"))),
            Err(e) => check("游戏版本", Err(e)),
        });
        all.push(check("游戏盘空间", space(dir)));
        if ls.is_game_running() {
            all.push(Check {
                title: "启动前检查", level: Level::Note, text: "退出游戏后可检查补丁是否能更新".into()
            });
        } else {
            all.push(check("启动前检查", launch(ls, &cfg)));
        }
        let (installed, ready) = process::patch_status(&ls.home, dir, &cfg);
        all.push(check(
            "游戏补丁",
            ready.map(|()| {
                if installed {
                    "已安装".into()
                } else {
                    "尚未安装，启动前检查通过后自动安装".into()
                }
            }),
        ));
    }
    if ls.safe.is_none() {
        let hwmi = crate::hwmi::status(&ls.home, &cfg, false);
        let active = hwmi.mods.iter().filter(|m| m.is_on && m.problem.is_none()).count();
        if hwmi.installed || hwmi.problem.is_some() || !hwmi.mods.is_empty() {
            let (level, text) = if let Some(err) = hwmi.problem {
                (Level::Bad, err)
            } else if hwmi.installed {
                let ver = hwmi.version.map(|v| format!("（版本 {v}）")).unwrap_or_default();
                let src = if hwmi.builtin { "已内置" } else { "已就绪" };
                if !hwmi.enabled {
                    (Level::Note, format!("{src}{ver}，但当前在启动器中关闭"))
                } else if active == 0 {
                    (Level::Good, format!("{src}{ver}，当前未启用任何换装 Mod，启动游戏时不会注入"))
                } else {
                    (Level::Good, format!("{src}{ver}，已启用 {active} 个换装 Mod，开始游戏时自动启动"))
                }
            } else if active > 0 {
                (Level::Bad, format!("已启用 {active} 个 HWMI 换装 Mod，但内置 HWMI 组件不完整，请重新解压发布包"))
            } else {
                (Level::Note, "内置 HWMI 组件缺失，请从完整发布包重新解压".into())
            };
            all.push(Check { title: "HWMI 换装工具", level, text });
        }
    }
    all.extend(missing_files(ls).into_iter().map(|(level, text)| Check {
        title: "程序文件",
        level,
        text: text.into(),
    }));
    all.push(check("当前存档", verify_save(store.db_path()).map(|()| "完好".into()).map_err(Into::into)));
    all.push(check("存档文件夹", can_write(folder)));
    all.push(check("剩余空间", space(folder)));
    let changed = ls.active_port != cfg.port;
    let text = if changed {
        "常用端口被别的程序占用，已自动换了一个，不影响使用"
    } else {
        "正常运行"
    };
    all.push(Check {
        title: "本地服务", level: if changed { Level::Note } else { Level::Good }, text: text.into()
    });
    if ls.is_game_running() {
        let level = if ls.game_connected() { Level::Good } else { Level::Note };
        let text = if ls.game_connected() {
            "已经连上"
        } else {
            "游戏开着，但还没有连上本地服务。刚打开时是正常的"
        };
        all.push(Check { title: "游戏连接", level, text: text.into() });
    }
    all
}

/// Files that belong next to the launcher and are not there. The game runs without the pictures, but not without the patch.
pub fn missing_files(ls: &LauncherState) -> Vec<(Level, &'static str)> {
    let mut missing = Vec::new();
    if process::resolve_patch_dll(&ls.home).is_none() {
        missing.push((Level::Bad, process::MISSING_PATCH));
    }
    if ls.server_state.vfs.pak_entry_count() == 0 {
        missing.push((Level::Note, "缺少 assets.pak，启动器的图片显示不出来，不影响游戏。从安装包重新解压就能恢复"));
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_space_checks_the_same_boundary_for_all_volumes() {
        let dir = Path::new("D:\\Game");
        let error = space_result(dir, LOW_SPACE - 1).unwrap_err().to_string();
        assert!(error.contains("D:\\Game") && error.contains("500 MiB") && error.contains("重试"));
        assert!(space_result(dir, LOW_SPACE).is_ok());
    }
}
