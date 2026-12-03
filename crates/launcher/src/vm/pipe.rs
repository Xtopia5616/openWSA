//! Windows 命名管道客户端、sensors 宿主桩（hvc18/hvc19）与 logcat 收集线程（hvc2）。

use std::fs::File;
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

const K_UPDATE_HAL: u32 = 2;
const RESPONSE_BIT: u32 = 0x8000_0000;
const SENSOR_MASK: u32 =
    (1 << 0) | (1 << 1) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8);

const CONTINUOUS_FRAMES: &[&str] = &[
    "acceleration:0:9.80665:0\n",
    "gyroscope:0:0:0\n",
    "magnetic:0:5.9:-48.4\n",
    "light:0\n",
    "pressure:1013.25\n",
    "gyroscope-uncalibrated:0:0:0\n",
    "acceleration-uncalibrated:0:9.80665:0\n",
];

/// 等待并打开服务端已创建的 Windows 命名管道。
pub fn open_client_pipe(
    path: &str,
    read_write: bool,
    timeout: Duration,
    stop: Option<&AtomicBool>,
) -> io::Result<File> {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                format!("停止信号已触发，放弃连接 {path}"),
            ));
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        if read_write {
            opts.write(true);
        }
        match opts.open(path) {
            Ok(file) => return Ok(file),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        err.kind(),
                        format!("连接命名管道 {path} 超时：{err}"),
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn read_frame(reader: &mut dyn Read) -> io::Result<(u32, bool, Vec<u8>)> {
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr)?;
    let word = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if size > 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("sensors frame size too large: {size}"),
        ));
    }
    let mut payload = vec![0u8; size];
    if size > 0 {
        reader.read_exact(&mut payload)?;
    }
    Ok((word & !RESPONSE_BIT, (word & RESPONSE_BIT) != 0, payload))
}

fn write_frame(writer: &mut dyn Write, command: u32, payload: &[u8]) -> io::Result<()> {
    let mut hdr = [0u8; 8];
    hdr[..4].copy_from_slice(&(command | RESPONSE_BIT).to_le_bytes());
    hdr[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    writer.write_all(&hdr)?;
    if !payload.is_empty() {
        writer.write_all(payload)?;
    }
    writer.flush()
}

/// 在后台线程中运行 Cuttlefish sensors HAL 最小宿主响应（`/dev/hvc18` + `/dev/hvc19`）。
pub fn spawn_sensors_host(
    control_pipe: String,
    data_pipe: String,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("openwsa-sensors".to_string())
        .spawn(move || {
            let mut control = match open_client_pipe(
                &control_pipe,
                true,
                Duration::from_secs(120),
                Some(&stop),
            ) {
                Ok(pipe) => pipe,
                Err(_) => return,
            };
            let mut data =
                match open_client_pipe(&data_pipe, true, Duration::from_secs(120), Some(&stop)) {
                    Ok(pipe) => pipe,
                    Err(_) => return,
                };

            let activated = Arc::new(AtomicBool::new(false));
            let stream_activated = Arc::clone(&activated);
            let stream_stop = Arc::clone(&stop);
            let stream_thread = thread::Builder::new()
                .name("openwsa-sensors-data".to_string())
                .spawn(move || {
                    while !stream_stop.load(Ordering::Relaxed) {
                        if stream_activated.load(Ordering::Relaxed) {
                            for frame in CONTINUOUS_FRAMES {
                                if write_frame(&mut data, K_UPDATE_HAL, frame.as_bytes()).is_err() {
                                    return;
                                }
                            }
                        }
                        thread::sleep(Duration::from_secs(1));
                    }
                })
                .ok();

            let mut control_writer = control.try_clone().ok();
            while !stop.load(Ordering::Relaxed) {
                let Ok((_cmd, is_response, payload)) = read_frame(&mut control) else {
                    break;
                };
                if is_response {
                    continue;
                }
                let text = String::from_utf8_lossy(&payload);
                if text.trim().starts_with("list-sensors") {
                    let reply = format!("{SENSOR_MASK}\n");
                    if let Some(writer) = control_writer.as_mut() {
                        if write_frame(writer, K_UPDATE_HAL, reply.as_bytes()).is_err() {
                            break;
                        }
                    } else if write_frame(&mut control, K_UPDATE_HAL, reply.as_bytes()).is_err() {
                        break;
                    }
                    activated.store(true, Ordering::Relaxed);
                }
            }
            stop.store(true, Ordering::Relaxed);
            if let Some(handle) = stream_thread {
                let _ = handle.join();
            }
        })
        .expect("spawn sensors thread")
}

/// 在后台线程中持续排空 `/dev/hvc2` logcat 管道并带相对时间戳写入 `logcat.log`。
pub fn spawn_logcat_host(
    pipe_path: String,
    out_path: PathBuf,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("openwsa-logcat".to_string())
        .spawn(move || {
            let started = Instant::now();
            let mut pipe =
                match open_client_pipe(&pipe_path, false, Duration::from_secs(120), Some(&stop)) {
                    Ok(pipe) => pipe,
                    Err(_) => return,
                };
            if let Some(parent) = out_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let Ok(file) = OpenOptions::new().create(true).append(true).open(&out_path) else {
                return;
            };
            let mut writer = BufWriter::new(file);
            let _ = writeln!(
                writer,
                "# openwsa logcat connected at t={:.1}s",
                started.elapsed().as_secs_f64()
            );
            let _ = writer.flush();

            let mut buf = [0u8; 65536];
            let mut pending: Vec<u8> = Vec::new();
            while !stop.load(Ordering::Relaxed) {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let stamp = started.elapsed().as_secs_f64();
                        pending.extend_from_slice(&buf[..n]);
                        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                            let line: Vec<u8> = pending.drain(..=pos).collect();
                            let _ = write!(writer, "[t={stamp:7.1}s] ");
                            let _ = writer.write_all(&line);
                        }
                        let _ = writer.flush();
                    }
                }
            }
            if !pending.is_empty() {
                let stamp = started.elapsed().as_secs_f64();
                let _ = write!(writer, "[t={stamp:7.1}s] ");
                let _ = writer.write_all(&pending);
                let _ = writeln!(writer);
                let _ = writer.flush();
            }
        })
        .expect("spawn logcat thread")
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn sensors_wire_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, K_UPDATE_HAL, b"511\n").unwrap();
        let mut cursor = Cursor::new(buf);
        let (cmd, is_resp, payload) = read_frame(&mut cursor).unwrap();
        assert_eq!(cmd, K_UPDATE_HAL);
        assert!(is_resp);
        assert_eq!(payload, b"511\n");
    }
}
