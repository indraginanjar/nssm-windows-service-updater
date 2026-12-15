//! Administrator detection and UAC re-launch.

use anyhow::{Result, bail};
use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcessToken, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Flag that asks for a UAC prompt. Removed when re-launching.
pub const ELEVATE_FLAG: &str = "--elevate";
/// Hidden flag added to the elevated child so it pauses before its window closes.
pub const CHILD_FLAG: &str = "--elevated-child";

/// True if the current process has an elevated (Administrator) token.
pub fn is_elevated() -> bool {
    // SAFETY: plain Win32 calls with properly sized, initialised out-parameters;
    // the token handle is closed before returning.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut elev as *mut _ as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        );
        CloseHandle(token);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// Arguments for the elevated child: the originals without `--elevate`, plus the child marker.
pub fn elevated_args(args: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = args.into_iter().filter(|a| a != ELEVATE_FLAG).collect();
    v.push(CHILD_FLAG.into());
    v
}

/// Quote one argument following the Windows command-line rules.
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ")
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Re-run this executable elevated (UAC prompt), wait for it and return its exit code.
/// Fails if the prompt is rejected or cannot be shown.
pub fn relaunch_elevated() -> Result<i32> {
    let exe = std::env::current_exe()?;
    let args = elevated_args(std::env::args().skip(1));
    let params = wide(OsStr::new(&join_args(&args)));
    let file = wide(exe.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let dir = wide(std::env::current_dir()?.as_os_str());

    // SAFETY: all pointers refer to NUL-terminated buffers that outlive the call; the
    // struct is zero-initialised and `cbSize` is set. The process handle is closed after use.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = params.as_ptr();
        info.lpDirectory = dir.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut info) == 0 {
            let code = GetLastError();
            // 1223 = ERROR_CANCELLED: the user rejected the UAC prompt.
            bail!("ShellExecuteEx failed (Windows error {code})");
        }
        if info.hProcess.is_null() {
            bail!("elevated process handle unavailable");
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if ok == 0 {
            bail!("could not read the elevated process exit code");
        }
        Ok(code as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg(""), "\"\"");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg(r"C:\Program Files\x"), r#""C:\Program Files\x""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
    }

    #[test]
    fn child_args_drop_elevate_and_add_marker() {
        let a = elevated_args(["update", "--elevate", "web", "-v"].map(String::from));
        assert_eq!(a, ["update", "web", "-v", CHILD_FLAG]);
    }

    #[test]
    fn join_quotes_each_argument() {
        let j = join_args(&["--nssm".into(), r"C:\a b\nssm.exe".into()]);
        assert_eq!(j, r#"--nssm "C:\a b\nssm.exe""#);
    }

    #[test]
    fn is_elevated_does_not_panic() {
        let _ = is_elevated();
    }
}
