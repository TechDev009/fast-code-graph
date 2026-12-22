use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::error::LspError;
use crate::registry::{build_safe_env, ServerSpec};

/// Maximum bytes retained from a language server's stderr for crash diagnostics.
const MAX_STDERR_BYTES: usize = 16 * 1024;

/// Supervised language server OS process with scrubbed environment, bounded stderr draining,
/// and guaranteed process-group teardown on drop.
pub struct LspProcess {
    child: Child,
    #[cfg(unix)]
    pgid: libc::pid_t,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    _stderr_thread: Option<JoinHandle<()>>,
}

impl LspProcess {
    /// Spawns `bin` with `spec`'s arguments and scrubbed environment inside `cwd`.
    ///
    /// Returns `(LspProcess, ChildStdin, ChildStdout)` so the caller can hand `stdout`
    /// to a dedicated reader thread.
    pub fn spawn(
        bin: &Path,
        spec: &ServerSpec,
        cwd: &Path,
    ) -> Result<(Self, ChildStdin, ChildStdout), LspError> {
        let mut cmd = Command::new(bin);
        cmd.args(&spec.args);
        cmd.current_dir(cwd);
        cmd.env_clear();
        for (k, v) in build_safe_env(spec) {
            cmd.env(k, v);
        }
        if !crate::trust::workspace_trusted() {
            cmd.envs(crate::trust::untrusted_env(spec.language).iter().copied());
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setsid()` is async-signal-safe (POSIX.1-2001) and allocates no memory.
            // Putting the child into its own session/process group ensures `Drop` can kill
            // both the server and any grandchild helpers (e.g. `tsserver`).
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }

        let mut child = cmd.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Protocol("missing language server stdin pipe".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Protocol("missing language server stdout pipe".into()))?;
        let stderr = child.stderr.take();

        #[cfg(unix)]
        let pgid = child.id() as libc::pid_t;

        let stderr_tail = Arc::new(Mutex::new(Vec::with_capacity(1024)));
        let stderr_thread = stderr.map(|mut pipe| {
            let tail = Arc::clone(&stderr_tail);
            std::thread::Builder::new()
                .name(format!("fcg-lsp-stderr-{}", spec.server_name))
                .spawn(move || {
                    let mut chunk = [0u8; 2048];
                    loop {
                        match pipe.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if let Ok(mut buf) = tail.lock() {
                                    buf.extend_from_slice(&chunk[..n]);
                                    if buf.len() > MAX_STDERR_BYTES {
                                        let excess = buf.len() - MAX_STDERR_BYTES;
                                        buf.drain(..excess);
                                    }
                                }
                            }
                        }
                    }
                })
                .ok()
        });

        Ok((
            Self {
                child,
                #[cfg(unix)]
                pgid,
                stderr_tail,
                _stderr_thread: stderr_thread.flatten(),
            },
            stdin,
            stdout,
        ))
    }

    /// Returns `true` if the process has not yet exited.
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Returns the most recent bounded stderr output (UTF-8 lossy) for diagnostics.
    pub fn stderr_snapshot(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|buf| String::from_utf8_lossy(&buf).into_owned())
            .unwrap_or_default()
    }

    /// Terminates the entire process group (on Unix) or child process and reaps it.
    pub fn terminate(&mut self) {
        #[cfg(unix)]
        {
            if self.pgid > 0 {
                // SAFETY: `self.pgid` is the positive PID/PGID of the child created by `setsid()`.
                // Sending SIGKILL to `-pgid` kills the child and all of its descendants.
                unsafe {
                    libc::kill(-self.pgid, libc::SIGKILL);
                }
                // Once reaped the id can be reused, so a second call must not signal it.
                self.pgid = 0;
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for LspProcess {
    fn drop(&mut self) {
        self.terminate();
    }
}
