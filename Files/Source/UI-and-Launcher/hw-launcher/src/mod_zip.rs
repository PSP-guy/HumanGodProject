//! Brings mods from a zip into the library. All of it is unpacked and checked beside the library first, so a bad zip
//! changes nothing.

use std::collections::BTreeSet;
use std::fs;
#[cfg(test)]
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};
use hw_mods::{Library, Mod};
use windows::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};

const MARK: &str = "mod.json";
/// The largest mod so far has 100 MB. Anything beyond this is a mistake, or made to fill the disk.
const MOST_BYTES: u64 = 8 << 30;
/// In the folder of the library's parent: what is being unpacked, and what was replaced by a newer one.
const WORK: &str = "mods_import";
const REPLACED: &str = "mods_replaced";

pub struct Imported {
    pub id: String,
    pub name: String,
    /// Where the one is now that was there before.
    pub replaced: Option<PathBuf>,
}

mod transaction;
use crate::process::location::{directory_handle, plain_file};
pub use transaction::recover;
use transaction::CHOICE;

struct Unpacked {
    folder: PathBuf,
    id: String,
    name: String,
}

pub fn import(
    library: &Library,
    from: &Path,
    activate: impl FnOnce(&[Imported]) -> Result<()>,
) -> Result<Vec<Imported>> {
    let home = library.folder.parent().context("the library has no parent")?;
    recover(home)?;
    let work = transaction::Work::create(home)?;
    let result = stage(library, from, home, &work.root, activate);
    work.finish();
    result.map_err(crate::process::preflight::explain)
}

fn stage(
    library: &Library,
    from: &Path,
    home: &Path,
    work: &Path,
    activate: impl FnOnce(&[Imported]) -> Result<()>,
) -> Result<Vec<Imported>> {
    let _work = directory_handle(work)?;
    let mods = unpack(from, work).context("没有导入，现有的 Mod 没有变化")?;
    fs::create_dir_all(&library.folder)?;
    let _mods = directory_handle(&library.folder)?;
    let backups = home.join(REPLACED);
    let cache = home.join("mods_cache");
    let _cache = if cache.try_exists()? {
        let handle = directory_handle(&cache)?;
        plain_file(&cache.join("seen.json"))?;
        Some(handle)
    } else {
        None
    };
    if let Some(file) = plain_file(&library.folder.join(CHOICE))? {
        let selection: serde_json::Value = serde_json::from_reader(file).context("请检查原有的 enabled.json")?;
        ensure!(
            selection.get("enabled").and_then(|a| a.as_array()).is_some_and(|ids| ids.iter().all(|i| i.is_string())),
            "请检查原有的 enabled.json"
        );
    }
    let known = library.list();
    let mut enabled: Vec<_> = known.iter().filter(|e| e.is_on).map(|e| e.id.clone()).collect();
    let mut places = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut reserved = BTreeSet::new();
    let mut hold_backups = None;
    let ready = work.join("ready");
    fs::create_dir(&ready)?;
    let mut imported = Vec::new();
    for new in mods {
        ensure!(names.insert(new.name.clone()), "压缩包里有两个同名的 Mod「{}」", new.name);
        let mut matches = known.iter().filter(|old| {
            old.id.eq_ignore_ascii_case(&new.id) || old.content.as_ref().is_ok_and(|m| m.manifest.name == new.name)
        });
        let old = matches.next();
        ensure!(matches.next().is_none(), "「{}」同时匹配多个 Mod，请检查名称和文件夹", new.name);
        let id = old.map_or(new.id, |old| old.id.clone());
        component(&id)?;
        ensure!(
            !id.eq_ignore_ascii_case(CHOICE)
                && !id.eq_ignore_ascii_case("enabled.json.new")
                && places.insert(id.to_lowercase()),
            "Mod 文件夹名称冲突：{id}"
        );
        let place = library.folder.join(&id);
        let replaced = if old.is_some() {
            directory_handle(&place)?;
            ensure!(plain_file(&place.join(MARK))?.is_some(), "已有文件夹 {id} 不是 Mod，请先检查");
            if hold_backups.is_none() && backups.try_exists()? {
                hold_backups = Some(directory_handle(&backups)?);
            }
            let mut name = id.clone();
            let mut n = 1;
            while backups.join(&name).try_exists()? || !reserved.insert(name.to_lowercase()) {
                n += 1;
                name = format!("{id} ({n})");
            }
            Some(backups.join(name))
        } else {
            ensure!(!place.try_exists()?, "已有同名文件或文件夹：{id}");
            None
        };
        if !enabled.contains(&id) {
            enabled.push(id.clone());
        }
        crate::config::move_new(&new.folder, &ready.join(&id))?;
        imported.push(Imported { id, name: new.name, replaced });
    }
    // Generate the selection privately. Never write through an existing enabled.json.new in the library.
    Library::new(ready, cache).enable(&enabled)?;
    if hold_backups.is_none() && imported.iter().any(|m| m.replaced.is_some()) {
        fs::create_dir(&backups)?;
        hold_backups = Some(directory_handle(&backups)?);
    }
    transaction::install(home, &imported, || activate(&imported))?;
    drop(hold_backups);
    Ok(imported)
}

