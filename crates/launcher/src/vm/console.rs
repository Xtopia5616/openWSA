//! 原生 Rust `ttyS0` 串口控制台管理：日志落盘、`console` shell 探测与启动探测写入口。
//!
//! 开机判定以客机代理的 `STATUS_REPORT.boot_completed` 为主（见 `mod::wait_for_boot`）；
//! 串口只作为 **userdebug/eng** 镜像的回退通道。`user` 构建里 `ro.debuggable=0`，init 不会
//! 启动 `console` 服务（`on property:ro.debuggable=1` 才 `start console`），8250 输入没有 shell
//! 读取、也回显不出来，所以这里先观察串口上有没有 `console:/ $` / `console:/ #` 提示符，
//! 出现才说明串口 shell 可用，`mod::wait_for_boot` 才会写 `getprop sys.boot_completed` 探测。

use std::fs::OpenOptions;
use std::io;
use std::io::BufWriter;
use std::io::Read;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::mpsc::SyncSender;
use std::sync::mpsc::TrySendError;
use std::sync::mpsc::sync_channel;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use super::pipe::open_client_pipe;

const BOOT_MARKER_SUBSTR: &str = "init: processing action (sys.boot_completed=1)";

/// userdebug/eng 镜像里 init 才启动 ttyS0 上的 `console` shell，提示符形如
/// `console:/ $`（shell 用户）或 `console:/ #`（root，`su 0` 后）。串口日志里提示符常与
/// 内核行连在一起（提示符没有换行），所以按子串匹配而不是整行匹配。
const CONSOLE_SHELL_PROMPTS: [&str; 2] = ["console:/ $", "console:/ #"];

pub struct ConsoleHandle {
    booted: Arc<AtomicBool>,
    shell_seen: Arc<AtomicBool>,
    reader_thread: Option<JoinHandle<()>>,
    writer: Option<std::fs::File>,
    /// 探测命令走独立写线程的队列：8250 输入侧没有流控，客机忙时 `write` 会阻塞，
    /// 直接在这里写会把整个启动后序列（DPI、相机、升级询问）一起卡住。
    probe_tx: Option<SyncSender<Vec<u8>>>,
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

        // 探测写线程：队列长度 1，写不出去就丢掉这次探测（下一轮 600ms 后再来），
        // 保证 `wait_for_boot` 的循环永远不会卡在串口写上。
        let (probe_tx, probe_rx) = sync_channel::<Vec<u8>>(1);
        let probe_stop = Arc::clone(&stop);
        let mut probe_writer = writer.try_clone()?;
        let _ = thread::Builder::new()
            .name("openwsa-console-w".to_string())
            .spawn(move || {
                while !probe_stop.load(Ordering::Relaxed) {
                    match probe_rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(bytes) => {
                            if probe_writer.write_all(&bytes).is_err() {
                                break;
                            }
                            let _ = probe_writer.flush();
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })?;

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
        let shell_seen = Arc::new(AtomicBool::new(false));
        let reader_booted = Arc::clone(&booted);
        let reader_shell = Arc::clone(&shell_seen);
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
                                let saw_shell = note_shell(&line, &reader_shell);
                                if (saw_shell || reader_shell.load(Ordering::SeqCst))
                                    && line_matches_boot(&line, &token)
                                {
                                    reader_booted.store(true, Ordering::SeqCst);
                                }
                            }
                            // 提示符没有换行，可能停在累加缓冲里；启动标记同理。
                            let shell_in_acc = note_shell(&line_acc, &reader_shell);
                            if (shell_in_acc || reader_shell.load(Ordering::SeqCst))
                                && line_matches_boot(&line_acc, &token)
                            {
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
            shell_seen,
            reader_thread: Some(reader_thread),
            writer: Some(writer),
            probe_tx: Some(probe_tx),
        })
    }

    /// 串口上是否出现过 `console` shell 提示符（即 userdebug/eng 镜像的 ttyS0 shell 可用）。
    /// `user` 镜像不会启动 `console` 服务，该值恒为 false，因此宿主不会往串口写 getprop。
    pub fn shell_seen(&self) -> bool {
        self.shell_seen.load(Ordering::SeqCst)
    }

    /// 串口上是否已经看到 `sys.boot_completed=1`（`console` shell 执行探测命令的输出或
    /// init 的启动标记）。只有 `shell_seen()` 之后才会置位。
    pub fn booted(&self) -> bool {
        self.booted.load(Ordering::SeqCst)
    }

    /// 往 ttyS0 写一行 `getprop sys.boot_completed` 探测（回退通道；调用方须先确认
    /// `shell_seen()`，否则 user 镜像上没人读这行）。
    ///
    /// 写操作在独立线程里做：队列满（上一次还没写出去）时直接返回 Ok，丢掉这次探测。
    /// 8250 输入侧没有流控，客机忙时 `write` 会一直阻塞——之前就是它把 `wait_for_boot`
    /// 卡死，连带 DPI 与 `--camera-auto` 全都不执行（2026-12-10 夜间实跑）。
    pub fn send_boot_probe(&mut self, token: &str) -> io::Result<()> {
        let Some(tx) = self.probe_tx.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "console writer 已关闭",
            ));
        };
        match tx.try_send(build_boot_probe_command(token).into_bytes()) {
            Ok(()) => Ok(()),
            // 上一次探测还没写出去：跳过这一轮，不阻塞调用方。
            Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "console writer 已关闭",
            )),
        }
    }

    pub fn join(mut self) {
        drop(self.probe_tx.take());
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

/// 记录一行（或缓冲尾部）里出现的 console shell 提示符，返回本行是否出现。
fn note_shell(line: &str, shell_seen: &AtomicBool) -> bool {
    if line_matches_console_shell(line) {
        shell_seen.store(true, Ordering::SeqCst);
        true
    } else {
        false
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

/// 该行（或行尾缓冲）里是否出现 userdebug console shell 的提示符。
pub fn line_matches_console_shell(line: &str) -> bool {
    CONSOLE_SHELL_PROMPTS
        .iter()
        .any(|prompt| line.contains(prompt))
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

    #[test]
    fn console_prompt_marks_the_serial_shell_as_available() {
        // 提示符通常没有换行，后面跟着内核日志或命令回显。
        assert!(line_matches_console_shell(
            "console:/ $ [    4.101241] init: starting service 'boringssl_self_test64'..."
        ));
        assert!(line_matches_console_shell("console:/ # "));
        assert!(line_matches_console_shell(
            "\r\nconsole:/ $ [ \"$(getprop sys.boot_completed)\" = 1 ] && echo OWBOOT1\"\"8ee1926"
        ));
        // user 镜像只有内核/init 日志，没有 console 服务，也就没有提示符。
        assert!(!line_matches_console_shell(
            "[   12.34] init: processing action (sys.boot_completed=1) from (/system/etc/init/hw/init.rc:1237)"
        ));
        assert!(!line_matches_console_shell("console:/\r\n"));
        assert!(!line_matches_console_shell(""));
    }
}
