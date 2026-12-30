//! Unified read-only reader for `.zip`, `.7z`, `.rar` archives and already-extracted folders.
//! Enforces path safety, rejects symlinks/encrypted/multi-volume archives, and checks disk budget
//! before creating any output file.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, ensure, Context, Result};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use zip::ZipArchive;

use crate::mod_zip::{name_of, safe};
use crate::process::location::{directory_handle, plain_file};

const MAX_DIR_DEPTH: usize = 32;
const MAX_DIR_FILES: usize = 50_000;
const PASSWORD_MSG: &str = "压缩包有密码。请先手动解压，再点「导入文件夹」导入";
const MULTIVOLUME_MSG: &str = "不支持直接导入分卷 RAR 压缩包。请先手动解压，再点「导入文件夹」导入";

#[derive(Debug, Clone)]
pub struct EntryMeta {
    pub path: PathBuf,
    pub size: u64,
}

pub struct Source {
    inner: SourceInner,
    entries: Vec<EntryMeta>,
    total_bytes: u64,
}

enum SourceInner {
    Zip {
        zip: ZipArchive<BufReader<File>>,
        indices: Vec<usize>,
    },
    SevenZ {
        path: PathBuf,
    },
    Rar {
        archive: rars::Archive,
        encoding: Option<rars::filename::LegacyNameEncoding>,
    },
    Dir {
        root: PathBuf,
        _pin: File,
        sources: Vec<PathBuf>,
    },
}

/// Derives a clean default folder ID from a source path (preserving dots in directory names).
pub fn default_id(path: &Path) -> Option<String> {
    let raw = if path.is_dir() { path.file_name() } else { path.file_stem() }?;
    Some(raw.to_string_lossy().into_owned())
}

pub fn check_size(declared: u64, max_bytes: u64, free: u64) -> Result<()> {
    if declared > max_bytes {
        if max_bytes >= 1 << 30 {
            bail!("解压后超过 {} GiB，请分包导入", max_bytes >> 30);
        }
        bail!("解压后超过 {} MiB，请检查压缩包", max_bytes >> 20);
    }
    ensure!(
        declared <= free.saturating_sub(16 << 20),
        "磁盘空间不足，解压需要 {} MiB，当前可用 {} MiB。请再预留 16 MiB 后重试",
        declared.div_ceil(1 << 20),
        free >> 20
    );
    Ok(())
}

fn is_ignored_name(name: &str) -> bool {
    name.starts_with("__MACOSX/")
        || Path::new(name).file_name().is_some_and(|n| n.eq_ignore_ascii_case("desktop.ini"))
}

fn normalize_and_validate(raw_name: &str) -> Result<Option<PathBuf>> {
    let name = raw_name.replace('\\', "/");
    let trimmed = name.trim_start_matches("./");
    if trimmed.is_empty() || trimmed.ends_with('/') || is_ignored_name(trimmed) {
        return Ok(None);
    }
    let path = safe(trimmed).with_context(|| format!("压缩包里的「{trimmed}」路径不对"))?;
    if path.file_name().is_some_and(|n| n.eq_ignore_ascii_case("desktop.ini")) {
        return Ok(None);
    }
    Ok(Some(path))
}

