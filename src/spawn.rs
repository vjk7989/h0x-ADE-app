//! Starting programs. The app has no console on Windows, so each console
//! program it starts (git, h0x-core, curl) would open a window of its own.

use std::ffi::OsStr;
use std::process::Command;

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
