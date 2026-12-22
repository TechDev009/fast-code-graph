//! Writes to a language server on a dedicated thread, so a server that stops reading its stdin
//! can neither hold a caller past its deadline nor stall the thread that drains its stdout.

use std::io::Write;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::Value;

use crate::error::LspError;
use crate::framing::write_lsp_frame;

/// Messages waiting to be written. A full queue means the server has stopped reading.
const QUEUE_DEPTH: usize = 64;

struct Outgoing {
    payload: Value,
    written: Option<mpsc::SyncSender<Result<(), LspError>>>,
}

#[derive(Clone)]
pub(crate) struct Outbox {
    queue: mpsc::SyncSender<Outgoing>,
}

impl Outbox {
    pub(crate) fn start(
        thread_name: String,
        mut sink: impl Write + Send + 'static,
    ) -> std::io::Result<Self> {
        let (queue, pending) = mpsc::sync_channel::<Outgoing>(QUEUE_DEPTH);
        std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                for message in pending {
                    let result = write_lsp_frame(&mut sink, &message.payload);
                    let broken = matches!(result, Err(LspError::Io(_)));
                    if let Some(written) = message.written {
                        let _ = written.send(result);
                    }
                    if broken {
                        break;
                    }
                }
            })?;
        Ok(Self { queue })
    }

    /// Returns once `payload` is written. `LspError::Timeout` means the server is not reading;
    /// the stream may then hold half a frame, so the caller must kill the server.
    pub(crate) fn send(
        &self,
        payload: Value,
        method: &str,
        timeout: Duration,
    ) -> Result<(), LspError> {
        let stalled = || LspError::Timeout {
            method: method.to_owned(),
            timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
        };
        let (written, done) = mpsc::sync_channel(1);
        self.queue
            .try_send(Outgoing {
                payload,
                written: Some(written),
            })
            .map_err(|err| match err {
                mpsc::TrySendError::Full(_) => stalled(),
                mpsc::TrySendError::Disconnected(_) => LspError::ServerClosed,
            })?;
        match done.recv_timeout(timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(stalled()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(LspError::ServerClosed),
        }
    }

    /// Queues without waiting, for replies sent from the reader thread. Dropped if the queue is
    /// full, which only happens once the server has stopped reading.
    pub(crate) fn post(&self, payload: Value) {
        let _ = self.queue.try_send(Outgoing {
            payload,
            written: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A pipe nobody reads: every write blocks until the test releases it.
    struct Stuck(mpsc::Receiver<()>);

    impl Write for Stuck {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            let _ = self.0.recv();
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_server_that_stops_reading_cannot_block_callers() {
        let (release, gate) = mpsc::channel();
        let outbox = Outbox::start("test".into(), Stuck(gate)).expect("start");
        let short = Duration::from_millis(50);
        let first = outbox.send(json!(1), "didOpen", short);
        assert!(matches!(first, Err(LspError::Timeout { .. })));
        for _ in 0..2 * QUEUE_DEPTH {
            outbox.post(json!(2));
        }
        let full = outbox.send(json!(3), "didChange", Duration::from_secs(60));
        assert!(matches!(full, Err(LspError::Timeout { .. })));
        drop(release);
    }
}