fn component(name: &str) -> Result<()> {
    ensure!(!name.contains(['/', '\\']) && safe(name)?.components().count() == 1, "无效的 Mod 文件夹名");
    Ok(())
}

/// Every mod in the archive or folder in a folder of its own, complete and readable.
fn unpack(from: &Path, work: &Path) -> Result<Vec<Unpacked>> {
    let mut src = crate::archive::Source::open(from)?;
    let is_mark = |path: &Path| path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(MARK));
    let mut roots: Vec<PathBuf> = src
        .entries()
        .iter()
        .filter(|e| is_mark(&e.path))
        .map(|e| e.path.parent().unwrap_or(Path::new("")).into())
        .collect();
    // A copy that somebody keeps inside a mod is not another mod.
    roots.sort();
    roots.dedup_by(|inner, outer| inner.starts_with(outer));
    ensure!(!roots.is_empty(), "没有找到 {MARK}，它不是 Mod。如果里面还有一个压缩包，请先解压出来");

    let mut planned = Vec::with_capacity(roots.len());
    for (at, root) in roots.iter().enumerate() {
        // Without a folder of its own inside the source it gets the source's own name.
        let id = match root.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None => crate::archive::default_id(from).context("压缩包没有名字")?,
        };
        component(&id)?;
        let folder = work.join(at.to_string()).join(&id);
        planned.push((root.clone(), id, folder));
    }

    src.extract_with_hook(
        |entry_path| {
            for (root, _, folder) in &planned {
                if let Ok(inside) = entry_path.strip_prefix(root) {
                    return Some(folder.join(inside));
                }
            }
            None
        },
        MOST_BYTES,
        work,
        |expected, entry, out| {
            #[cfg(test)]
            if expected > 1 << 20 && tests::partial_write() {
                io::copy(&mut entry.take(1 << 20), out)?;
                tests::checkpoint("extract")?;
                return Err(io::Error::from_raw_os_error(112).into());
            }
            #[cfg(not(test))]
            let _ = (expected, entry, out);
            Ok(None)
        },
    )?;

    let mut mods = Vec::with_capacity(planned.len());
    for (_, id, folder) in planned {
        let name = Mod::read(&folder).with_context(|| format!("「{id}」不能用"))?.manifest.name;
        mods.push(Unpacked { folder, id, name });
    }
    Ok(mods)
}

#[cfg(test)]
fn check_size(declared: u64, free: u64) -> Result<()> {
    crate::archive::check_size(declared, MOST_BYTES, free)
}

/// Older programs write names the way the console of Windows does, and nothing in the zip tells which way it was.
pub(crate) fn name_of(raw: &[u8]) -> String {
    let name = String::from_utf8(raw.to_vec()).unwrap_or_else(|_| {
        // One letter never needs more than one place for each byte.
        let mut wide = vec![0; raw.len()];
        // SAFETY: both slices live through the call and bring their lengths.
        let length = unsafe { MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), raw, Some(&mut wide)) };
        String::from_utf16_lossy(&wide[..usize::try_from(length).unwrap_or(0)])
    });
    name.replace('\\', "/")
}