fn decode_rar_name(raw: &[u8], encoding: Option<rars::filename::LegacyNameEncoding>) -> String {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.replace('\\', "/");
    }
    if let Some(enc) = encoding {
        if let Ok(text) = enc.decode(raw) {
            return text.replace('\\', "/");
        }
    }
    name_of(raw)
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let meta = fs::symlink_metadata(path).with_context(|| format!("无法打开 {}", path.display()))?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "{} 存在路径重定向，已停止导入",
            path.display()
        );
        if meta.is_dir() {
            return Self::open_dir(path);
        }
        ensure!(meta.is_file(), "{} 不是普通文件或文件夹", path.display());
        let mut probe = plain_file(path)?.with_context(|| format!("无法打开 {}", path.display()))?;
        let mut magic = [0u8; 8];
        let n = probe.read(&mut magic)?;
        let head = &magic[..n];
        drop(probe);

        if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
            return Self::open_7z(path);
        }
        if head.starts_with(b"Rar!\x1A\x07\x00") || head.starts_with(b"Rar!\x1A\x07\x01\x00") {
            return Self::open_rar(path);
        }
        if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") || head.starts_with(b"PK\x07\x08") {
            return Self::open_zip(path);
        }
        bail!(
            "不支持这个文件格式，或者压缩包已经损坏。支持 .zip、.7z、.rar 压缩包，也可以先手动解压后点「导入文件夹」"
        );
    }

    fn open_zip(path: &Path) -> Result<Self> {
        let file = plain_file(path)?.with_context(|| format!("无法打开 {}", path.display()))?;
        let mut zip = ZipArchive::new(BufReader::new(file)).context("这个文件不是有效的 zip 压缩包，或者已经损坏")?;
        let mut entries = Vec::new();
        let mut indices = Vec::new();
        let mut total_bytes = 0u64;
        for at in 0..zip.len() {
            let entry = zip.by_index_raw(at).context("压缩包已经损坏")?;
            ensure!(!entry.encrypted(), "{PASSWORD_MSG}");
            if !entry.is_file() {
                continue;
            }
            let name = name_of(entry.name_raw());
            let Some(rel) = normalize_and_validate(&name)? else { continue };
            let size = entry.size();
            total_bytes = total_bytes.checked_add(size).context("解压后太大了")?;
            entries.push(EntryMeta { path: rel, size });
            indices.push(at);
        }
        Ok(Self { inner: SourceInner::Zip { zip, indices }, entries, total_bytes })
    }

    fn open_7z(path: &Path) -> Result<Self> {
        let reader = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()).map_err(|e| {
            let text = e.to_string();
            if matches!(e, sevenz_rust2::Error::PasswordRequired | sevenz_rust2::Error::MaybeBadPassword(_))
                || text.to_ascii_lowercase().contains("password")
                || text.contains("AES")
            {
                anyhow::anyhow!("{PASSWORD_MSG}")
            } else {
                anyhow::anyhow!("这个 7z 压缩包无法读取或已经损坏：{e}")
            }
        })?;
        for block in &reader.archive().blocks {
            for coder in &block.coders {
                ensure!(
                    coder.encoder_method_id() != sevenz_rust2::EncoderMethod::ID_AES256_SHA256,
                    "{PASSWORD_MSG}"
                );
            }
        }
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        for entry in &reader.archive().files {
            if entry.is_directory || entry.is_anti_item {
                continue;
            }
            let Some(rel) = normalize_and_validate(&entry.name)? else { continue };
            total_bytes = total_bytes.checked_add(entry.size).context("解压后太大了")?;
            entries.push(EntryMeta { path: rel, size: entry.size });
        }
        Ok(Self { inner: SourceInner::SevenZ { path: path.to_path_buf() }, entries, total_bytes })
    }

    fn open_rar(path: &Path) -> Result<Self> {
        let archive = rars::ArchiveReader::read_path(path).map_err(|e| {
            let msg = e.to_string();
            if matches!(e.kind(), rars::ErrorKind::PasswordRequired) || msg.to_ascii_lowercase().contains("password") {
                anyhow::anyhow!("{PASSWORD_MSG}")
            } else {
                anyhow::anyhow!("这个 rar 压缩包无法读取或已经损坏：{e}")
            }
        })?;
        ensure!(!archive.has_encrypted_headers(), "{PASSWORD_MSG}");
        let encoding = archive.detect_legacy_name_encoding();
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        for member in archive.members() {
            ensure!(!member.meta.is_encrypted, "{PASSWORD_MSG}");
            ensure!(!member.meta.is_split_before && !member.meta.is_split_after, "{MULTIVOLUME_MSG}");
            ensure!(!member.meta.is_redirection, "压缩包里包含链接文件，已停止导入");
            if member.meta.is_directory {
                continue;
            }
            let decoded = decode_rar_name(&member.meta.name, encoding);
            let Some(rel) = normalize_and_validate(&decoded)? else { continue };
            total_bytes = total_bytes.checked_add(member.meta.unpacked_size).context("解压后太大了")?;
            entries.push(EntryMeta { path: rel, size: member.meta.unpacked_size });
        }
        Ok(Self { inner: SourceInner::Rar { archive, encoding }, entries, total_bytes })
    }

    fn open_dir(root: &Path) -> Result<Self> {
        let pin = directory_handle(root)?;
        let mut entries = Vec::new();
        let mut sources = Vec::new();
        let mut total_bytes = 0u64;
        walk_dir(root, root, 0, &mut entries, &mut sources, &mut total_bytes)?;
        Ok(Self { inner: SourceInner::Dir { root: root.to_path_buf(), _pin: pin, sources }, entries, total_bytes })
    }

    pub fn entries(&self) -> &[EntryMeta] {
        &self.entries
    }

    pub fn any_file_matches(
        &mut self,
        mut filter: impl FnMut(&Path) -> bool,
        max_peek_bytes: u64,
        mut predicate: impl FnMut(&Path, &[u8]) -> bool,
    ) -> Result<bool> {
        let entries = &self.entries;
        match &mut self.inner {
            SourceInner::Zip { zip, indices } => {
                for (i, meta) in entries.iter().enumerate() {
                    if !filter(&meta.path) {
                        continue;
                    }
                    let entry = zip
                        .by_index(indices[i])
                        .context("不支持这种 zip 压缩方式，请重新压缩或手动解压后点「导入文件夹」")?;
                    let mut buf = Vec::new();
                    entry.take(max_peek_bytes).read_to_end(&mut buf)?;
                    if predicate(&meta.path, &buf) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            SourceInner::SevenZ { path } => {
                let wanted: HashSet<PathBuf> =
                    entries.iter().filter(|m| filter(&m.path)).map(|m| m.path.clone()).collect();
                if wanted.is_empty() {
                    return Ok(false);
                }
                let mut reader = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty())
                    .context("无法读取 7z 压缩包")?;
                let mut matched = false;
                reader
                    .for_each_entries_with_decision(|entry, r| {
                        if entry.is_directory || entry.is_anti_item {
                            return Ok(sevenz_rust2::EntryDecision::Continue);
                        }
                        let Ok(Some(rel)) = normalize_and_validate(&entry.name) else {
                            return Ok(sevenz_rust2::EntryDecision::Continue);
                        };
                        if !wanted.contains(&rel) {
                            return Ok(sevenz_rust2::EntryDecision::Continue);
                        }
                        let mut buf = Vec::new();
                        r.take(max_peek_bytes).read_to_end(&mut buf)?;
                        if predicate(&rel, &buf) {
                            matched = true;
                            return Ok(sevenz_rust2::EntryDecision::Stop);
                        }
                        Ok(sevenz_rust2::EntryDecision::Continue)
                    })
                    .map_err(|e| anyhow::anyhow!("读取 7z 压缩包失败：{e}"))?;
                Ok(matched)
            }
            SourceInner::Rar { archive, encoding } => {
                let mut targets: HashMap<PathBuf, Vec<u8>> = HashMap::new();
                for meta in entries {
                    if filter(&meta.path) {
                        targets.entry(meta.path.clone()).or_default();
                    }
                }
                if targets.is_empty() {
                    return Ok(false);
                }
                let captured = Arc::new(Mutex::new(HashMap::<PathBuf, Vec<u8>>::new()));
                let enc = *encoding;
                let limit = usize::try_from(max_peek_bytes).unwrap_or(64 << 10);
                let result = archive.extract_to(None, |meta| {
                    if meta.is_directory {
                        return Ok(Box::new(io::sink()));
                    }
                    let decoded = decode_rar_name(&meta.name, enc);
                    let Ok(Some(rel)) = normalize_and_validate(&decoded) else {
                        return Ok(Box::new(io::sink()));
                    };
                    if !targets.contains_key(&rel) {
                        return Ok(Box::new(io::sink()));
                    }
                    Ok(Box::new(PeekWriter {
                        rel,
                        limit,
                        buf: Vec::new(),
                        out: Arc::clone(&captured),
                    }))
                });
                if let Err(e) = result {
                    if matches!(e.kind(), rars::ErrorKind::PasswordRequired) {
                        bail!("{PASSWORD_MSG}");
                    }
                    bail!("读取 rar 压缩包失败：{e}");
                }
                let map = captured.lock().unwrap();
                for (path, bytes) in map.iter() {
                    if predicate(path, bytes) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            SourceInner::Dir { sources, .. } => {
                for (i, meta) in entries.iter().enumerate() {
                    if !filter(&meta.path) {
                        continue;
                    }
                    let Some(file) = plain_file(&sources[i])? else { continue };
                    let mut buf = Vec::new();
                    file.take(max_peek_bytes).read_to_end(&mut buf)?;
                    if predicate(&meta.path, &buf) {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    pub fn extract(
        &mut self,
        map_dest: impl FnMut(&Path) -> Option<PathBuf>,
        max_bytes: u64,
        work_dir: &Path,
    ) -> Result<()> {
        self.extract_with_hook(map_dest, max_bytes, work_dir, |_, _, _| Ok(None))
    }

    pub fn extract_with_hook(
        &mut self,
        mut map_dest: impl FnMut(&Path) -> Option<PathBuf>,
        max_bytes: u64,
        work_dir: &Path,
        mut on_zip_entry: impl FnMut(u64, &mut dyn Read, &mut File) -> Result<Option<u64>>,
    ) -> Result<()> {
        let free = crate::checks::available(work_dir)?;
        check_size(self.total_bytes, max_bytes, free)?;
        let mut left = self.total_bytes;

        match &mut self.inner {
            SourceInner::Zip { zip, indices } => {
                for (i, meta) in self.entries.iter().enumerate() {
                    let Some(to) = map_dest(&meta.path) else { continue };
                    fs::create_dir_all(to.parent().context("a file without folder")?)?;
                    let mut entry = zip
                        .by_index(indices[i])
                        .context("不支持这种 zip 压缩方式，请重新压缩或手动解压后点「导入文件夹」")?;
                    let expected = entry.size();
                    let mut out = File::create_new(&to)?;
                    let written = match on_zip_entry(expected, &mut entry, &mut out)? {
                        Some(w) => w,
                        None => io::copy(&mut entry.take(expected.min(left) + 1), &mut out)?,
                    };
                    ensure!(written == expected, "解压后的文件大小与压缩包记录不符");
                    left = left.checked_sub(written).context("解压后太大了")?;
                }
                Ok(())
            }
            SourceInner::SevenZ { path } => {
                let mut dests: HashMap<PathBuf, (PathBuf, u64)> = HashMap::new();
                for meta in &self.entries {
                    if let Some(to) = map_dest(&meta.path) {
                        ensure!(
                            dests.insert(meta.path.clone(), (to, meta.size)).is_none(),
                            "压缩包里有重复文件：{}",
                            meta.path.display()
                        );
                    }
                }
                let mut reader = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty())
                    .context("无法打开 7z 压缩包")?;
                let mut extract_err: Option<anyhow::Error> = None;
                let res = reader.for_each_entries_with_decision(|entry, r| {
                    if entry.is_directory || entry.is_anti_item {
                        return Ok(sevenz_rust2::EntryDecision::Continue);
                    }
                    let rel = match normalize_and_validate(&entry.name) {
                        Ok(Some(r)) => r,
                        Ok(None) => return Ok(sevenz_rust2::EntryDecision::Continue),
                        Err(e) => {
                            extract_err = Some(e);
                            return Ok(sevenz_rust2::EntryDecision::Stop);
                        }
                    };
                    let Some((to, expected)) = dests.remove(&rel) else {
                        return Ok(sevenz_rust2::EntryDecision::Continue);
                    };
                    let mut step = || -> Result<()> {
                        fs::create_dir_all(to.parent().context("目标路径无效")?)?;
                        let mut out = File::create_new(&to)?;
                        let written = io::copy(&mut r.take(expected.min(left) + 1), &mut out)?;
                        ensure!(written == expected, "解压后的文件大小与压缩包记录不符");
                        left = left.checked_sub(written).context("解压后太大了")?;
                        Ok(())
                    };
                    if let Err(e) = step() {
                        extract_err = Some(e);
                        return Ok(sevenz_rust2::EntryDecision::Stop);
                    }
                    Ok(sevenz_rust2::EntryDecision::Continue)
                });
                if let Some(e) = extract_err {
                    return Err(e);
                }
                res.map_err(|e| anyhow::anyhow!("解压 7z 失败：{e}"))?;
                ensure!(dests.is_empty(), "7z 压缩包内容不完整");
                Ok(())
            }
            SourceInner::Rar { archive, encoding } => {
                let mut dests: HashMap<PathBuf, (PathBuf, u64)> = HashMap::new();
                for meta in &self.entries {
                    if let Some(to) = map_dest(&meta.path) {
                        ensure!(
                            dests.insert(meta.path.clone(), (to, meta.size)).is_none(),
                            "压缩包里有重复文件：{}",
                            meta.path.display()
                        );
                    }
                }
                let remaining_budget = Arc::new(Mutex::new(left));
                let written_sizes = Arc::new(Mutex::new(HashMap::<PathBuf, u64>::new()));
                let mut planned = dests;
                let expected_sizes: HashMap<PathBuf, u64> =
                    planned.iter().map(|(k, (_, sz))| (k.clone(), *sz)).collect();
                let enc = *encoding;
                let open_err: Arc<Mutex<Option<anyhow::Error>>> = Arc::new(Mutex::new(None));
                let open_err_cb = Arc::clone(&open_err);

                let res = archive.extract_to(None, |meta| {
                    if meta.is_directory {
                        return Ok(Box::new(io::sink()));
                    }
                    let decoded = decode_rar_name(&meta.name, enc);
                    let rel = match normalize_and_validate(&decoded) {
                        Ok(Some(r)) => r,
                        Ok(None) => return Ok(Box::new(io::sink())),
                        Err(e) => {
                            *open_err_cb.lock().unwrap() = Some(e);
                            return Err(rars::Error::from(io::Error::other("unsafe archive path")));
                        }
                    };
                    let Some((to, expected)) = planned.remove(&rel) else {
                        return Ok(Box::new(io::sink()));
                    };
                    let make = || -> Result<File> {
                        fs::create_dir_all(to.parent().context("目标路径无效")?)?;
                        Ok(File::create_new(&to)?)
                    };
                    match make() {
                        Ok(file) => Ok(Box::new(BudgetFileWriter {
                            key: rel,
                            file,
                            expected,
                            written: 0,
                            budget: Arc::clone(&remaining_budget),
                            recorded: Arc::clone(&written_sizes),
                        })),
                        Err(e) => {
                            *open_err_cb.lock().unwrap() = Some(e);
                            Err(rars::Error::from(io::Error::other("cannot create output file")))
                        }
                    }
                });
                if let Some(e) = open_err.lock().unwrap().take() {
                    return Err(e);
                }
                if let Err(e) = res {
                    if matches!(e.kind(), rars::ErrorKind::PasswordRequired) {
                        bail!("{PASSWORD_MSG}");
                    }
                    bail!("解压 rar 失败：{e}");
                }
                ensure!(planned.is_empty(), "rar 压缩包内容不完整");
                let sizes = written_sizes.lock().unwrap();
                for (key, expected) in expected_sizes {
                    let got = sizes.get(&key).copied().unwrap_or(0);
                    ensure!(got == expected, "解压后的文件大小与压缩包记录不符：{}", key.display());
                }
                Ok(())
            }
            SourceInner::Dir { sources, root, .. } => {
                let _ = root;
                for (i, meta) in self.entries.iter().enumerate() {
                    let Some(to) = map_dest(&meta.path) else { continue };
                    fs::create_dir_all(to.parent().context("目标路径无效")?)?;
                    let mut input =
                        plain_file(&sources[i])?.with_context(|| format!("{} 已被移走", sources[i].display()))?;
                    let mut out = File::create_new(&to)?;
                    let written = io::copy(&mut std::io::Read::by_ref(&mut input).take(meta.size.min(left) + 1), &mut out)?;
                    ensure!(written == meta.size, "复制时文件大小发生变化：{}", sources[i].display());
                    left = left.checked_sub(written).context("文件夹内容过大")?;
                }
                Ok(())
            }
        }
    }
}

fn walk_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    entries: &mut Vec<EntryMeta>,
    sources: &mut Vec<PathBuf>,
    total_bytes: &mut u64,
) -> Result<()> {
    ensure!(depth <= MAX_DIR_DEPTH, "文件夹层级过深，已停止导入");
    let _guard = directory_handle(dir)?;
    let mut children: Vec<_> = fs::read_dir(dir)
        .with_context(|| format!("无法读取文件夹 {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()?;
    children.sort_by_key(|e| e.file_name());
    for entry in children {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).with_context(|| format!("无法检查 {}", path.display()))?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "{} 存在路径重定向，已停止导入",
            path.display()
        );
        if meta.is_dir() {
            if entry.file_name().eq_ignore_ascii_case("__MACOSX") {
                continue;
            }
            walk_dir(root, &path, depth + 1, entries, sources, total_bytes)?;
        } else if meta.is_file() {
            ensure!(entries.len() < MAX_DIR_FILES, "文件夹内文件数量超过上限（{MAX_DIR_FILES}），已停止导入");
            let rel_raw = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            let Some(rel) = normalize_and_validate(&rel_raw)? else { continue };
            let size = meta.len();
            *total_bytes = total_bytes.checked_add(size).context("文件夹内容过大")?;
            entries.push(EntryMeta { path: rel, size });
            sources.push(path);
        }
    }
    Ok(())
}

struct PeekWriter {
    rel: PathBuf,
    limit: usize,
    buf: Vec<u8>,
    out: Arc<Mutex<HashMap<PathBuf, Vec<u8>>>>,
}

impl Write for PeekWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let room = self.limit.saturating_sub(self.buf.len());
        if room > 0 {
            self.buf.extend_from_slice(&data[..data.len().min(room)]);
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PeekWriter {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            if let Ok(mut map) = self.out.lock() {
                map.insert(std::mem::take(&mut self.rel), std::mem::take(&mut self.buf));
            }
        }
    }
}

struct BudgetFileWriter {
    key: PathBuf,
    file: File,
    expected: u64,
    written: u64,
    budget: Arc<Mutex<u64>>,
    recorded: Arc<Mutex<HashMap<PathBuf, u64>>>,
}

impl Write for BudgetFileWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let len = data.len() as u64;
        let next = self.written.checked_add(len).ok_or_else(|| io::Error::other("size overflow"))?;
        if next > self.expected {
            return Err(io::Error::other("解压后的文件大小超出压缩包记录"));
        }
        {
            let mut left = self.budget.lock().unwrap();
            if len > *left {
                return Err(io::Error::other("解压后的总大小超出限制"));
            }
            *left -= len;
        }
        self.file.write_all(data)?;
        self.written = next;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Drop for BudgetFileWriter {
    fn drop(&mut self) {
        if let Ok(mut map) = self.recorded.lock() {
            map.insert(std::mem::take(&mut self.key), self.written);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hw_archive_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_7z(path: &Path, dirs: &[&str], files: &[(&str, &[u8])]) {
        let mut w = sevenz_rust2::ArchiveWriter::create(path).unwrap();
        for dir in dirs {
            w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_directory(dir), None::<&[u8]>).unwrap();
        }
        for (name, data) in files {
            let entry = sevenz_rust2::ArchiveEntry::new_file(name);
            w.push_archive_entry(entry, Some(*data)).unwrap();
        }
        w.finish().unwrap();
    }

    fn make_rar(path: &Path, version: rars::ArchiveVersion, files: &[(&str, &[u8])]) {
        let mut b = rars::Builder::new(version);
        for (name, data) in files {
            b.add_bytes(name.as_bytes().to_vec(), data.to_vec(), None, None).unwrap();
        }
        b.write_to_path(path, None).unwrap();
    }

    #[test]
    fn supports_zip_with_multiple_compression_methods_and_chinese_names() {
        let tmp = TempDir::new("zip_methods");
        let arc = tmp.path().join("multi.zip");
        let mut z = ZipWriter::new(File::create(&arc).unwrap());
        let samples = [
            ("测试Mod/deflate.ini", b"[TextureOverrideA]\nhash=11111111\n".as_slice(), CompressionMethod::Deflated),
            ("测试Mod/bzip2.txt", b"bzip2 payload repeated repeated repeated".as_slice(), CompressionMethod::Bzip2),
            ("测试Mod/ppmd.txt", b"ppmd payload repeated repeated repeated".as_slice(), CompressionMethod::Ppmd),
        ];
        for (name, data, method) in samples {
            z.start_file(name, SimpleFileOptions::default().compression_method(method)).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();

        let mut src = Source::open(&arc).unwrap();
        assert_eq!(src.entries().len(), 3);
        assert!(src
            .any_file_matches(
                |p| p.extension().is_some_and(|e| e == "ini"),
                4096,
                |_, bytes| bytes.windows(16).any(|w| w == b"[TextureOverride"),
            )
            .unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        src.extract(|p| Some(out.join(p)), 10 << 20, &out).unwrap();
        assert_eq!(fs::read(out.join("测试Mod/bzip2.txt")).unwrap(), samples[1].1);
        assert_eq!(fs::read(out.join("测试Mod/ppmd.txt")).unwrap(), samples[2].1);
    }

    #[test]
    fn supports_7z_peek_extract_and_rejects_path_traversal() {
        let tmp = TempDir::new("7z");
        let arc = tmp.path().join("garud.7z");
        make_7z(
            &arc,
            &["角色外观", "__MACOSX"],
            &[
                ("角色外观/empty.txt", b""),
                ("角色外观/mod.ini", b"[TextureOverrideBody]\nhash = abcd1234\n"),
                ("角色外观/body.dds", b"DDS_PAYLOAD"),
                ("__MACOSX/._junk", b"ignore"),
            ],
        );
        let mut src = Source::open(&arc).unwrap();
        assert_eq!(src.entries().len(), 3);
        assert!(src
            .any_file_matches(
                |p| p.extension().is_some_and(|e| e == "ini"),
                4096,
                |_, bytes| String::from_utf8_lossy(bytes).contains("[TextureOverrideBody]"),
            )
            .unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        src.extract(|p| Some(out.join(p)), 10 << 20, &out).unwrap();
        assert_eq!(fs::read(out.join("角色外观/body.dds")).unwrap(), b"DDS_PAYLOAD");
        assert_eq!(fs::read(out.join("角色外观/empty.txt")).unwrap(), b"");

        let evil = tmp.path().join("evil.7z");
        make_7z(&evil, &[], &[("../escape.ini", b"[TextureOverrideBad]\n")]);
        assert!(Source::open(&evil).is_err());
    }

    #[test]
    fn supports_rar5_and_rar4_with_chinese_names() {
        let tmp = TempDir::new("rar");
        for (label, ver) in [("v5", rars::ArchiveVersion::Rar50), ("v4", rars::ArchiveVersion::Rar29)] {
            let arc = tmp.path().join(format!("mod_{label}.rar"));
            make_rar(
                &arc,
                ver,
                &[
                    ("外观包/outfit.ini", b"[ShaderOverrideTest]\nhash = 12345678\n"),
                    ("外观包/tex.dds", b"RAR_DDS_DATA"),
                ],
            );
            let mut src = Source::open(&arc).unwrap();
            assert_eq!(src.entries().len(), 2, "{label}");
            assert!(src
                .any_file_matches(
                    |p| p.extension().is_some_and(|e| e == "ini"),
                    4096,
                    |_, bytes| String::from_utf8_lossy(bytes).contains("[ShaderOverrideTest]"),
                )
                .unwrap());
            let out = tmp.path().join(format!("out_{label}"));
            fs::create_dir(&out).unwrap();
            src.extract(|p| Some(out.join(p)), 10 << 20, &out).unwrap();
            assert_eq!(fs::read(out.join("外观包/tex.dds")).unwrap(), b"RAR_DDS_DATA");
        }
    }

    #[test]
    fn supports_directory_source_preserves_dots_and_refuses_junctions() {
        let tmp = TempDir::new("dir");
        let mod_dir = tmp.path().join("Outfit v1.2");
        fs::create_dir_all(mod_dir.join("Sub")).unwrap();
        fs::write(mod_dir.join("Sub/skin.ini"), "[TextureOverrideX]\nhash = 11223344\n").unwrap();
        assert_eq!(default_id(&mod_dir).as_deref(), Some("Outfit v1.2"));
        assert_eq!(default_id(&tmp.path().join("pack.7z")).as_deref(), Some("pack"));

        let mut src = Source::open(&mod_dir).unwrap();
        assert_eq!(src.entries().len(), 1);
        assert!(src
            .any_file_matches(|_| true, 4096, |_, b| b.starts_with(b"[TextureOverrideX]"))
            .unwrap());
        let out = tmp.path().join("out");
        fs::create_dir(&out).unwrap();
        src.extract(|p| Some(out.join(p)), 10 << 20, &out).unwrap();
        assert!(out.join("Sub/skin.ini").is_file());

        // Junction inside directory must be rejected.
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();
        let link = mod_dir.join("linked");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}");
        assert!(Source::open(&mod_dir).is_err());
        fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn rejects_unknown_or_corrupt_archive() {
        let tmp = TempDir::new("bad");
        let bad = tmp.path().join("broken.rar");
        fs::write(&bad, b"not an archive at all").unwrap();
        assert!(Source::open(&bad).is_err());
    }
}
