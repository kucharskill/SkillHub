use std::{
    io,
    mem::size_of,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::{ChildExt, CommandExt},
    },
    process::Command,
    ptr::{null, null_mut},
};
use windows_sys::Win32::System::{
    JobObjects::*,
    Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED, ResumeThread},
};

pub(super) struct Job(OwnedHandle);

impl Job {
    pub fn spawn(cmd: &mut Command) -> io::Result<Self> {
        // The job handle must never be inherited, even by its own members.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw) });
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // Assign before the first instruction, including for short-lived wrappers.
        let mut child = cmd
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .spawn()?;
        if unsafe {
            AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
                || ResumeThread(child.main_thread_handle().as_raw_handle()) == u32::MAX
        } {
            let error = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok(job)
    }
    pub fn alive(&self) -> io::Result<bool> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        if unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ActiveProcesses != 0)
    }
    pub async fn stop(&self) -> io::Result<()> {
        if self.alive()?
            && unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0
            && self.alive()?
        {
            return Err(io::Error::other("Could not stop startup job"));
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while self.alive()? {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            Ok(())
        })
        .await?
    }
}
