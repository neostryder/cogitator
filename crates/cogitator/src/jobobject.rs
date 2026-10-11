//! On Windows, the service and every engine it starts live in a job object that kills them when the service dies,
//! so a crash or a forced stop never leaves an orphan holding an engine port. The service joins the job itself at
//! startup, so a child (and anything the child starts, such as a Python launcher's interpreter) is a member from its
//! first instruction; adopting a child after it was spawned loses the race against a launcher that spawns at once.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
        fn GetLastError() -> u32;
    }

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;
    /// JOBOBJECT_EXTENDED_LIMIT_INFORMATION is 144 bytes on x64; the basic limit flags sit at offset 16.
    const INFO_LEN: usize = 144;
    const FLAGS_AT: usize = 16;

    static JOB: OnceLock<usize> = OnceLock::new();

    fn job() -> usize {
        *JOB.get_or_init(|| unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return 0;
            }
            let mut info = [0u8; INFO_LEN];
            info[FLAGS_AT..FLAGS_AT + 4].copy_from_slice(&KILL_ON_JOB_CLOSE.to_le_bytes());
            if SetInformationJobObject(handle, EXTENDED_LIMIT_INFORMATION, info.as_ptr().cast(), INFO_LEN as u32) == 0 {
                return 0;
            }
            // The handle stays open for the life of the service; closing it (the service exiting) kills the members.
            handle as usize
        })
    }

    /// `process` is the child's process handle as an integer. Failure only means the child is not tied to the service;
    /// the error is the Windows error code.
    pub fn adopt(process: usize) -> Result<(), u32> {
        let job = job();
        if job == 0 {
            return Err(0);
        }
        unsafe {
            if AssignProcessToJobObject(job as *mut c_void, process as *mut c_void) != 0 { Ok(()) } else { Err(GetLastError()) }
        }
    }

    /// Puts the running service in the job, so every process it starts afterwards is a member from birth.
    pub fn adopt_self() -> Result<(), u32> {
        adopt(unsafe { GetCurrentProcess() } as usize)
    }
}

#[cfg(windows)]
pub use imp::{adopt, adopt_self};

#[cfg(not(windows))]
pub fn adopt(_process: usize) -> Result<(), u32> {
    Ok(())
}

#[cfg(not(windows))]
pub fn adopt_self() -> Result<(), u32> {
    Ok(())
}
