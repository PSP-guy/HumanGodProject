//! Keep recent launcher diagnostics even during a long-running local session.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const LIMIT: usize = 4 * 1024 * 1024;

pub(crate) struct SessionLog {
    dir: PathBuf,
    file: File,
    written: usize,
}

impl SessionLog {
    pub(crate) fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let _pins = crate::process::location::pin(dir).map_err(io::Error::other)?;
        let path = dir.join("launcher.log");
        if path.try_exists()? {
            fs::rename(&path, dir.join("launcher.prev.log"))?;
        }
        Ok(Self { dir: dir.into(), file: File::create_new(path)?, written: 0 })
    }
}

impl Write for SessionLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let record = if bytes.len() > LIMIT { b"[oversized log entry omitted]\n".as_slice() } else { bytes };
        if self.written + record.len() > LIMIT {
            *self = Self::open(&self.dir)?;
        }
        self.file.write_all(record)?;
        self.written += record.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_during_a_session_and_after_restart() {
        let dir = std::env::temp_dir().join(format!("hw_rotation_{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let mut log = SessionLog::open(&dir).unwrap();
        let current = dir.join("launcher.log");
        let previous = dir.join("launcher.prev.log");
        log.write_all(&vec![b'x'; LIMIT]).unwrap();
        log.write_all(b"latest entry").unwrap();
        assert_eq!(previous.metadata().unwrap().len(), LIMIT as u64);
        assert_eq!(fs::read(&current).unwrap(), b"latest entry");
        drop(log);
        let mut log = SessionLog::open(&dir).unwrap();
        assert_eq!(fs::read(&previous).unwrap(), b"latest entry");
        log.write_all(&vec![b'y'; LIMIT + 1]).unwrap();
        assert!(current.metadata().unwrap().len() < 100);
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }
}
