//! Windows Job Object wrapper.
//!
//! A job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` guarantees every process
//! spawned into it dies when the last job handle closes — including when the
//! MCP server is killed by Hermes, so Chrome cannot become an orphan.
//! `JobHandle::drop` closes the handle; jobs are also closed by the OS on
//! process death, so both graceful and hard shutdowns clean up.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct JobHandle {
        handle: HANDLE,
    }

    // The handle is only used through &self methods that call thread-safe Win32 APIs.
    unsafe impl Send for JobHandle {}
    unsafe impl Sync for JobHandle {}

    impl JobHandle {
        /// Create an anonymous job with kill-on-close semantics.
        pub fn new_kill_on_close() -> std::io::Result<Self> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = JobHandle { handle };

                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(job)
            }
        }

        /// Assign an already-running process to this job. Any children it later
        /// spawns join the job too, so the whole Chrome tree is covered.
        pub fn assign_process(&self, child: &std::process::Child) -> std::io::Result<()> {
            unsafe {
                let ok = AssignProcessToJobObject(self.handle, child.as_raw_handle() as HANDLE);
                if ok == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            }
        }
    }

    impl Drop for JobHandle {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct JobHandle;

    impl JobHandle {
        pub fn new_kill_on_close() -> std::io::Result<Self> {
            Ok(JobHandle)
        }

        pub fn assign_process(&self, _child: &std::process::Child) -> std::io::Result<()> {
            Ok(())
        }
    }
}

pub use imp::JobHandle;

#[cfg(all(test, windows))]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::JobHandle;

    fn child_alive(child: &mut std::process::Child) -> bool {
        child.try_wait().expect("query child process handle").is_none()
    }

    #[test]
    fn dropping_job_kills_assigned_child() {
        let job = JobHandle::new_kill_on_close().expect("job created");
        let mut child = Command::new("cmd.exe")
            .args(["/C", "ping -n 60 127.0.0.1 > NUL"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child");
        job.assign_process(&child).expect("assign child to job");

        // Give the child a moment to actually start, then query the owned
        // process handle directly instead of parsing localized `tasklist`
        // output (whose filtered PID row is not consistent across Windows).
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !child_alive(&mut child) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(child_alive(&mut child), "child should be running before job close");

        // Closing the last job handle must terminate the child.
        drop(job);

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !child_alive(&mut child) {
                let _ = child.wait();
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let pid = child.id();
        let _ = child.kill();
        let _ = child.wait();
        panic!("child {pid} still alive 10s after job handle close");
    }
}
