use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{JobObjects::*, Threading::GetCurrentProcess},
};
pub struct Budget(HANDLE);
impl Budget {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            AssignProcessToJobObject(job.0, GetCurrentProcess())?;
            Ok(job)
        }
    }
    pub fn set(&self, percent: u32) -> windows::core::Result<()> {
        let info = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                CpuRate: percent.clamp(1, 100) * 100,
            },
        };
        unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectCpuRateControlInformation,
                (&info as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        }
    }
}
impl Drop for Budget {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

impl Budget {
    // Close the complete streaming process tree, including the frozen launcher and JS runtime.
    pub fn stream(child: &std::process::Child) -> windows::core::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&info) as u32,
            )?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }
    pub fn cancel(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}
