//! The files that take long to make. Many are made at the same time, and one that would be the same as the last time is
//! taken from there.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;

use anyhow::{ensure, Context, Result};
use xxhash_rust::xxh3::Xxh3;

/// A costume takes some hundred megabytes while it is made.
const MOST_WORKERS: usize = 8;

/// The names of files, by the stamp of what they are made from.
pub type Made = BTreeMap<String, Vec<String>>;

/// What was made the last time: a folder and what is in it.
#[derive(Default)]
pub struct Last {
    pub folder: PathBuf,
    pub made: Made,
}

/// What the player sees meanwhile. `all` is 0 while nobody knows how much there is to do.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Progress {
    pub step: &'static str,
    pub done: usize,
    pub all: usize,
}

pub type Tell<'a> = &'a (dyn Fn(Progress) + Sync);

pub(super) struct Job<'a> {
    /// Comes before the reason when it fails.
    pub what: String,
    /// Everything that decides what comes out, besides the game and this program: a text, and the content of files.
    pub from: String,
    pub files: Vec<PathBuf>,
    /// Where the new files belong, in the order in which `make` returns them.
    pub to: Vec<PathBuf>,
    pub make: Box<dyn FnOnce() -> Result<Vec<Vec<u8>>> + Send + Sync + 'a>,
}

impl Job<'_> {
    fn stamp(&self) -> Result<String> {
        let mut hash = Xxh3::new();
        hash.update(self.from.as_bytes());
        for file in &self.files {
            let data = fs::read(file).with_context(|| format!("无法读取 {}", file.display()))?;
            hash.update(&data.len().to_le_bytes());
            hash.update(&data);
        }
        Ok(format!("{:032x}", hash.digest128()))
    }

    /// Returns the stamp and the names of the files.
    fn run(self, last: &Last) -> Result<(String, Vec<String>)> {
        let stamp = self.stamp()?;
        let known = last.made.get(&stamp).filter(|names| names.len() == self.to.len());
        let is_taken = known
            .is_some_and(|names| self.to.iter().zip(names).all(|(to, name)| take(&last.folder.join(name), to).is_ok()));
        if !is_taken {
            let made = (self.make)()?;
            ensure!(made.len() == self.to.len(), "another number of files than expected");
            for (to, data) in self.to.iter().zip(made) {
                // It may be the same file as one of the last time, which must stay as it is.
                let _ = fs::remove_file(to);
                fs::write(to, data).with_context(|| format!("无法写入 {}", to.display()))?;
            }
        }
        let name = |path: &PathBuf| path.file_name().map(|name| name.to_string_lossy().into_owned());
        Ok((stamp, self.to.iter().filter_map(name).collect()))
    }
}

/// One file under two names needs no time and no space. Not every disk can do that.
fn take(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::hard_link(from, to).or_else(|_| fs::copy(from, to).map(|_| ()))
}

/// Does the same with each of these at the same time. The results have the order of `all`.
pub(super) fn each<T: Send, R: Send>(all: Vec<T>, work: impl Fn(T) -> Result<R> + Sync) -> Result<Vec<R>> {
    let count = all.len();
    let all: Vec<Mutex<Option<T>>> = all.into_iter().map(|one| Mutex::new(Some(one))).collect();
    let next = AtomicUsize::new(0);
    let results = Mutex::new((0..count).map(|_| None).collect::<Vec<Option<Result<R>>>>());
    let lock = || results.lock().unwrap_or_else(PoisonError::into_inner);
    let take_some = || {
        while let Some((at, one)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|at| Some((at, all.get(at)?))) {
            let Some(one) = one.lock().unwrap_or_else(PoisonError::into_inner).take() else { continue };
            let result = work(one);
            lock()[at] = Some(result);
        }
    };
    thread::scope(|s| (0..workers(count)).for_each(|_| _ = s.spawn(take_some)));
    let results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.into_iter().map(|one| one.context("制作文件时程序出错了")?).collect()
}

fn workers(all: usize) -> usize {
    thread::available_parallelism().map_or(1, usize::from).min(MOST_WORKERS).min(all)
}

