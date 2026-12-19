//! Integrity-level queries and medium-IL process launching.
//!
//! The broker runs elevated; it launches helpers (UI, shell extension workers,
//! engine) at medium integrity so they see normal user data and no admin token.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Integrity {
    Untrusted,
    Low,
    Medium,
    High,
    System,
}

impl Integrity {
    pub fn as_str(self) -> &'static str {
        match self {
            Integrity::Untrusted => "untrusted",
            Integrity::Low => "low",
            Integrity::Medium => "medium",
            Integrity::High => "high",
            Integrity::System => "system",
        }
    }

    /// Map a mandatory-label RID (already shifted right by 12).
    pub fn from_rid(level: u32) -> Self {
        match level {
            0 => Integrity::Untrusted,
            1 => Integrity::Low,
            2 => Integrity::Medium,
            3 => Integrity::High,
            _ => Integrity::System,
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::Integrity;
    use crate::BrokerError;

    type Handle = isize;

    #[repr(C)]
    struct TokenMandatoryLabel {
        sid: *mut u8,
        attributes: u32,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: u32,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: u32,
        dw_y: u32,
        dw_x_size: u32,
        dw_y_size: u32,
        dw_x_count_chars: u32,
        dw_y_count_chars: u32,
        dw_fill_attribute: u32,
        dw_flags: u32,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: Handle,
        h_std_output: Handle,
        h_std_error: Handle,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: Handle,
        h_thread: Handle,
        process_id: u32,
        thread_id: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> Handle;
        fn CloseHandle(h: Handle) -> i32;
        fn LocalFree(p: *mut u8) -> *mut u8;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
        fn DuplicateTokenEx(
            existing: Handle,
            access: u32,
            attrs: *const u8,
            imp_level: i32,
            token_type: i32,
            new_token: *mut Handle,
        ) -> i32;
        fn SetTokenInformation(
            token: Handle,
            class: i32,
            info: *const u8,
            len: u32,
        ) -> i32;
        fn GetTokenInformation(
            token: Handle,
            class: i32,
            info: *mut u8,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
        fn ConvertStringSidToSidW(s: *const u16, sid: *mut *mut u8) -> i32;
        fn GetLengthSid(sid: *const u8) -> u32;
        fn GetSidSubAuthorityCount(sid: *mut u8) -> *mut u8;
        fn GetSidSubAuthority(sid: *mut u8, index: u32) -> *mut u32;
        fn CreateProcessWithTokenW(
            token: Handle,
            logon_flags: u32,
            app_name: *const u16,
            cmd_line: *mut u16,
            creation_flags: u32,
            env: *const u8,
            cwd: *const u16,
            si: *const StartupInfoW,
            pi: *mut ProcessInformation,
        ) -> i32;
    }

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_DUPLICATE: u32 = 0x0002;
    const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
    const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
    const SECURITY_IMPERSONATION: i32 = 2;
    const TOKEN_PRIMARY: i32 = 1;
    const TOKEN_INTEGRITY_LEVEL: i32 = 25;
    const SE_GROUP_INTEGRITY: u32 = 0x20;
    const LOGON_WITH_PROFILE: u32 = 1;
    const MEDIUM_SID: &str = "S-1-16-8192";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn current_integrity() -> Option<Integrity> {
        unsafe {
            let mut token: Handle = 0;
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let mut len: u32 = 0;
            GetTokenInformation(
                token,
                TOKEN_INTEGRITY_LEVEL,
                std::ptr::null_mut(),
                0,
                &mut len,
            );
            if len == 0 {
                CloseHandle(token);
                return None;
            }
            let mut buf = vec![0u8; len as usize];
            let ok = GetTokenInformation(
                token,
                TOKEN_INTEGRITY_LEVEL,
                buf.as_mut_ptr(),
                len,
                &mut len,
            );
            CloseHandle(token);
            if ok == 0 {
                return None;
            }
            let label = &*(buf.as_ptr() as *const TokenMandatoryLabel);
            if label.sid.is_null() {
                return None;
            }
            let count = *GetSidSubAuthorityCount(label.sid);
            if count == 0 {
                return Some(Integrity::Untrusted);
            }
            let rid = *GetSidSubAuthority(label.sid, (count - 1) as u32);
            Some(Integrity::from_rid(rid >> 12))
        }
    }

    fn quote_arg(arg: &str) -> String {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }

    pub fn spawn_medium(exe: &str, args: &[String]) -> Result<u32, BrokerError> {
        if exe.trim().is_empty() {
            return Err(BrokerError::Refused("empty executable path".into()));
        }
        let current = current_integrity();
        if current.map(|l| l <= Integrity::Medium).unwrap_or(true) {
            // Already at or below medium integrity: inherit, no token dance.
            let child = std::process::Command::new(exe)
                .args(args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()?;
            return Ok(child.id());
        }

        // Elevated: duplicate the caller token, drop integrity to medium, launch.
        unsafe {
            let mut token: Handle = 0;
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
                &mut token,
            ) == 0
            {
                return Err(BrokerError::Win32 {
                    code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                    op: "OpenProcessToken",
                });
            }
            let mut dup: Handle = 0;
            if DuplicateTokenEx(
                token,
                MAXIMUM_ALLOWED,
                std::ptr::null(),
                SECURITY_IMPERSONATION,
                TOKEN_PRIMARY,
                &mut dup,
            ) == 0
            {
                CloseHandle(token);
                return Err(BrokerError::Win32 {
                    code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                    op: "DuplicateTokenEx",
                });
            }

            let sid_w = wide(MEDIUM_SID);
            let mut sid: *mut u8 = std::ptr::null_mut();
            if ConvertStringSidToSidW(sid_w.as_ptr(), &mut sid) == 0 {
                CloseHandle(dup);
                CloseHandle(token);
                return Err(BrokerError::Win32 {
                    code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                    op: "ConvertStringSidToSidW",
                });
            }
            let label = TokenMandatoryLabel {
                sid,
                attributes: SE_GROUP_INTEGRITY,
            };
            let label_len = std::mem::size_of::<TokenMandatoryLabel>() as u32 + GetLengthSid(sid);
            let ok = SetTokenInformation(
                dup,
                TOKEN_INTEGRITY_LEVEL,
                &label as *const _ as *const u8,
                label_len,
            );
            LocalFree(sid);
            if ok == 0 {
                CloseHandle(dup);
                CloseHandle(token);
                return Err(BrokerError::Win32 {
                    code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                    op: "SetTokenInformation(TokenIntegrityLevel)",
                });
            }

            let mut cmdline: Vec<u16> = Vec::new();
            for part in std::iter::once(quote_arg(exe)).chain(args.iter().map(|a| quote_arg(a))) {
                cmdline.extend(part.encode_utf16());
                cmdline.push(' ' as u16);
            }
            cmdline.push(0);
            let exe_w = wide(exe);
            let si: StartupInfoW = std::mem::zeroed();
            let mut si = si;
            si.cb = std::mem::size_of::<StartupInfoW>() as u32;
            let mut pi: ProcessInformation = std::mem::zeroed();

            let ok = CreateProcessWithTokenW(
                dup,
                LOGON_WITH_PROFILE,
                exe_w.as_ptr(),
                cmdline.as_mut_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            );
            CloseHandle(dup);
            CloseHandle(token);
            if ok == 0 {
                return Err(BrokerError::Win32 {
                    code: std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32,
                    op: "CreateProcessWithTokenW",
                });
            }
            CloseHandle(pi.h_thread);
            CloseHandle(pi.h_process);
            Ok(pi.process_id)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::Integrity;
    use crate::BrokerError;

    pub fn current_integrity() -> Option<Integrity> {
        None
    }

    pub fn spawn_medium(_exe: &str, _args: &[String]) -> Result<u32, BrokerError> {
        Err(BrokerError::Unsupported("process integrity is Windows-only"))
    }
}

pub use imp::{current_integrity, spawn_medium};
