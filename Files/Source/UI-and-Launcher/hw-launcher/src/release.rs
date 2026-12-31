//! Checks the portable package before opening a save. A local consistency check, not a signature.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::process::location::{directory_handle, pin, plain_file};
use crate::{config, desktop, Args};

const EXE: &str = "HorizonWalkerPS.exe";
const MANIFEST: &str = "release.json";
const DLL: &str = "Files/Runtime/version.dll";
const FILES_HASH: Option<&str> = option_env!("HW_RELEASE_FILES");
const PATCH_HASH: Option<&str> = option_env!("HW_RELEASE_PATCH");
const REPAIR: &str = "发布包缺件、文件被改动或版本不匹配。请将完整压缩包解压到新目录，保留旧目录，按使用说明恢复";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    format: u32,
    version: String,
    launcher_sha256: String,
    files: BTreeMap<String, String>,
}

pub(crate) fn packaged() -> bool {
    FILES_HASH.is_some()
}

pub(crate) fn check_patch(bytes: &[u8]) -> Result<()> {
    if let Some(expected) = PATCH_HASH {
        ensure!(hash(bytes) == expected, "version.dll 与启动器版本不匹配，请重新解压同一份完整发布包");
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(result, "{b:02x}").unwrap();
    }
    result
}

fn hash(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn open(path: &Path) -> Result<File> {
    plain_file(path)?.with_context(|| format!("缺少 {}", path.display()))
}

fn digest(mut file: File) -> Result<String> {
    let mut h = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(&buffer[..n]);
    }
}

impl Package {
    fn verify(dir: &Path) -> Result<Self> {
        let _pins = pin(dir)?;
        let file = open(&dir.join(MANIFEST))?;
        ensure!(file.metadata()?.len() <= 1024 * 1024, "发布清单过大");
        let package: Self = serde_json::from_reader(std::io::BufReader::new(file.take(1024 * 1024)))?;
        ensure!(package.format == 1 && package.version == env!("CARGO_PKG_VERSION"), "发布清单版本不符");
        // No manifest path is used until the complete ordered list matches this build.
        ensure!(
            Some(hash(&serde_json::to_vec(&package.files)?).as_str()) == FILES_HASH
                && package.files.get(DLL).map(String::as_str) == PATCH_HASH,
            "发布清单与启动器不匹配"
        );
        ensure!(digest(open(&dir.join(EXE))?)? == package.launcher_sha256, "启动器与清单不匹配");
        let _files = directory_handle(&dir.join("Files"))?;
        let runtime = dir.join("Files/Runtime");
        let _runtime = directory_handle(&runtime)?;
        let mut count = 0;
        for name in ["assets_patch", "event_pages", "hwmi_builtin"] {
            walk(&runtime.join(name), &mut |path| {
                let relative = path.strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
                let expected = package.files.get(&relative).with_context(|| format!("多余的资源文件 {relative}"))?;
                verify_file(path, expected)?;
                count += 1;
                Ok(())
            })?;
        }
        for name in ["使用说明.txt", DLL, "Files/Runtime/assets.pak"] {
            verify_file(&dir.join(name), package.files.get(name).context("清单缺少组件")?)?;
            count += 1;
        }
        if count != package.files.len() {
            let missing = package.files.keys().find(|p| !dir.join(p).is_file()).context("资源文件数目不符")?;
            bail!("缺少 {missing}");
        }
        Ok(package)
    }
}

fn verify_file(path: &Path, expected: &str) -> Result<()> {
    ensure!(digest(open(path)?)? == expected, "校验失败 {}", path.display());
    Ok(())
}

/// Called before even creating data or rotating logs. Loose developer builds still support test fixtures.
pub(crate) fn prepare(args: &Args, dir: &Path) -> Result<bool> {
    let migrating = args.upgrade_from.is_some() || args.to.is_some();
    if !packaged() {
        ensure!(!dir.join(MANIFEST).try_exists()?, "当前启动器与发布清单不匹配，请重新解压完整发布包");
        ensure!(!migrating && !args.verify_package, "请使用完整发布包中的启动器执行此操作");
        return Ok(false);
    }
    ensure!(args.pak.is_none(), "发布版使用清单内的 assets.pak，不能另选资源包");
    ensure!(std::env::current_exe()?.file_name().is_some_and(|n| n == EXE), "请保留原启动器文件名");
    let package = Package::verify(dir).context(REPAIR)?;
    if !migrating && !args.verify_package {
        return Ok(false);
    }
    let message = match (&args.upgrade_from, &args.to, args.verify_package) {
        (None, None, true) => format!("发布包 {} 校验通过", package.version),
        (Some(old), Some(to), false) => {
            let installed = upgrade(dir, &package, old, to).context("升级未完成。请保留旧目录，排除问题后重试")?;
            format!("已恢复到 {}。请打开新目录内的启动器，原目录已保留。", installed.display())
        }
        _ => bail!("请单独使用 --verify-package，或同时指定 --upgrade-from 旧目录 --to 新目录"),
    };
    if args.headless {
        println!("{message}");
    } else {
        desktop::show_info(&message);
    }
    Ok(true)
}

