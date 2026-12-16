//! Deadline and pipe handling shared by the media tools and test commands.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(crate) const DIAGNOSTIC_LIMIT: usize = 64 * 1024;
pub(crate) const METADATA_LIMIT: usize = 8 * 1024 * 1024;
pub(crate) const MEDIA_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

#[cfg(test)]
pub(crate) fn test_status(command: &mut Command) -> io::Result<ExitStatus> {
    let output = capture(command, Duration::from_secs(90), 0)?;
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr.bytes)
    );
    Ok(output.status)
}

#[derive(Debug)]
pub(crate) struct Deadline {
    cancel: Sender<()>,
    waiter: Option<JoinHandle<io::Result<ExitStatus>>>,
}

impl Deadline {
    pub(crate) fn watch(child: Child, timeout: Duration) -> Self {
        Self::watch_until(child, timeout, None)
    }

    pub(crate) fn watch_until(
        mut child: Child,
        timeout: Duration,
        stop: Option<Arc<AtomicBool>>,
    ) -> Self {
        let (cancel, cancelled) = mpsc::channel();
        let started = Instant::now();
        let waiter = thread::spawn(move || {
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                if stop
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "subprocess cancelled",
                    ));
                }
                let remaining = timeout.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    let _ = child.kill();
                    child.wait()?;
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "subprocess deadline exceeded",
                    ));
                }
                if cancelled
                    .recv_timeout(remaining.min(Duration::from_millis(10)))
                    .is_ok()
                {
                    let _ = child.kill();
                    return child.wait();
                }
            }
        });
        Self {
            cancel,
            waiter: Some(waiter),
        }
    }

    pub(crate) fn wait(&mut self) -> io::Result<ExitStatus> {
        self.waiter
            .take()
            .expect("waiting once")
            .join()
            .map_err(|_| io::Error::other("subprocess waiter panicked"))?
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if self.waiter.is_some() {
            let _ = self.cancel.send(());
            let _ = self.wait();
        }
    }
}

pub(crate) struct Captured {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

pub(crate) fn drain(mut reader: impl Read, limit: usize) -> io::Result<Captured> {
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut buf = [0; 8192];
    loop {
        let n = match reader.read(&mut buf) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if n == 0 {
            return Ok(Captured { bytes, truncated });
        }
        let retained = n.min(limit - bytes.len());
        bytes.extend_from_slice(&buf[..retained]);
        truncated |= retained != n;
    }
}

pub(crate) struct Output {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Captured,
    pub(crate) stderr: Captured,
}

pub(crate) fn capture(
    command: &mut Command,
    timeout: Duration,
    stdout_limit: usize,
) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    let mut deadline = Deadline::watch(child, timeout);
    thread::scope(|scope| {
        let errors = scope.spawn(move || drain(stderr, DIAGNOSTIC_LIMIT));
        let stdout = drain(stdout, stdout_limit);
        let status = deadline.wait()?;
        let stderr = errors
            .join()
            .map_err(|_| io::Error::other("stderr reader panicked"))??;
        Ok(Output {
            status,
            stdout: stdout?,
            stderr,
        })
    })
}
