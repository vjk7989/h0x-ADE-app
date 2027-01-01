//! Starting programs. The app has no console on Windows, so each console
//! program it starts (git, h0x-core, curl) would open a window of its own.

use std::ffi::OsStr;
use std::io::{Read, Write};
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
    output_fed(cmd, None, limit, keep)
}

/// [`output_within`], with `input` written to the program's stdin, which is then closed.
pub fn output_fed(cmd: &mut Command, input: Option<&str>, limit: Duration, keep: usize) -> std::io::Result<Option<Output>> {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = cmd.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let start = Instant::now();
    if let Some(input) = input {
        let mut into = child.stdin.take().unwrap();
        let input = input.to_owned();
        // Its own thread: a program that never reads must not hold up the time limit. One that ends without reading is no error.
        std::thread::spawn(move || {
            let _ = into.write_all(input.as_bytes());
        });
    }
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

    use super::{command, output_fed, output_within};
    use std::time::{Duration, Instant};

    /// `windows` in cmd, `unix` in sh.
    fn shell(windows: &str, unix: &str) -> std::process::Command {
        let (program, flag, line) = if cfg!(windows) { ("cmd", "/c", windows) } else { ("sh", "-c", unix) };
        let mut cmd = command(program);
        cmd.arg(flag).args(line.split(' ').filter(|_| cfg!(windows))).args(Some(line).filter(|_| cfg!(unix)));
        cmd
    }

    const LONG: Duration = Duration::from_secs(20);

    #[test]
    fn a_program_that_prints_nothing_still_gives_its_exit_code() {
        let out = output_within(&mut shell("exit 3", "exit 3"), LONG, 100).unwrap().unwrap();
        assert_eq!((out.status.code(), out.stdout, out.stderr), (Some(3), vec![], vec![]));
        assert!(output_within(&mut command("h0x-no-such-program"), LONG, 100).is_err());
    }

    #[test]
    fn a_program_over_the_time_limit_is_stopped() {
        let start = Instant::now();
        let out = output_within(&mut shell("ping -n 15 127.0.0.1", "exec sleep 15"), Duration::from_millis(300), 100).unwrap();
        assert!(out.is_none());
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        // A limit of nothing is over at once.
        assert!(output_within(&mut shell("ping -n 15 127.0.0.1", "exec sleep 15"), Duration::ZERO, 100).unwrap().is_none());
    }

    #[test]
    fn output_over_the_cap_is_dropped_and_the_program_still_ends() {
        // Far more than a pipe holds, on both outputs.
        let many = || shell("for /L %i in (1,1,6000) do @(echo 0123456789012345678901234567890123456789& echo 0123456789012345678901234567890123456789>&2)", "head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2");
        for keep in [0, 1, 100_000] {
            let out = output_within(&mut many(), LONG, keep).unwrap().expect("a full pipe must not stop it");
            assert!(out.status.success(), "{keep}: {:?}", out.status);
            assert_eq!((out.stdout.len(), out.stderr.len()), (keep, keep));
        }
    }

    #[test]
    fn a_background_program_that_keeps_the_pipe_open_does_not_hold_the_answer() {
        let start = Instant::now();
        let out = output_within(&mut shell("echo done& start /b ping -n 12 127.0.0.1", "echo done; sleep 11 &"), LONG, 4096).unwrap().unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("done"), "{:?}", String::from_utf8_lossy(&out.stdout));
        assert!(start.elapsed() < Duration::from_secs(8), "{:?}", start.elapsed());
    }

    const CHILD: &str = "H0X_ADE_TEST_STDIN";

    fn digest(bytes: &[u8]) -> String {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        format!("[got {} {:x}]", bytes.len(), hasher.finish())
    }

    // The program is this test in a process of its own; `case` tells it how to treat its input.
    #[test]
    fn a_programs_input_arrives_whole_then_ends_and_never_holds_the_call() {
        use std::io::{Read, Write};
        if let Ok(case) = std::env::var(CHILD) {
            match case.as_str() {
                "ends without reading" => {}
                "never reads" => std::thread::sleep(Duration::from_secs(30)),
                _ => {
                    if case == "prints a lot first" {
                        std::io::stdout().write_all(&[b'.'; 1 << 20]).unwrap();
                    }
                    let mut got = Vec::new();
                    std::io::stdin().read_to_end(&mut got).unwrap();
                    println!("{}", digest(&got));
                }
            }
            return;
        }
        let run = |case: &str, input: Option<&str>, limit: Duration| {
            let mut child = command(std::env::current_exe().unwrap());
            child.args(["--exact", "spawn::tests::a_programs_input_arrives_whole_then_ends_and_never_holds_the_call", "--nocapture"]).env(CHILD, case);
            output_fed(&mut child, input, limit, 1 << 22).unwrap()
        };
        let large = "0123456789abcdef".repeat(1 << 16);
        for (case, input) in [
            ("reads", None),
            ("reads", Some("")),
            ("reads", Some("123456:no line end")),
            ("reads", Some("Ana L\u{f3}pez \u{624b}\u{673a}\r\nC:\\Users\\Ana\\\0\n")),
            ("reads", Some(large.as_str())),
            ("prints a lot first", Some(large.as_str())),
        ] {
            let out = run(case, input, Duration::from_secs(60)).expect("it must end by itself");
            let said = String::from_utf8_lossy(&out.stdout);
            let input = input.unwrap_or_default();
            assert!(out.status.success(), "{case}, {} bytes: {:?}", input.len(), out.status);
            assert!(said.contains(&digest(input.as_bytes())), "{case}, {} bytes: {}", input.len(), said.trim_start_matches('.'));
        }
        // A pipe holds far less than 1 MB, so the text is still being written when these two end.
        assert!(run("ends without reading", Some(large.as_str()), Duration::from_secs(60)).expect("it ends").status.success());
        let start = Instant::now();
        assert!(run("never reads", Some(large.as_str()), Duration::from_secs(1)).is_none());
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    }
}
