//! Background Windows Named Pipe diagnostic listener (`\\.\pipe\HorizonWalkerPS_Diag`)
//! capturing real-time events pushed by `version.dll` (`hw-patch`).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};

const MAX_DIAG_LINES: usize = 200;

#[derive(Clone, Default)]
pub struct DiagLogBuffer {
    inner: Arc<Mutex<VecDeque<String>>>,
}

impl DiagLogBuffer {
    pub fn push(&self, line: String) {
        if let Ok(mut guard) = self.inner.lock() {
            if guard.len() >= MAX_DIAG_LINES {
                guard.pop_front();
            }
            guard.push_back(line);
        }
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.inner.lock().map(|g| g.iter().cloned().collect()).unwrap_or_default()
    }
}

pub fn spawn_pipe_listener(buf: DiagLogBuffer) {
    thread::Builder::new()
        .name("hw-diag-pipe".to_string())
        .spawn(move || loop {
            unsafe {
                let handle = CreateNamedPipeW(
                    w!(r"\\.\pipe\HorizonWalkerPS_Diag"),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    4,
                    4096,
                    4096,
                    0,
                    None,
                );
                if handle == INVALID_HANDLE_VALUE {
                    thread::sleep(std::time::Duration::from_secs(2));
                    continue;
                }
                let _ = ConnectNamedPipe(handle, None);
                let mut raw = [0u8; 4096];
                let mut read_bytes = 0u32;
                while ReadFile(handle, Some(&mut raw), Some(&mut read_bytes), None).is_ok() && read_bytes > 0 {
                    let msg = String::from_utf8_lossy(&raw[..read_bytes as usize]).trim().to_string();
                    if !msg.is_empty() {
                        tracing::info!("patch: {msg}");
                        buf.push(msg);
                    }
                }
                let _ = DisconnectNamedPipe(handle);
                let _ = CloseHandle(handle);
            }
        })
        .ok();
}
