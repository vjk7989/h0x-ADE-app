//! Starting programs. The app has no console on Windows, so each console
//! program it starts (git, h0x-core, curl) would open a window of its own.

use std::ffi::OsStr;
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// How long an ended program's output is waited for: a background program it left behind keeps the pipe open.
const LAST_OUTPUT: Duration = Duration::from_secs(2);

/// Runs `cmd` without input. None: it took longer than `limit` and was stopped.
/// At most `keep` bytes of each output are kept; the rest is read and dropped.
pub fn output_within(cmd: &mut Command, limit: Duration, keep: usize) -> std::io::Result<Option<Output>> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let start = Instant::now();
    let out = drain(child.stdout.take().unwrap(), keep);
    let err = drain(child.stderr.take().unwrap(), keep);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let end = Instant::now() + LAST_OUTPUT;
    let read = |(kept, ended): (Arc<Mutex<Vec<u8>>>, mpsc::Receiver<()>)| {
        let _ = ended.recv_timeout(end.saturating_duration_since(Instant::now()));
        std::mem::take(&mut *kept.lock().unwrap())
    };
    Ok(Some(Output { status, stdout: read(out), stderr: read(err) }))
}

fn drain(mut from: impl Read + Send + 'static, keep: usize) -> (Arc<Mutex<Vec<u8>>>, mpsc::Receiver<()>) {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let (done, ended) = mpsc::channel();
    let into = kept.clone();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 16384];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let mut into = into.lock().unwrap();
                    let room = keep.saturating_sub(into.len()).min(n);
                    into.extend_from_slice(&buffer[..room]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = done.send(());
    });
    (kept, ended)
}

/// Lets a child that cannot start (low memory) return an exit code instead of
/// opening a blocking "Application Error" dialog; children inherit the mode.
pub fn suppress_error_dialogs() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode};
        unsafe { SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX) };
    }
}

/// True when Windows could not start the program at all: out of commit
/// (STATUS_COMMITMENT_LIMIT) or its DLLs failed to initialise (STATUS_DLL_INIT_FAILED).
pub fn start_failed(code: Option<i32>) -> bool {
    cfg!(windows) && matches!(code.map(|c| c as u32), Some(0xC000_012D | 0xC000_0142))
}

#[cfg(test)]
mod tests {
    use super::start_failed;

    #[test]
    #[cfg(windows)]
    fn start_failed_matches_the_two_start_codes() {
        assert!(start_failed(Some(0xC000_012Du32 as i32)));
        assert!(start_failed(Some(0xC000_0142u32 as i32)));
        assert!(start_failed(Some(-1073741523)));
        assert!(start_failed(Some(-1073741502)));
    }

    #[test]
    fn start_failed_rejects_other_codes() {
        for code in [Some(0), Some(1), Some(-1), None] {
            assert!(!start_failed(code));
        }
    }

    #[test]
    fn start_failed_rejects_neighbouring_ntstatus_codes() {
        for code in [0xC000_012Cu32, 0xC000_012E, 0xC000_0141, 0xC000_0143, 0xC000_0005] {
            assert!(!start_failed(Some(code as i32)), "{code:#X}");
        }
    }

    #[test]
    fn start_failed_rejects_the_i32_extremes() {
        assert!(!start_failed(Some(i32::MIN)));
        assert!(!start_failed(Some(i32::MAX)));
    }

    #[test]
    #[cfg(not(windows))]
    fn start_failed_is_never_true_off_windows() {
        assert!(!start_failed(Some(0xC000_012Du32 as i32)));
        assert!(!start_failed(Some(0xC000_0142u32 as i32)));
    }
}
