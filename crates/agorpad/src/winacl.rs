//! Windows: who the current account is, and locking a folder or file to that account.
//! The pure parts (the SDDL text, the account comparison) are tested on every system.

/// SDDL for "only `sid` and SYSTEM, full access, nothing inherited from the parent".
/// A folder's entries are inherited by what is created inside it (OI, CI).
#[cfg_attr(not(windows), allow(dead_code))]
fn sddl(sid: &str, folder: bool) -> String {
    let flags = if folder { "OICI" } else { "" };
    format!("D:PAI(A;{flags};FA;;;{sid})(A;{flags};FA;;;SY)")
}

/// Whether the account behind a connection is `ours`. A caller whose account is unknown
/// is refused.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn same_account(caller: Option<&str>, ours: &str) -> bool {
    caller.is_some_and(|c| c.eq_ignore_ascii_case(ours))
}

#[cfg(windows)]
pub(crate) use imp::{own_sid, restrict};

#[cfg(windows)]
mod imp {
    use super::sddl;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
    };
    use windows_sys::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
        PROTECTED_DACL_SECURITY_INFORMATION, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
        text.encode_wide().chain([0]).collect()
    }

    /// The account this program runs as, as text like `S-1-5-21-...`.
    pub(crate) fn own_sid() -> io::Result<String> {
        static SID: OnceLock<String> = OnceLock::new();
        if let Some(sid) = SID.get() {
            return Ok(sid.clone());
        }
        let sid = read_own_sid()?;
        Ok(SID.get_or_init(|| sid).clone())
    }

    fn read_own_sid() -> io::Result<String> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: plain Win32 calls on this process's own token; every out value is checked.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(io::Error::last_os_error());
            }
            // 8-byte aligned buffer, big enough for a TOKEN_USER and any SID.
            let mut buffer = vec![0u64; 128];
            let mut needed = 0u32;
            let read = GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                &mut needed,
            );
            let failure = io::Error::last_os_error();
            CloseHandle(token);
            if read == 0 {
                return Err(failure);
            }
            let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut text: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut length = 0;
            while *text.add(length) != 0 {
                length += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
            LocalFree(text.cast());
            Ok(sid)
        }
    }

    /// Leaves only this account and SYSTEM with access to `path`, and stops it taking
    /// access from its parent. On a folder, what is created inside inherits the same.
    pub(crate) fn restrict(path: &Path, folder: bool) -> io::Result<()> {
        let text = wide(sddl(&own_sid()?, folder).as_ref());
        let name = wide(path.as_os_str());
        // SAFETY: the descriptor is made and freed here; the DACL pointer points into it
        // and is only used before it is freed.
        unsafe {
            let mut descriptor = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let (mut present, mut defaulted) = (0, 0);
            let mut dacl: *mut ACL = std::ptr::null_mut();
            let got =
                GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted);
            let result = if got == 0 || present == 0 || dacl.is_null() {
                Err(io::Error::last_os_error())
            } else {
                let code = SetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dacl,
                    std::ptr::null(),
                );
                if code == ERROR_SUCCESS {
                    Ok(())
                } else {
                    Err(io::Error::from_raw_os_error(code as i32))
                }
            };
            LocalFree(descriptor);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_account_and_system_get_access() {
        let sid = "S-1-5-21-1-2-3-1001";
        assert_eq!(
            sddl(sid, true),
            "D:PAI(A;OICI;FA;;;S-1-5-21-1-2-3-1001)(A;OICI;FA;;;SY)"
        );
        assert_eq!(
            sddl(sid, false),
            "D:PAI(A;;FA;;;S-1-5-21-1-2-3-1001)(A;;FA;;;SY)"
        );
        // Nobody else is named: no Everyone (WD), Users (BU) or Authenticated Users (AU).
        for who in ["WD", "BU", "AU", "BA"] {
            assert!(!sddl(sid, true).contains(&format!(";;;{who})")));
        }
    }

    #[test]
    fn only_our_own_account_is_the_same() {
        assert!(same_account(
            Some("S-1-5-21-1-2-3-1001"),
            "S-1-5-21-1-2-3-1001"
        ));
        assert!(!same_account(
            Some("S-1-5-21-1-2-3-1002"),
            "S-1-5-21-1-2-3-1001"
        ));
        assert!(!same_account(None, "S-1-5-21-1-2-3-1001"));
    }
}