fn walk(dir: &Path, visit: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    let _guard = directory_handle(dir)?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), visit)?;
        } else {
            visit(&entry.path())?;
        }
    }
    Ok(())
}

fn copy(source: &Path, target: &Path) -> Result<()> {
    let mut input = open(source)?;
    let size = input.metadata()?.len();
    fs::create_dir_all(target.parent().context("目标路径无效")?)?;
    let mut out = File::create_new(target)?;
    ensure!(std::io::copy(&mut input, &mut out)? == size, "复制时文件长度变化 {}", source.display());
    out.sync_all()?;
    Ok(())
}

/// Build a separate installation on the destination volume. Only the final rename publishes it.
fn upgrade(dir: &Path, package: &Package, old: &Path, to: &Path) -> Result<PathBuf> {
    let old = std::path::absolute(old)?;
    let to = std::path::absolute(to)?;
    let parent = to.parent().context("请选择新文件夹，不能使用磁盘根目录")?;
    let _dest = if parent.parent().is_some() { pin(parent)? } else { Vec::new() };
    ensure!(!to.try_exists()?, "目标目录已存在，拒绝覆盖 {}", to.display());
    let _source = pin(&old)?;
    let parent_real = parent.canonicalize()?;
    for source in [old.as_path(), dir] {
        ensure!(!parent_real.starts_with(source.canonicalize()?), "新目录不能位于旧目录或发布包内");
    }
    let home = super::home_dir(&old);
    let _home = pin(&home)?;
    let db = home.join("data/local_save.db");
    let _lock = desktop::SaveLock::acquire(&db)?.context("请先完全退出旧启动器，包括托盘中的程序")?;
    ensure!(db.is_file() || home.join("data/saves_backup").is_dir(), "没有找到旧存档或备份。请选择旧启动器所在的目录");
    ensure!(!home.join("mods_import").try_exists()?, "请先用旧启动器完成中断的 Mod 导入");
    let stage = parent.join(format!(".hwps-upgrade-{}-{}", std::process::id(), hw_core::storage::now_ms()));
    fs::create_dir(&stage)?;
    let staged_home = stage.join("Files/Runtime");
    let build = || -> Result<()> {
        let _stage = directory_handle(&stage)?;
        for name in package.files.keys().map(String::as_str).chain([MANIFEST]) {
            copy(&dir.join(name), &stage.join(name))?;
        }
        for name in ["data", "mods", "mods_replaced", "hwmi", "hwmi_mods", "hwmi_mods_replaced"] {
            let source = home.join(name);
            if !source.try_exists()? {
                continue;
            }
            walk(&source, &mut |file| {
                let relative = file.strip_prefix(&home)?;
                if relative.starts_with("data/logs")
                    || relative == Path::new("data/steam_news.xml")
                    || relative
                        .strip_prefix("data")
                        .ok()
                        .and_then(|p| p.iter().next())
                        .is_some_and(|n| n.to_string_lossy().starts_with(".safe-"))
                {
                    return Ok(());
                }
                let target = staged_home.join(relative);
                copy(file, &target)?;
                verify_file(&target, &digest(open(file)?)?)?;
                Ok(())
            })?;
        }
        let snapshot = staged_home.join("data/local_save.db");
        if snapshot.try_exists()? {
            hw_core::storage::backup::verify_save(&snapshot).context("复制的存档校验未通过")?;
        }
        copy(&dir.join(EXE), &stage.join(EXE))?;
        Package::verify(&stage)?;
        Ok(())
    };
    build().with_context(|| format!("未发布的临时目录 {}", stage.display()))?;
    config::move_new(&stage, &to)?;
    Ok(to)
}
