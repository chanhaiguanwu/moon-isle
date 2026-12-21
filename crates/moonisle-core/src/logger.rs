use parking_lot::Mutex;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub ts: String,
    pub level: &'static str,
    pub scope: String,
    pub message: String,
}

impl LogEntry {
    pub fn format_line(&self) -> String {
        format!("[{}] [{}] [{}] {}", self.ts, self.level, self.scope, self.message)
    }
}

pub struct Logger {
    log_dir: PathBuf,
    file_path: PathBuf,
    debug_enabled: Mutex<bool>,
    ring: Mutex<VecDeque<LogEntry>>,
    ring_lines: Mutex<VecDeque<String>>,
    approx_bytes: AtomicU64,
    revision: AtomicU64,
    max_bytes: u64,
}

impl Logger {
    pub fn new(log_dir: impl AsRef<Path>, debug: bool) -> Self {
        let dir = log_dir.as_ref().to_path_buf();
        let _ = fs::create_dir_all(&dir);
        let file_path = dir.join("macdesk-rs.log");
        let init_size = fs::metadata(&file_path).map(|m| m.len()).unwrap_or(0);

        // Seed in-memory tail ONCE at startup so runtime log viewing does 0 disk reads!
        let mut init_lines = VecDeque::with_capacity(240);
        if let Ok(raw) = fs::read_to_string(&file_path) {
            let all: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
            let start = all.len().saturating_sub(160);
            for l in &all[start..] {
                init_lines.push_back((*l).to_string());
            }
        }

        Self {
            file_path,
            log_dir: dir,
            debug_enabled: Mutex::new(debug),
            ring: Mutex::new(VecDeque::with_capacity(256)),
            ring_lines: Mutex::new(init_lines),
            approx_bytes: AtomicU64::new(init_size),
            revision: AtomicU64::new(1),
            max_bytes: 2 * 1024 * 1024,
        }
    }

    pub fn set_debug(&self, enabled: bool) {
        *self.debug_enabled.lock() = enabled;
    }

    pub fn is_debug(&self) -> bool {
        *self.debug_enabled.lock()
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn info(&self, scope: &str, msg: impl AsRef<str>) {
        self.write("INFO", scope, msg.as_ref());
    }

    pub fn warn(&self, scope: &str, msg: impl AsRef<str>) {
        self.write("WARN", scope, msg.as_ref());
    }

    pub fn error(&self, scope: &str, msg: impl AsRef<str>) {
        self.write("ERROR", scope, msg.as_ref());
    }

    pub fn debug(&self, scope: &str, msg: impl AsRef<str>) {
        if *self.debug_enabled.lock() {
            self.write("DEBUG", scope, msg.as_ref());
        }
    }

    fn write(&self, level: &'static str, scope: &str, msg: &str) {
        let ts = chrono::Local::now().format("%H:%M:%S%.3f").to_string();
        let formatted = format!("[{ts}] [{level}] [{scope}] {msg}");
        let disk_line = format!("{formatted}\n");
        {
            let mut r = self.ring.lock();
            if r.len() >= 256 {
                r.pop_front();
            }
            r.push_back(LogEntry {
                ts,
                level,
                scope: scope.to_string(),
                message: msg.to_string(),
            });
        }
        {
            let mut rl = self.ring_lines.lock();
            if rl.len() >= 240 {
                rl.pop_front();
            }
            rl.push_back(formatted);
        }

        let prev_size = self
            .approx_bytes
            .fetch_add(disk_line.len() as u64, Ordering::Relaxed);
        if prev_size >= self.max_bytes {
            // Rotate up to 2 backups (6 MB hard cap)
            let bak2 = self.log_dir.join("macdesk-rs.2.log");
            let bak1 = self.log_dir.join("macdesk-rs.1.log");
            let _ = fs::remove_file(&bak2);
            let _ = fs::rename(&bak1, &bak2);
            let _ = fs::rename(&self.file_path, &bak1);
            self.approx_bytes
                .store(disk_line.len() as u64, Ordering::Relaxed);
        }
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file_path)
        {
            let _ = f.write_all(disk_line.as_bytes());
        }
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn recent(&self, limit: usize) -> Vec<LogEntry> {
        let r = self.ring.lock();
        r.iter().rev().take(limit).cloned().collect()
    }

    /// Reads the newest `limit` formatted lines purely from in-memory ring buffer (zero disk I/O!).
    pub fn read_tail_lines(&self, limit: usize) -> Vec<String> {
        let rl = self.ring_lines.lock();
        let start = rl.len().saturating_sub(limit);
        rl.iter().skip(start).cloned().collect()
    }

    pub fn clear(&self) {
        self.ring.lock().clear();
        self.ring_lines.lock().clear();
        let _ = fs::write(&self.file_path, "");
        self.approx_bytes.store(0, Ordering::Relaxed);
        self.info("log", "日志已清空");
    }

    pub fn file_size_kb(&self) -> u64 {
        self.approx_bytes.load(Ordering::Relaxed).div_ceil(1024)
    }

    pub fn log_file(&self) -> &Path {
        &self.file_path
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }
}
