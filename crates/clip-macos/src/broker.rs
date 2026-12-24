//! Darwin-specific vault hardening and authenticated Unix socket peers.
use std::{
    ffi::c_void,
    io,
    os::{fd::AsRawFd, unix::net::UnixStream},
};

unsafe extern "C" {
    fn ptrace(request: i32, pid: i32, address: *mut c_void, data: i32) -> i32;
    fn mlock(address: *const c_void, length: usize) -> i32;
    fn getsockopt(fd: i32, level: i32, name: i32, out: *mut c_void, len: *mut u32) -> i32;
    fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
}

pub fn verify_peer(stream: &UnixStream, expected: u32) -> io::Result<()> {
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERPID: i32 = 2;
    let fd = stream.as_raw_fd();
    let (mut uid, mut gid, mut pid) = (0u32, 0u32, 0i32);
    let mut len = size_of::<i32>() as u32;
    // SAFETY: The stream owns fd for both calls. Each output has the Darwin ABI's size.
    unsafe {
        if getpeereid(fd, &mut uid, &mut gid) != 0
            || getsockopt(
                fd,
                SOL_LOCAL,
                LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &mut len,
            ) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    if len != size_of::<i32>() as u32
        || uid != rustix::process::geteuid().as_raw()
        || pid as u32 != expected
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

pub fn harden() -> io::Result<()> {
    const PT_DENY_ATTACH: i32 = 31;
    // SAFETY: PT_DENY_ATTACH applies to the current broker and ignores the unused arguments.
    if unsafe { ptrace(PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn protect<T>(slot: &T) -> io::Result<()> {
    // SAFETY: The borrowed slot covers this exact range and stays in place until broker exit.
    if unsafe { mlock(std::ptr::from_ref(slot).cast(), size_of::<T>()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