/// Of several that fail the first one is told, so that it is the same each time.
pub(super) fn run(jobs: Vec<Job>, last: &Last, tell: &dyn Fn(usize, usize)) -> Result<Made> {
    let all = jobs.len();
    let jobs: Vec<Mutex<Option<Job>>> = jobs.into_iter().map(|job| Mutex::new(Some(job))).collect();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let results = Mutex::new((Made::new(), None::<(usize, anyhow::Error)>));
    let lock = || results.lock().unwrap_or_else(PoisonError::into_inner);
    let work = || {
        while let Some((at, job)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|at| Some((at, jobs.get(at)?)))
        {
            let Some(job) = job.lock().unwrap_or_else(PoisonError::into_inner).take() else { continue };
            let what = job.what.clone();
            match job.run(last).context(what) {
                Ok((stamp, names)) => _ = lock().0.insert(stamp, names),
                Err(e) => {
                    // The ones before it are at work already and end as usual.
                    next.store(all, Ordering::Relaxed);
                    let failed = &mut lock().1;
                    if failed.as_ref().is_none_or(|f| at < f.0) {
                        *failed = Some((at, e));
                    }
                }
            }
            done.fetch_add(1, Ordering::Relaxed);
        }
    };
    let is_fine = thread::scope(|s| {
        let workers: Vec<_> = (0..workers(all)).map(|_| s.spawn(work)).collect();
        while !workers.iter().all(|w| w.is_finished()) {
            tell(done.load(Ordering::Relaxed), all);
            thread::sleep(std::time::Duration::from_millis(20));
        }
        workers.into_iter().all(|w| w.join().is_ok())
    });
    let (made, failed) = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    match failed {
        Some((_, e)) => Err(e),
        None if !is_fine => anyhow::bail!("制作文件时程序出错了"),
        None => Ok(made),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_result_has_its_place_and_the_first_error_is_told() {
        assert_eq!(each((0..50).collect(), |n| Ok(n * 2)).unwrap(), (0..50).map(|n| n * 2).collect::<Vec<_>>());
        assert!(each(Vec::<i32>::new(), Ok).unwrap().is_empty());
        let failed = each((0..50).collect(), |n| if n % 20 == 7 { anyhow::bail!("{n}") } else { Ok(n) });
        assert_eq!(failed.unwrap_err().to_string(), "7");
    }

    #[test]
    fn only_what_changed_is_made_again() {
        let root = std::env::temp_dir().join(format!("hw_jobs_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let count = AtomicUsize::new(0);
        let build = |name: &str, sources: &[&str], last: &Last| {
            let folder = root.join(name);
            fs::create_dir_all(&folder).unwrap();
            let job = |(i, source): (usize, &&str)| {
                let (file, text) = (root.join(format!("source{i}")), source.to_string());
                fs::write(&file, &text).unwrap();
                let count = &count;
                let make = move || {
                    count.fetch_add(1, Ordering::Relaxed);
                    ensure!(!text.starts_with("bad"), "{text}");
                    Ok(vec![text.into_bytes(), b"second".to_vec()])
                };
                let to = ["a", "b"].map(|end| folder.join(format!("{i}{end}"))).to_vec();
                Job { what: format!("job {i}"), from: "x".into(), files: vec![file], to, make: Box::new(make) }
            };
            let made = run(sources.iter().enumerate().map(job).collect(), last, &|_, _| {})?;
            anyhow::Ok(Last { folder, made })
        };
        let read = |last: &Last, name: &str| fs::read_to_string(last.folder.join(name)).unwrap();

        let first = build("first", &["one", "two", "three"], &Last::default()).unwrap();
        assert_eq!((read(&first, "1a"), read(&first, "1b")), ("two".into(), "second".into()));
        // The second source is another, and the third is in another place.
        fs::write(first.folder.join("0a"), "taken").unwrap();
        let second = build("second", &["one", "new", "three", "three"], &first).unwrap();
        assert_eq!(["0a", "1a", "2a", "3a"].map(|n| read(&second, n)), ["taken", "new", "three", "three"]);
        // What is missing is made, and what is written over is not the file of the last time.
        fs::remove_file(second.folder.join("0a")).unwrap();
        let third = build("third", &["one", "new"], &second).unwrap();
        assert_eq!((read(&third, "0a"), read(&third, "1a")), ("one".into(), "new".into()));
        assert_eq!(read(&first, "1a"), "two");

        let failed = build("bad", &["one", "bad 1", "bad 2"], &Last::default()).err().unwrap();
        assert_eq!(format!("{failed:#}"), "job 1: bad 1");
        // Three, then one, then one; of the last ones the second fails, and the third may have begun.
        assert!((7..=8).contains(&count.into_inner()));
        fs::remove_dir_all(&root).unwrap();
    }
}
