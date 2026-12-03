//! 原生 Rust `ttyS0` 串口控制台管理：日志落盘、启动完成探测与动态 DPI 下发。

use std::fs::OpenOptions;
use std::io;
use std::io::BufWriter;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use super::pipe::open_client_pipe;

const BOOT_MARKER_SUBSTR: &str = "init: processing action (sys.boot_completed=1)";

pub struct ConsoleHandle {
    booted: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    writer: Option<std::fs::File>,
}

impl ConsoleHandle {
    /// 连接 crosvm 的 `ttyS0` 服务端管道并启动非阻塞排空线程。
    pub fn connect(
        pipe_path: &str,
        log_path: PathBuf,
        token: String,
        timeout: Duration,
        stop: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let mut pipe_read = open_client_pipe(pipe_path, true, timeout, Some(&stop))?;
        let writer = pipe_read.try_clone()?;

        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let log_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)?;
        let diag_path = log_path.with_extension("reader.log");
        let diag = move |message: String| {
            if let Ok(mut file) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&diag_path)
            {
                let _ = writeln!(file, "{message}");
            }
        };

        let booted = Arc::new(AtomicBool::new(false));
        let reader_booted = Arc::clone(&booted);
        let reader_stop = Arc::clone(&stop);

        let reader_thread = thread::Builder::new()
            .name("openwsa-console".to_string())
            .spawn(move || {
                let mut log = BufWriter::new(log_file);
                let mut buf = [0u8; 4096];
                let mut line_acc = String::new();
                let mut total: u64 = 0;
                let mut heartbeat = Instant::now();
                while !reader_stop.load(Ordering::Relaxed) {
                    match pipe_read.read(&mut buf) {
                        Ok(0) => {
                            diag(format!("reader EOF after {total} bytes"));
                            break;
                        }
                        Err(err) => {
                            diag(format!("reader error after {total} bytes: {err}"));
                            break;
                        }
                        Ok(n) => {
                            total += n as u64;
                            if heartbeat.elapsed() >= Duration::from_secs(30) {
                                heartbeat = Instant::now();
                                diag(format!("reader alive, {total} bytes so far"));
                            }
                            let _ = log.write_all(&buf[..n]);
                            let _ = log.flush();
                            let chunk = String::from_utf8_lossy(&buf[..n]);
                            line_acc.push_str(&chunk);
                            while let Some(pos) = line_acc.find('\n') {
                                let line: String = line_acc.drain(..=pos).collect();
                                if line_matches_boot(&line, &token) {
                                    reader_booted.store(true, Ordering::SeqCst);
                                }
                            }
                            if line_matches_boot(&line_acc, &token) {
                                reader_booted.store(true, Ordering::SeqCst);
                            }
                            if line_acc.len() > 8192 {
                                let drain = line_acc.len() - 4096;
                                line_acc.drain(..drain);
                            }
                        }
                    }
                }
            })?;

        Ok(Self {
            booted,
            reader_thread: Some(reader_thread),
            writer: Some(writer),
        })
    }

    /// 轮询客机 `sys.boot_completed=1`，返回自 `started` 起经过的启动秒数。
    pub fn wait_for_boot(
        &mut self,
        started: Instant,
        timeout: Duration,
        token: &str,
        stop: &AtomicBool,
    ) -> io::Result<f64> {
        let probe_cmd = build_boot_probe_command(token);
        let deadline = Instant::now() + timeout;
        let mut next_probe = Instant::now() + Duration::from_secs(2);

        while !self.booted.load(Ordering::SeqCst) {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "收到停止信号，终止等待客机启动",
                ));
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "等待 sys.boot_completed=1 超时（{:.0}s）",
                        timeout.as_secs_f64()
                    ),
                ));
            }
            if Instant::now() >= next_probe {
                if let Some(writer) = self.writer.as_mut() {
                    let _ = writer.write_all(probe_cmd.as_bytes());
                    let _ = writer.flush();
                }
                next_probe = Instant::now() + Duration::from_millis(600);
            }
            thread::sleep(Duration::from_millis(50));
        }

        Ok(started.elapsed().as_secs_f64())
    }

    /// 通过 `ttyS0` 动态设置客机显示密度（无需启动前重写 `initrd.img`）。
    pub fn apply_dynamic_dpi(&mut self, dpi: u32) -> io::Result<()> {
        let Some(writer) = self.writer.as_mut() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "console writer 已关闭",
            ));
        };
        writeln!(writer, "\nsu 0 wm density {dpi}")?;
        writer.flush()
    }

    pub fn join(mut self) {
        drop(self.writer.take());
        if let Some(handle) = self.reader_thread.take() {
            let _ = handle.join();
        }
    }

    /// 复制一份写入句柄，交给 `--console-script` 的追加线程用。
    pub fn clone_writer(&self) -> io::Result<Option<std::fs::File>> {
        match self.writer.as_ref() {
            Some(writer) => writer.try_clone().map(Some),
            None => Ok(None),
        }
    }
}

/// 像 `tail -f` 一样把追加到 `path` 的行写进 ttyS0。
///
/// 8250 的输入侧在客机忙的时候会丢行，所以每条之间留 1.2 秒；文件被截断时从头再读。
/// 用于启动完成后往客机里下发调试命令（例如把 shell 挂到 `/dev/hvc5` 上），
/// 输出仍然由控制台读取线程落到 `console-input.log`。
pub fn spawn_console_script(
    path: PathBuf,
    mut writer: std::fs::File,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("openwsa-console-script".to_string())
        .spawn(move || {
            let mut offset: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                if let Ok(bytes) = std::fs::read(&path) {
                    let len = bytes.len() as u64;
                    if len < offset {
                        offset = 0;
                    }
                    if len > offset {
                        let text = String::from_utf8_lossy(&bytes[offset as usize..]).to_string();
                        offset = len;
                        for line in text.lines() {
                            if stop.load(Ordering::Relaxed) {
                                return;
                            }
                            let line = line.trim_end_matches('\r');
                            if line.is_empty() {
                                continue;
                            }
                            if writer.write_all(line.as_bytes()).is_err()
                                || writer.write_all(b"\n").is_err()
                            {
                                return;
                            }
                            let _ = writer.flush();
                            thread::sleep(Duration::from_millis(1200));
                        }
                    }
                }
                thread::sleep(Duration::from_millis(300));
            }
        })
        .expect("spawn console script thread")
}

/// 拆分口令生成探测命令，防止串口本地回显直接误触发匹配。
pub fn build_boot_probe_command(token: &str) -> String {
    let split_at = token.len() / 2;
    let (head, tail) = token.split_at(split_at);
    format!("\n[ \"$(getprop sys.boot_completed)\" = 1 ] && echo {head}\"\"{tail}\n")
}

pub fn line_matches_boot(line: &str, token: &str) -> bool {
    let trimmed = line.trim();
    if trimmed == token || trimmed.contains(BOOT_MARKER_SUBSTR) {
        return true;
    }
    trimmed.starts_with(token) && !trimmed.contains("\"\"") && !trimmed.contains("echo ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echoed_probe_command_does_not_false_trigger() {
        let token = "OWBOOTdeadbeef";
        let cmd = build_boot_probe_command(token);
        assert!(!line_matches_boot(&cmd, token));
        assert!(line_matches_boot("OWBOOTdeadbeef\r\n", token));
        assert!(line_matches_boot(
            "[   17.42] init: processing action (sys.boot_completed=1) from (/system/etc/init/hw/init.rc:1237)",
            token
        ));
    }
}
