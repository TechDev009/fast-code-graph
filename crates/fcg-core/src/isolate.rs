//! Tree-sitter parsing in killable child processes.
//!
//! A few KB of malformed source can make one parser step allocate gigabytes (`ts_parser__accept`),
//! and that step never reaches a progress callback, so only ending the process bounds it.

use std::io::{self, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::extract::{extract_file, generic::extract_generic_code};
use crate::ir::{Lang, ParsedFile};
use crate::threads::PARSE_STACK_BYTES;

/// First argument that turns the host binary into a parse worker.
pub const WORKER_ARG: &str = "__parse-worker";

const HANDSHAKE: &str = env!("FCG_EXTRACTOR_ID");
const MEMORY_LIMIT_BYTES: u64 = 768 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(5);
const WATCHDOG_TICK: Duration = Duration::from_millis(5);
/// Smaller inputs cannot reach either limit, so they skip the round trip.
const MIN_ISOLATED_BYTES: usize = 1024;

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
static IDLE: Mutex<Vec<Worker>> = Mutex::new(Vec::new());

#[derive(Serialize, Deserialize)]
enum Request<'a> {
    Extract { rel_path: &'a str, bytes: &'a [u8] },
    Check { lang: Lang, bytes: &'a [u8] },
}

enum Outcome {
    Done(Vec<u8>),
    /// The worker hit a limit or crashed on this input.
    Killed,
    /// No worker could be started.
    Unavailable,
}

/// Parse in child processes of `program`, which must call [`run_worker`] for [`WORKER_ARG`].
/// Without this call, parsing stays in process and is unbounded.
pub fn enable(program: PathBuf) {
    let _ = PROGRAM.set(program);
}

/// [`extract_file`], falling back to the flat text scan when parsing exceeds the limits.
pub(crate) fn extract(rel_path: &str, bytes: &[u8], ast_eligible: bool) -> ParsedFile {
    if !ast_eligible || bytes.len() < MIN_ISOLATED_BYTES {
        return extract_file(rel_path, bytes, ast_eligible);
    }
    match call(&Request::Extract { rel_path, bytes }) {
        Outcome::Done(reply) => {
            if let Ok(parsed) = postcard::from_bytes(&reply) {
                return parsed;
            }
        }
        Outcome::Killed => {
            eprintln!(
                "fcg: parser failed or hit its limits on {rel_path}; indexed by text scan only"
            );
            let mut flat = extract_generic_code(bytes);
            flat.lang = Lang::from_rel_path(rel_path);
            return flat;
        }
        Outcome::Unavailable => {}
    }
    extract_file(rel_path, bytes, ast_eligible)
}

/// Whether parsing `bytes` in this process stays within the limits.
pub(crate) fn parse_is_safe(lang: Lang, bytes: &[u8]) -> bool {
    bytes.len() < MIN_ISOLATED_BYTES
        || !matches!(call(&Request::Check { lang, bytes }), Outcome::Killed)
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Worker {
    fn spawn() -> Option<Self> {
        let mut child = Command::new(PROGRAM.get()?)
            .arg(WORKER_ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let pipes = child.stdin.take().zip(child.stdout.take());
        let Some((stdin, stdout)) = pipes else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        let mut worker = Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        // A binary replaced by an upgrade would answer in a different format.
        match read_frame(&mut worker.stdout) {
            Ok(Some(id)) if id == HANDSHAKE.as_bytes() => Some(worker),
            _ => None,
        }
    }

    fn round_trip(&mut self, request: &[u8]) -> Option<Vec<u8>> {
        write_frame(&mut self.stdin, request).ok()?;
        read_frame(&mut self.stdout).ok().flatten()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn call(request: &Request<'_>) -> Outcome {
    if PROGRAM.get().is_none() {
        return Outcome::Unavailable;
    }
    let Ok(encoded) = postcard::to_allocvec(request) else {
        return Outcome::Unavailable;
    };
    let pooled = IDLE.lock().unwrap_or_else(|e| e.into_inner()).pop();
    if let Some(mut worker) = pooled {
        if let Some(reply) = worker.round_trip(&encoded) {
            return finish(worker, reply);
        }
        // A reused worker may have died idle or carry memory from earlier files: retry fresh.
    }
    let Some(mut worker) = Worker::spawn() else {
        return Outcome::Unavailable;
    };
    match worker.round_trip(&encoded) {
        Some(reply) => finish(worker, reply),
        None => Outcome::Killed,
    }
}

fn finish(worker: Worker, reply: Vec<u8>) -> Outcome {
    IDLE.lock().unwrap_or_else(|e| e.into_inner()).push(worker);
    Outcome::Done(reply)
}

fn write_frame(writer: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

/// `Ok(None)` on a clean end of stream between frames.
fn read_frame(reader: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match reader.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u64::from(u32::from_le_bytes(len));
    let mut payload = Vec::new();
    reader.take(len).read_to_end(&mut payload)?;
    if payload.len() as u64 != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some(payload))
}

/// Serves parse requests on stdin until it closes, exiting the process if one exceeds a limit.
/// `memory_bytes` reports this process's footprint; a probe returning 0 leaves only the time limit.
pub fn run_worker(memory_bytes: fn() -> u64) -> ExitCode {
    // `true` when a request starts, `false` when it ends. Blocks between requests, so idle
    // workers never wake. The worker polices itself so that an orphaned one still stops.
    let (busy, requests) = mpsc::channel::<bool>();
    let watchdog = std::thread::Builder::new().spawn(move || {
        while requests.recv().is_ok() {
            let started = Instant::now();
            while let Err(mpsc::RecvTimeoutError::Timeout) = requests.recv_timeout(WATCHDOG_TICK) {
                if started.elapsed() > TIME_LIMIT || memory_bytes() > MEMORY_LIMIT_BYTES {
                    std::process::exit(1);
                }
            }
        }
    });
    if watchdog.is_err() {
        return ExitCode::FAILURE;
    }

    let serve = move || -> io::Result<()> {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        write_frame(&mut output, HANDSHAKE.as_bytes())?;
        while let Some(frame) = read_frame(&mut input)? {
            let request: Request<'_> =
                postcard::from_bytes(&frame).map_err(|_| io::ErrorKind::InvalidData)?;
            let _ = busy.send(true);
            let reply = match request {
                Request::Extract { rel_path, bytes } => {
                    postcard::to_allocvec(&extract_file(rel_path, bytes, true))
                        .map_err(|_| io::ErrorKind::InvalidData)?
                }
                Request::Check { lang, bytes } => {
                    drop(crate::ast_scan::parse_tree_in_process(lang, bytes));
                    Vec::new()
                }
            };
            let _ = busy.send(false);
            write_frame(&mut output, &reply)?;
        }
        Ok(())
    };
    let served = std::thread::Builder::new()
        .stack_size(PARSE_STACK_BYTES)
        .spawn(serve)
        .map(|handle| handle.join());
    match served {
        Ok(Ok(Ok(()))) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// Resident memory from procfs. Elsewhere the host has to supply a probe: it needs FFI, which
/// this crate does not use.
pub fn procfs_memory_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|kb| kb.trim().trim_end_matches(" kB").parse::<u64>().ok())
        .map_or(0, |kb| kb.saturating_mul(1024))
}