/// Only plain names below the folder, none that Windows understands in another way.
pub(crate) fn safe(name: &str) -> Result<PathBuf> {
    let path = PathBuf::from(name);
    ensure!(path.components().next().is_some(), "没有名字");
    for part in path.components() {
        let Component::Normal(part) = part else { bail!("它指向别的文件夹") };
        let part = part.to_string_lossy();
        let is_plain = !part.contains([':', '*', '?', '"', '<', '>', '|', '\0']) && !part.ends_with(['.', ' ']);
        let base = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
        let device = matches!(base.as_str(), "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
            || ["COM", "LPT"]
                .iter()
                .any(|p| base.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n)));
        ensure!(is_plain && !device, "Windows 不能用这个名字");
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    /// A folder that goes away with this.
    struct Work(PathBuf);

    impl Work {
        fn new(path: PathBuf) -> Result<Self> {
            fs::create_dir(&path).with_context(|| format!("无法创建 {}", path.display()))?;
            Ok(Self(path))
        }
    }

    impl Drop for Work {
        fn drop(&mut self) {
            if let Err(e) = fs::remove_dir_all(&self.0) {
                tracing::warn!("cannot delete {}: {e}", self.0.display());
            }
        }
    }

    fn import(library: &Library, from: &Path) -> Result<Vec<Imported>> {
        super::import(library, from, |_| Ok(()))
    }

    thread_local! {
        static STEP: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    }

    pub(super) fn partial_write() -> bool {
        matches!(STEP.get(), "full" | "extract")
    }

    pub(super) fn checkpoint(point: &str) -> Result<()> {
        if STEP.get() == point {
            std::process::exit(87);
        }
        Ok(())
    }

    const GOOD: &str = r#"{"format": 1, "name": "好"}"#;

    fn home(name: &str) -> (Work, Library) {
        let home = std::env::temp_dir().join(format!("hw-mod-zip-{name}-{}", std::process::id()));
        let library = Library::new(home.join("mods"), home.join("mods_cache"));
        (Work::new(home).unwrap(), library)
    }

    fn zip(home: &Work, name: &str, files: &[(&str, &str)]) -> PathBuf {
        let path = home.0.join(name);
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for (name, text) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn ids(library: &Library) -> Vec<String> {
        library.list().into_iter().map(|m| m.id).collect()
    }

    #[test]
    fn mods_are_found_wherever_they_are_in_the_zip() {
        let (home, library) = home("places");
        import(&library, &zip(&home, "平铺.zip", &[("mod.json", GOOD), ("note.txt", "x")])).unwrap();
        assert_eq!(ids(&library), ["平铺"]);
        let two = [
            ("all/a/mod.json", r#"{"format": 1, "name": "A"}"#),
            ("all/a/old/mod.json", "not one of its own"),
            ("all/b/mod.json", r#"{"format": 1, "name": "B"}"#),
        ];
        assert_eq!(import(&library, &zip(&home, "two.zip", &two)).unwrap().len(), 2);
        // Import also enables now. Previously enabled entries retain their place.
        assert_eq!(ids(&library), ["平铺", "a", "b"]);
        assert!(library.list().iter().all(|m| m.is_on));
        assert!(library.folder.join("a/old/mod.json").is_file());
        assert!(!home.0.join(WORK).exists());
    }

    #[test]
    fn a_newer_one_replaces_the_old_one_and_keeps_it_beside() {
        let (home, library) = home("newer");
        import(&library, &zip(&home, "1.zip", &[("one/mod.json", GOOD), ("one/own.txt", "mine")])).unwrap();
        let new = import(&library, &zip(&home, "2.zip", &[("two/mod.json", GOOD)])).unwrap();
        assert_eq!((ids(&library), new[0].id.as_str()), (vec!["one".to_string()], "one"));
        assert!(!library.folder.join("one/own.txt").exists());
        assert_eq!(fs::read(new[0].replaced.as_ref().unwrap().join("own.txt")).unwrap(), b"mine");
    }

    #[test]
    fn a_bad_zip_changes_nothing() {
        let (home, library) = home("bad");
        import(&library, &zip(&home, "good.zip", &[("mod.json", GOOD)])).unwrap();
        let bad: [&[(&str, &str)]; 7] = [
            &[("readme.txt", "no mod")],
            &[("mod.json", "{")],
            &[("mod.json", GOOD), ("../out.txt", "x")],
            &[("mod.json", GOOD), ("C:/out.txt", "x")],
            &[("mod.json", GOOD), ("a.txt:hidden", "x")],
            &[("a/mod.json", GOOD), ("b/mod.json", GOOD)],
            &[("good/mod.json", GOOD), ("other/mod.json", "{")],
        ];
        for files in bad {
            assert!(import(&library, &zip(&home, "bad.zip", files)).is_err(), "{files:?}");
        }
        fs::write(home.0.join("no.zip"), "not a zip").unwrap();
        assert!(import(&library, &home.0.join("no.zip")).is_err());
        assert_eq!(ids(&library), ["good"]);
        assert!(!home.0.join(WORK).exists() && !home.0.join(REPLACED).exists() && !home.0.join("out.txt").exists());
    }

    #[test]
    fn interrupted_batch_keeps_every_original() {
        let (home, library) = home("batch");
        import(&library, &zip(&home, "1.zip", &[("a/mod.json", GOOD), ("a/own", "own")])).unwrap();
        fs::write(library.folder.join("z"), "not a mod").unwrap();
        let two = zip(&home, "2.zip", &[("a/mod.json", GOOD), ("z/mod.json", r#"{"format":1,"name":"Z"}"#)]);
        assert!(import(&library, &two).is_err());
        assert_eq!(fs::read(library.folder.join("a/own")).unwrap(), b"own");
        assert_eq!(fs::read(library.folder.join("z")).unwrap(), b"not a mod");
    }

    #[test]
    fn unknown_workspace_is_never_erased() {
        let (home, library) = home("foreign");
        let work = home.0.join(WORK);
        fs::create_dir(&work).unwrap();
        fs::write(work.join("notes"), "mine").unwrap();
        let _ = import(&library, &zip(&home, "1.zip", &[("a/mod.json", GOOD)]));
        assert_eq!(fs::read(work.join("notes")).unwrap(), b"mine");
    }

    #[test]
    fn existing_backup_stays_intact() {
        let (home, library) = home("backup");
        let update = zip(&home, "one.zip", &[("a/mod.json", GOOD)]);
        import(&library, &update).unwrap();
        let old = home.0.join(REPLACED).join("a");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("mine"), "original").unwrap();
        import(&library, &update).unwrap();
        assert_eq!(fs::read(old.join("mine")).unwrap(), b"original");
    }

    #[test]
    fn ambiguous_names_are_not_updates() {
        let (home, library) = home("same");
        let path = zip(&home, "two.zip", &[("a/mod.json", GOOD), ("b/mod.json", GOOD)]);
        assert!(import(&library, &path).is_err());
        assert!(ids(&library).is_empty());
    }

    fn fixture(home: &Path, library: &Library) -> PathBuf {
        let old = library.folder.join("a");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(MARK), GOOD).unwrap();
        fs::write(old.join("own"), "original").unwrap();
        library.enable(&["a".into()]).unwrap();
        let path = home.join("large.zip");
        let mut z = ZipWriter::new(File::create(&path).unwrap());
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        z.start_file("a/big", opts).unwrap();
        for _ in 0..64 {
            z.write_all(&[42; 65536]).unwrap();
        }
        for (file, data) in [("a/mod.json", GOOD), ("b/mod.json", r#"{"format":1,"name":"B"}"#)] {
            z.start_file(file, opts).unwrap();
            z.write_all(data.as_bytes()).unwrap();
        }
        z.finish().unwrap();
        path
    }

    #[test]
    fn space_failure_and_retry() {
        let (home, library) = home("space");
        let path = fixture(&home.0, &library);
        assert!(check_size(MOST_BYTES + 1, u64::MAX).is_err());
        assert!(check_size(4 << 20, 3 << 20).is_err());
        assert!(check_size(4 << 20, 20 << 20).is_ok());
        let before = fs::read(library.folder.join(CHOICE)).unwrap();
        STEP.set("full");
        let err = import(&library, &path).err().unwrap();
        STEP.set("");
        assert!(format!("{err:#}").contains("空间不足"));
        assert!(!home.0.join(WORK).exists());
        for _ in 0..2 {
            assert!(super::import(&library, &path, |_| Err(io::Error::from_raw_os_error(112).into())).is_err());
            assert_eq!(fs::read(library.folder.join("a/own")).unwrap(), b"original");
            assert_eq!(fs::read(library.folder.join(CHOICE)).unwrap(), before);
            assert!(!library.folder.join("b").exists());
        }
        assert_eq!(import(&library, &path).unwrap().len(), 2);
        assert_eq!(library.folder.join("a/big").metadata().unwrap().len(), 4 << 20);
    }

    #[test]
    fn restart_after_interruption() {
        let points = ["extract", "backup", "placed", "selection", "undo", "committed"];
        if let Ok(point) = std::env::var("HW_MOD_CRASH") {
            let root = std::env::current_dir().unwrap();
            assert!(root.starts_with(std::env::temp_dir()) && root.join("test.fixture").is_file());
            let library = Library::new(root.join("mods"), root.join("mods_cache"));
            STEP.set(points.into_iter().find(|p| *p == point).unwrap());
            super::import(&library, &root.join("large.zip"), |_| {
                ensure!(point != "undo", "simulate activation failure");
                Ok(())
            })
            .unwrap();
            panic!("checkpoint missed");
        }
        let (home, library) = home("crash");
        let path = fixture(&home.0, &library);
        fs::write(home.0.join("test.fixture"), "").unwrap();
        let before = fs::read(library.folder.join(CHOICE)).unwrap();
        for point in points {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "mod_zip::tests::restart_after_interruption", "--nocapture"])
                .current_dir(&home.0)
                .env("HW_MOD_CRASH", point)
                .output()
                .unwrap();
            assert_eq!(child.status.code(), Some(87), "{point} {child:?}");
            recover(&home.0).unwrap();
            recover(&home.0).unwrap();
            assert!(!home.0.join(WORK).exists());
            if point == "committed" {
                assert!(library.folder.join("a/big").is_file());
                assert_eq!(fs::read(home.0.join(REPLACED).join("a/own")).unwrap(), b"original");
                assert_eq!(ids(&library), ["a", "b"]);
            } else {
                assert_eq!(fs::read(library.folder.join("a/own")).unwrap(), b"original");
                assert_eq!(fs::read(library.folder.join(CHOICE)).unwrap(), before);
                assert_eq!(ids(&library), ["a"]);
            }
        }
        assert_eq!(import(&library, &path).unwrap().len(), 2);
    }

    #[test]
    fn names_are_read_in_both_ways() {
        assert_eq!(name_of("剧本\\a.txt".as_bytes()), "剧本/a.txt");
        assert!(!name_of(&[0xbe, 0xe7, 0xb1, 0xbe]).is_empty());
    }

    #[test]
    fn imports_native_mods_from_7z_rar_and_directory() {
        let (home, library) = home("formats");

        // .7z
        let p7z = home.0.join("pack7z.7z");
        let mut w = sevenz_rust2::ArchiveWriter::create(&p7z).unwrap();
        w.push_archive_entry(
            sevenz_rust2::ArchiveEntry::new_file("from7z/mod.json"),
            Some(r#"{"format": 1, "name": "来自7z"}"#.as_bytes()),
        )
        .unwrap();
        w.finish().unwrap();
        import(&library, &p7z).unwrap();

        // .rar (RAR5)
        let prar = home.0.join("packrar.rar");
        let mut b = rars::Builder::new(rars::ArchiveVersion::Rar50);
        b.add_bytes(b"fromrar/mod.json".to_vec(), r#"{"format": 1, "name": "来自RAR"}"#.as_bytes().to_vec(), None, None)
            .unwrap();
        b.write_to_path(&prar, None).unwrap();
        import(&library, &prar).unwrap();

        // Already-extracted directory with dot in name
        let pdir = home.0.join("FolderMod v1.2");
        fs::create_dir(&pdir).unwrap();
        fs::write(pdir.join("mod.json"), r#"{"format": 1, "name": "来自文件夹"}"#).unwrap();
        import(&library, &pdir).unwrap();

        assert_eq!(ids(&library), ["from7z", "fromrar", "FolderMod v1.2"]);
    }
}
