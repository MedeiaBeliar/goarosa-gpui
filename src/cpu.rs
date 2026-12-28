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
