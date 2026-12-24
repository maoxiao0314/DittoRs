//! Only the current user can open this single-instance, local-only vault pipe.
//! Both endpoints also verify the other process before sending any data.
use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, HLOCAL},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE,
            TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        },
        System::{
            Com::CoCreateGuid,
            Memory::VirtualLock,
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId,
                GetNamedPipeServerProcessId, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS, PIPE_WAIT,
                SetNamedPipeHandleState,
            },
            Threading::{
                GetCurrentProcess, OpenProcessToken, ProcessDynamicCodePolicy,
                ProcessExtensionPointDisablePolicy, SetProcessMitigationPolicy,
            },
        },
    },
    core::{HSTRING, Owned, PWSTR},
};

const PREFIX: &str = r"\\.\pipe\DittoRs-Vault-";

fn descriptor() -> io::Result<Owned<HLOCAL>> {
    #[repr(C)]
    struct User {
        token: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut user = User {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = Owned::<HANDLE>::default();
    let mut size = 0;
    let mut sid = PWSTR::null();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: The token is owned, the aligned buffer includes a full SID, and both
    // LocalAlloc results transfer to Owned exactly once while their pointers are valid.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut *token)?;
        GetTokenInformation(
            *token,
            TokenUser,
            Some((&raw mut user).cast()),
            size_of::<User>() as u32,
            &mut size,
        )?;
        ConvertSidToStringSidW(user.token.User.Sid, &mut sid)?;
        let _sid = Owned::new(HLOCAL(sid.0.cast()));
        let sid = sid.to_string().map_err(io::Error::other)?;
        let sddl = HSTRING::from(format!("D:P(A;;GA;;;{sid})"));
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &sddl,
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        Ok(Owned::new(HLOCAL(descriptor.0)))
    }
}

pub struct Endpoint {
    pub path: PathBuf,
    server: File,
}

impl Endpoint {
    pub fn bind() -> io::Result<Self> {
        let descriptor = descriptor()?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        // SAFETY: CoCreateGuid writes a fresh value and has no initialization preconditions.
        let path = format!("{PREFIX}{:?}", unsafe { CoCreateGuid()? });
        // SAFETY: Both the name and the security descriptor outlive the synchronous create.
        let handle = unsafe {
            CreateNamedPipeW(
                &HSTRING::from(&path),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
                1,
                65536,
                65536,
                0,
                Some(&attrs),
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The non-inheritable handle returned by CreateNamedPipe is uniquely owned.
        let server = unsafe { File::from_raw_handle(handle.0) };
        Ok(Self {
            path: path.into(),
            server,
        })
    }

    pub fn accept(&self, expected: u32) -> io::Result<Option<File>> {
        let pipe = HANDLE(self.server.as_raw_handle());
        let mut pid = 0;
        // SAFETY: This file owns a synchronous, non-overlapped pipe. Once connected,
        // read the client's PID into a live u32 before switching to blocking mode.
        unsafe {
            match ConnectNamedPipe(pipe, None) {
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => return Ok(None),
                Err(e) if e.code() != ERROR_PIPE_CONNECTED.to_hresult() => return Err(e.into()),
                _ => {}
            }
            GetNamedPipeClientProcessId(pipe, &mut pid)?;
            if pid != expected {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            SetNamedPipeHandleState(pipe, Some(&PIPE_WAIT), None, None)?;
        }
        self.server.try_clone().map(Some)
    }
}

pub fn connect(path: &Path, expected: u32) -> io::Result<File> {
    if !path.to_str().is_some_and(|s| s.starts_with(PREFIX)) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let stream = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(path)?;
    let mut pid = 0;
    // SAFETY: The connected pipe is live and pid points to a writable DWORD.
    unsafe { GetNamedPipeServerProcessId(HANDLE(stream.as_raw_handle()), &mut pid)? };
    if pid != expected {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stream)
}

pub fn harden() -> io::Result<()> {
    let flags = 1u32;
    // SAFETY: These policies both take a DWORD. Bit 0 disables legacy extension points
    // and dynamic code respectively. Called only in the dedicated vault subprocess.
    unsafe {
        let data = (&raw const flags).cast();
        let len = size_of::<u32>();
        let extension = SetProcessMitigationPolicy(ProcessExtensionPointDisablePolicy, data, len);
        let dynamic = SetProcessMitigationPolicy(ProcessDynamicCodePolicy, data, len);
        extension.and(dynamic).map_err(Into::into)
    }
}

pub fn protect<T>(slot: &T) -> io::Result<()> {
    // SAFETY: The slot stays allocated at this address until the broker wipes it and exits.
    unsafe { VirtualLock(std::ptr::from_ref(slot).cast(), size_of::<T>())? };
    Ok(())
}
