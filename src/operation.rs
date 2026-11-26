use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::RefCell,
    fs::File,
    io::{self, Read, Seek},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
        },
    },
};

pub(crate) type Cancel = Arc<AtomicBool>;

thread_local! {
    static CANCEL: RefCell<Option<Cancel>> = const { RefCell::new(None) };
}

pub(crate) fn with_cancel<T>(token: Option<Cancel>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Cancel>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CANCEL.set(self.0.take());
        }
    }
    let _restore = Restore(CANCEL.replace(token));
    f()
}

pub(crate) fn check_cancelled() -> Result<()> {
    ensure!(
        !CANCEL.with_borrow(|token| token.as_ref().is_some_and(|t| t.load(Ordering::Acquire))),
        "Operation cancelled"
    );
    Ok(())
}

fn wait(child: &mut Child, timeout: Duration, outputs: &[&File], limit: u64) -> Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        check_cancelled()?;
        if Instant::now() >= deadline {
            bail!(
                "Child operation timed out after {:.1}s",
                timeout.as_secs_f64()
            );
        }
        for file in outputs {
            ensure!(
                file.metadata()?.len() <= limit,
                "Child output exceeded its size limit"
            );
        }
        thread::sleep(Duration::from_millis(25));
    }
}

pub(crate) fn wait_or_terminate(
    mut child: Child,
    timeout: Duration,
    outputs: &[&File],
    limit: u64,
) -> Result<ExitStatus> {
    let result = wait(&mut child, timeout, outputs, limit);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

// This job is only for short-lived helpers. Service daemons have a distinct lifecycle.
fn run_helper(
    command: &mut Command,
    timeout: Duration,
    outputs: &[&File],
    limit: u64,
) -> Result<ExitStatus> {
    let (child, job) = spawn_in_job(command)?;
    let status = wait_or_terminate(child, timeout, outputs, limit);
    drop(job);
    status
}
pub(crate) fn spawn_in_job(command: &mut Command) -> Result<(Child, OwnedHandle)> {
    let job = unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let job = OwnedHandle::from_raw_handle(raw);
        let mut options = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        options.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&options as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&options) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        job
    };
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .spawn()?;
    let setup = (|| -> Result<()> {
        unsafe {
            if AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) == 0 {
                return Err(io::Error::last_os_error())
                    .context("Assigning helper to its Windows job");
            }
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error().into());
            }
            let snapshot = OwnedHandle::from_raw_handle(raw);
            let mut entry = THREADENTRY32::default();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry) != 0;
            while found {
                if entry.th32OwnerProcessID == child.id() {
                    let raw = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if raw.is_null() {
                        return Err(io::Error::last_os_error().into());
                    }
                    let handle = OwnedHandle::from_raw_handle(raw);
                    if ResumeThread(handle.as_raw_handle()) == u32::MAX {
                        return Err(io::Error::last_os_error().into());
                    }
                    return Ok(());
                }
                found = Thread32Next(snapshot.as_raw_handle(), &mut entry) != 0;
            }
        }
        bail!("Could not resume suspended helper")
    })();
    if let Err(error) = setup {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    Ok((child, job))
}

fn read_capture(mut file: File, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        file.metadata()?.len() <= limit,
        "Child output exceeded its size limit"
    );
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "Child output exceeded its size limit"
    );
    Ok(bytes)
}

pub(crate) fn output(command: &mut Command, timeout: Duration, limit: u64) -> Result<Output> {
    check_cancelled()?;
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let status = run_helper(command, timeout, &[&stdout, &stderr], limit)?;
    Ok(Output {
        status,
        stdout: read_capture(stdout, limit)?,
        stderr: read_capture(stderr, limit)?,
    })
}

pub(crate) fn write_backup(command: &mut Command, file: File) -> Result<()> {
    check_cancelled()?;
    let stderr = tempfile::tempfile()?;
    command
        .stdout(file)
        .stderr(stderr.try_clone()?)
        .stdin(Stdio::null());
    let status = run_helper(command, Duration::from_secs(24 * 3600), &[&stderr], 1 << 20)?;
    ensure!(
        status.success(),
        "Backup failed: {}",
        String::from_utf8_lossy(&read_capture(stderr, 1 << 20)?)
    );
    check_cancelled()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    fn sleeper() -> Command {
        let mut command = Command::new(crate::catalog::sys("ping.exe"));
        command
            .creation_flags(0x08000000)
            .args(["-n", "30", "127.0.0.1"]);
        command
    }
    #[test]
    fn cancelling_a_helper_reaps_its_child_process() -> Result<()> {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
        };
        let tmp = tempfile::tempdir()?;
        let marker = tmp.path().join("child.pid");
        let token = Arc::new(AtomicBool::new(false));
        let pid = thread::scope(|scope| -> Result<u32> {
            let signal = token.clone();
            let file = marker.clone();
            let worker=scope.spawn(move || {
                let mut c=Command::new(crate::catalog::sys("WindowsPowerShell/v1.0/powershell.exe"));
                c.args(["-NoProfile","-NonInteractive","-Command",r#"$p=Start-Process -FilePath ([IO.Path]::Combine($env:SystemRoot,'System32','ping.exe')) -ArgumentList '-n','60','127.0.0.1' -NoNewWindow -PassThru; [IO.File]::WriteAllText($env:PORTSTACK_TEST_CHILD_PID,[string]$p.Id); $p.WaitForExit()"#]);
                c.env("PORTSTACK_TEST_CHILD_PID",file);
                with_cancel(Some(signal),||output(&mut c,Duration::from_secs(12),1<<20))
            });
            let deadline = Instant::now() + Duration::from_secs(8);
            let pid = loop {
                if let Some(pid) = std::fs::read_to_string(&marker)
                    .ok()
                    .and_then(|p| p.parse::<u32>().ok())
                {
                    break Some(pid);
                }
                if Instant::now() > deadline {
                    break None;
                }
                thread::sleep(Duration::from_millis(20));
            };
            token.store(true, Ordering::Release);
            let e = worker.join().unwrap().unwrap_err();
            ensure!(e.to_string().contains("cancelled"), "{e:#}");
            pid.context("Child PID was not written")
        })?;
        unsafe {
            let raw = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !raw.is_null() {
                let handle = OwnedHandle::from_raw_handle(raw);
                ensure!(
                    WaitForSingleObject(handle.as_raw_handle(), 2000) == 0,
                    "Helper child remained alive after cancellation"
                );
            } else {
                ensure!(
                    io::Error::last_os_error().raw_os_error() == Some(87),
                    "Could not verify child exit"
                );
            }
        }
        Ok(())
    }
    #[test]
    fn deadline_and_cancellation_interrupt_an_active_helper() {
        let start = Instant::now();
        let error = output(&mut sleeper(), Duration::from_millis(100), 4096).unwrap_err();
        assert!(error.to_string().contains("timed out"));
        let token = Arc::new(AtomicBool::new(false));
        thread::scope(|scope| {
            let signal = token.clone();
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(300));
                signal.store(true, Ordering::Release);
            });
            let error = with_cancel(Some(token), || {
                output(&mut sleeper(), Duration::from_secs(30), 4096)
            })
            .unwrap_err();
            assert!(error.to_string().contains("cancelled"));
        });
        assert!(start.elapsed() < Duration::from_secs(4));
    }
}
