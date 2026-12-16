// SPDX-License-Identifier: Apache-2.0
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    io::{FromRawHandle, OwnedHandle},
};
use std::{
    ffi::OsString,
    fs::File,
    io,
    path::{Path, PathBuf},
};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::{
    Foundation::{LocalFree, HANDLE, HLOCAL},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    },
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

struct Local(HLOCAL);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(Some(self.0));
        }
    }
}

pub(crate) fn current_user_sid() -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(io::Error::other)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        let mut size = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut buffer = vec![0usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )
        .map_err(io::Error::other)?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        sid_string(user.User.Sid)
    }
}

fn sid_string(sid: PSID) -> io::Result<String> {
    unsafe {
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text).map_err(io::Error::other)?;
        let _text = Local(HLOCAL(text.0.cast()));
        text.to_string().map_err(io::Error::other)
    }
}

pub(crate) fn owner_sid(handle: HANDLE) -> io::Result<String> {
    unsafe {
        let mut owner = PSID::default();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
        .ok()
        .map_err(io::Error::other)?;
        let _descriptor = Local(HLOCAL(descriptor.0));
        sid_string(owner)
    }
}

pub(crate) struct PrivateSecurity(Local);

impl PrivateSecurity {
    /// Keep this descriptor alive while using the returned attributes.
    pub(crate) fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: self.0 .0 .0,
            bInheritHandle: false.into(),
        }
    }
}

/// Explicit user owner; protected DACL for that user and SYSTEM.
pub(crate) fn private_descriptor() -> io::Result<PrivateSecurity> {
    let sid = current_user_sid()?;
    let sddl: Vec<u16> = format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)\0")
        .encode_utf16()
        .collect();
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(io::Error::other)?;
        Ok(PrivateSecurity(Local(HLOCAL(descriptor.0))))
    }
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    Ok(name)
}

pub fn private_directory(path: &Path) -> io::Result<()> {
    let name = wide(path)?;
    let descriptor = private_descriptor()?;
    let mut acl: *mut ACL = std::ptr::null_mut();
    let (mut present, mut defaulted) = (BOOL::default(), BOOL::default());
    unsafe {
        GetSecurityDescriptorDacl(
            PSECURITY_DESCRIPTOR(descriptor.attributes().lpSecurityDescriptor),
            &mut present,
            &mut acl,
            &mut defaulted,
        )
        .map_err(io::Error::other)?;
        SetNamedSecurityInfoW(
            PCWSTR(name.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(acl),
            None,
        )
        .ok()
        .map_err(io::Error::other)
    }
}

/// Set access at creation, before any other process can open a control token.
pub fn private_file(path: &Path) -> io::Result<File> {
    let name = wide(path)?;
    let descriptor = private_descriptor()?;
    let attributes = descriptor.attributes();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(name.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            Some(&attributes),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(io::Error::other)?;
    Ok(unsafe { File::from_raw_handle(handle.0) })
}

pub fn system_ssh() -> io::Result<PathBuf> {
    let mut name = vec![0u16; 32768];
    let count = unsafe { GetSystemDirectoryW(Some(&mut name)) } as usize;
    if count == 0 || count >= name.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&name[..count])).join("OpenSSH/ssh.exe"))
}

pub const MISSING_SSH: &str = "RMDE couldn't find the Windows SSH client (ssh.exe). \
    In Windows Settings, search for Optional features and install OpenSSH Client.";

/// A missing custom program or an access error needs its own diagnostic.
pub fn missing_system_ssh(program: &Path) -> bool {
    system_ssh().is_ok_and(|default| default == program) && matches!(program.try_exists(), Ok(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use windows::Win32::Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
        },
        GetSecurityDescriptorControl, SE_DACL_PROTECTED,
    };

    fn acl(path: &Path) -> String {
        unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            GetNamedSecurityInfoW(
                PCWSTR(wide(path).unwrap().as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                &mut descriptor,
            )
            .ok()
            .unwrap();
            let _owned = Local(HLOCAL(descriptor.0));
            let (mut control, mut revision) = (Default::default(), 0);
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision).unwrap();
            let mut text = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .unwrap();
            let _text = Local(HLOCAL(text.0.cast()));
            let text = text.to_string().unwrap();
            assert_ne!(
                control & SE_DACL_PROTECTED.0,
                0,
                "{path:?}: {text}, control={control:#x}"
            );
            text
        }
    }

    #[test]
    fn files_and_settings_directory_exclude_inherited_access() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("r6-private-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        private_directory(&directory).unwrap();
        let path = directory.join("control.json");
        let mut file = private_file(&path).unwrap();
        file.write_all(b"private token").unwrap();
        drop(file);
        for path in [&directory, &path] {
            let permissions = acl(path);
            assert_eq!(permissions.matches('(').count(), 2, "{permissions}");
            assert!(
                permissions.contains(&format!(";;;{})", current_user_sid().unwrap())),
                "{permissions}"
            );
            assert!(permissions.contains(";;;SY)"), "{permissions}");
            assert!(permissions.contains(";FA;"), "{permissions}");
        }
        assert!(
            private_file(&path).is_err(),
            "existing files must not be replaced"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"private token");
        std::fs::remove_dir_all(directory).unwrap();
    }
}

/// rdeclient is a GUI program, so Windows gives it no console. Started
/// from one, it attaches to it for --help, errors and headless output,
/// unless they are already redirected. The windows never attach, so that
/// console's Ctrl+C or closing doesn't end a session.
pub fn attach_console() {
    use windows::core::w;
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, OPEN_EXISTING};
    use windows::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };
    unsafe {
        let unset = |id| GetStdHandle(id).map_or(true, |h| h.is_invalid() || h.0.is_null());
        if !(unset(STD_OUTPUT_HANDLE) && unset(STD_ERROR_HANDLE)) || AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        for id in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let console = CreateFileW(
                w!("CONOUT$"),
                (GENERIC_READ | GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            );
            if let Ok(console) = console {
                let _ = SetStdHandle(id, console);
            }
        }
    }
}
