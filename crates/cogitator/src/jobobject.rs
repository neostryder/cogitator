//! On Windows, engines the service starts are put in a job object that kills them when the service dies,
//! so a crash or a forced stop never leaves an orphan holding an engine port.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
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

    /// `process` is the child's process handle as an integer. Failure only means the child is not tied to the service.
    pub fn adopt(process: usize) -> bool {
        let job = job();
        job != 0 && unsafe { AssignProcessToJobObject(job as *mut c_void, process as *mut c_void) } != 0
    }
}

#[cfg(windows)]
pub use imp::adopt;

#[cfg(not(windows))]
pub fn adopt(_process: usize) -> bool {
    false
}
