use std::io::{Read, Write};
use std::time::Duration;

const PIPE_PATH: &str = r"\\.\pipe\fast_downloader_ipc";
const MUTEX_NAME: &str = "Local\\FastDownloader.SingleInstance";
const MAX_FRAME: usize = 10 * 1024 * 1024;

fn write_frame(w: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "frame too large",
        ));
    }
    w.write_all(&(body.len() as u32).to_le_bytes())?;
    w.write_all(body)?;
    w.flush()?;
    Ok(())
}

fn read_frame(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let n = u32::from_le_bytes(len_buf) as usize;
    if n == 0 || n > MAX_FRAME {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bad frame length",
        ));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

fn forward_to_pipe(msg_buf: &[u8]) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        use std::fs::OpenOptions;
        if let Ok(mut pipe) = OpenOptions::new().read(true).write(true).open(PIPE_PATH) {
            if write_frame(&mut pipe, msg_buf).is_err() {
                return None;
            }
            return read_frame(&mut pipe).ok();
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        if let Ok(mut stream) = UnixStream::connect("/tmp/fast_downloader.sock") {
            if write_frame(&mut stream, msg_buf).is_err() {
                return None;
            }
            return read_frame(&mut stream).ok();
        }
    }
    None
}

fn forward_with_retries(msg_buf: &[u8], attempts: u32, delay_ms: u64) -> Option<Vec<u8>> {
    for i in 0..attempts {
        if let Some(body) = forward_to_pipe(msg_buf) {
            return Some(body);
        }
        if i + 1 < attempts {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
    }
    None
}

#[cfg(windows)]
fn gui_already_running() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, MUTEX_ALL_ACCESS};

    let wide: Vec<u16> = MUTEX_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        match OpenMutexW(MUTEX_ALL_ACCESS, false, PCWSTR(wide.as_ptr())) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(not(windows))]
fn gui_already_running() -> bool {
    std::path::Path::new("/tmp/fast_downloader.sock").exists()
}

fn write_native_response(stdout: &mut impl Write, body: &[u8]) {
    let resp_len = (body.len() as u32).to_ne_bytes();
    let _ = stdout.write_all(&resp_len);
    let _ = stdout.write_all(body);
    let _ = stdout.flush();
}

fn main() {
    let mut stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    loop {
        let mut len_buf = [0u8; 4];
        if stdin.read_exact(&mut len_buf).is_err() {
            break;
        }

        let msg_len = u32::from_ne_bytes(len_buf) as usize;
        if msg_len == 0 || msg_len > MAX_FRAME {
            break;
        }

        let mut msg_buf = vec![0u8; msg_len];
        if stdin.read_exact(&mut msg_buf).is_err() {
            break;
        }

        // Prefer the already-running GUI. Never spawn a second process when the
        // single-instance mutex is held (that was launching duplicate windows).
        let mut pipe_resp = forward_with_retries(&msg_buf, 8, 75);

        if pipe_resp.is_none() && !gui_already_running() {
            #[cfg(windows)]
            {
                let exe_path = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.join("fast_downloader.exe")))
                    .unwrap_or_default();
                if exe_path.exists() {
                    // Started for the browser: stay in the system tray (no main window).
                    let _ = std::process::Command::new(&exe_path).arg("--tray").spawn();
                    pipe_resp = forward_with_retries(&msg_buf, 40, 150);
                }
            }
        } else if pipe_resp.is_none() {
            // GUI is up but pipe was briefly busy — wait, do not spawn.
            pipe_resp = forward_with_retries(&msg_buf, 40, 100);
        }

        if let Some(body) = pipe_resp {
            write_native_response(&mut stdout, &body);
        } else {
            let fallback =
                br#"{"success":false,"message":"App not reachable (pipe)","formats":null}"#;
            write_native_response(&mut stdout, fallback);
        }
    }
}
