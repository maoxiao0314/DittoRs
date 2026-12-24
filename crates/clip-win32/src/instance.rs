use std::{
    fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
};

use windows::{
    Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, SetLastError},
        System::Threading::{CreateEventW, CreateMutexW, SetEvent},
    },
    core::HSTRING,
};

use crate::Result;

/// The last handle's lifetime, not thread ownership, controls the directory lock.
pub struct Instance {
    _mutex: OwnedHandle,
    wake: OwnedHandle,
}

impl Instance {
    /// A second launcher only signals the primary, even during its initialization.
    pub fn acquire(directory: &Path) -> Result<Option<Self>> {
        fs::create_dir_all(directory)?;
        let path = fs::canonicalize(directory)?
            .to_string_lossy()
            .to_lowercase();
        let name = format!(r"Local\DittoRs_Instance_{}", blake3::hash(path.as_bytes()));
        let event_name = HSTRING::from(format!("{name}_Wake"));
        let mutex_name = HSTRING::from(name);
        // Create the event first so no secondary can observe a lock without its wake channel.
        // SAFETY: Both names live through their calls. Each successful creation returns a
        // new, non-inheritable handle transferred exactly once to OwnedHandle.
        unsafe {
            let event = CreateEventW(None, false, false, &event_name).map_err(crate::native)?;
            let wake = OwnedHandle::from_raw_handle(event.0);
            SetLastError(ERROR_SUCCESS);
            let mutex = CreateMutexW(None, false, &mutex_name).map_err(crate::native)?;
            let duplicate = GetLastError() == ERROR_ALREADY_EXISTS;
            let mutex = OwnedHandle::from_raw_handle(mutex.0);
            if duplicate {
                SetEvent(event).map_err(crate::native)?;
                return Ok(None);
            }
            Ok(Some(Self {
                wake,
                _mutex: mutex,
            }))
        }
    }

    pub(crate) fn wake_handle(&self) -> HANDLE {
        HANDLE(self.wake.as_raw_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};
    use windows::Win32::{
        Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::WaitForSingleObject,
    };

    #[test]
    fn aliases_wake_the_owner_once_before_the_pump_starts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("Profile");
        let primary = Instance::acquire(&path)?.unwrap();
        assert!(Instance::acquire(&root.path().join("profile"))?.is_none());
        assert!(Instance::acquire(&path.join("..").join("Profile"))?.is_none());
        assert!(Instance::acquire(&root.path().join("Other"))?.is_some());
        // SAFETY: The primary owns this auto-reset event during both nonblocking waits.
        unsafe {
            assert_eq!(WaitForSingleObject(primary.wake_handle(), 0), WAIT_OBJECT_0);
            assert_eq!(WaitForSingleObject(primary.wake_handle(), 0), WAIT_TIMEOUT);
        }
        drop(primary);
        assert!(Instance::acquire(&path)?.is_some());
        Ok(())
    }

    #[test]
    fn second_process_using_relative_directory_exits_after_wake() -> Result<()> {
        const CHILD: &str = "DITTORS_TEST_DUPLICATE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(Instance::acquire(Path::new("."))?.is_none());
            return Ok(());
        }
        let root = tempfile::tempdir()?;
        let owner = Instance::acquire(root.path())?.unwrap();
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "instance::tests::second_process_using_relative_directory_exits_after_wake",
            ])
            .current_dir(root.path())
            .env(CHILD, "1")
            .status()?;
        assert!(status.success());
        // SAFETY: The primary retains the event after the secondary has exited.
        assert_eq!(
            unsafe { WaitForSingleObject(owner.wake_handle(), 0) },
            WAIT_OBJECT_0
        );
        Ok(())
    }

    #[test]
    fn simultaneous_launches_have_one_owner_per_data_directory() -> Result<()> {
        let root = tempfile::tempdir()?;
        let start = Barrier::new(8);
        let owners = thread::scope(|scope| {
            (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        Instance::acquire(root.path())
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|launch| launch.join().unwrap())
                .collect::<Result<Vec<_>>>()
        })?;
        assert_eq!(owners.iter().flatten().count(), 1);
        Ok(())
    }
}
