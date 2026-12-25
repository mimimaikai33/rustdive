//! A minimal HTTP/1.1 client that keeps the connection alive.
//!
//! Why not `reqwest`: the project has zero foreign crates so far, and an HTTP
//! client is the most expensive purchase one can make — Tokio, TLS, Hyper, a
//! tree of dependencies. We need exactly one thing: send JSON to a service on
//! loopback or in the tailnet and read JSON back. No TLS, no cookies, no
//! redirects.
//!
//! Why the connection is kept: measured, rebuilding a Mach connection costs
//! 34 ms, the AX walk only 4 to 7 ms. A client that connects per call is 30
//! times slower than one that does not. That is the whole reason this file
//! exists.

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// The `curl` binary every macOS ships. Cloud providers speak HTTPS, and this
/// workspace has no TLS stack — adding one would mean a tree of foreign crates
/// the project refuses. `curl` is the one TLS-capable HTTP client that is
/// always present, the same way `/usr/bin/fm` is always the path to Apple's
/// on-device model. Local and tailnet endpoints keep using `Conn`, which is
/// faster (keep-alive, no process spawn); only `https://` URLs go through
/// `curl`.
const CURL: &str = "/usr/bin/curl";

/// Counter for unique temporary file names.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A temporary file created with create-new semantics and mode 0600, deleted
/// on drop.
///
/// `curl -H @file` reads request headers from a file so that secret values
/// (Authorization, x-api-key) never appear in the process argument list, where
/// every local user can read them via `ps`. The file is created with
/// `create_new` (no symlink following, no clobbering of an existing path) and
/// mode 0600, and removed when the owner drops.
struct TempFile {
    path: PathBuf,
}

impl TempFile {
    fn create(purpose: &str) -> Result<TempFile, String> {
        let dir = std::env::temp_dir();
        for _ in 0..100 {
            let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = dir.join(format!("rustdive-{purpose}-{}-{n}", std::process::id()));
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            match opts.open(&path) {
                Ok(_) => return Ok(TempFile { path }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("cannot create temporary file: {e}")),
            }
        }
        Err("cannot create a unique temporary file".into())
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The request headers for one curl call, held in a 0600 temporary file.
///
/// Only the file path appears in curl's argv (`-H @<path>`); the header values
/// themselves never do. The file is deleted when this value drops, which is
/// when the curl process that read it is finished.
struct HeaderFile {
    file: TempFile,
}

impl HeaderFile {
    /// Validates every name/value pair and writes them as `Name: value` lines.
    ///
    /// CR/LF and other control characters are refused: a value containing a
    /// newline would smuggle a second header into the file, and curl would
    /// send it. This check is the last line before the wire.
    fn create(headers: &[(String, String)]) -> Result<HeaderFile, String> {
        let mut content = String::new();
        for (name, value) in headers {
            validate_header(name, value)?;
            content.push_str(name);
            content.push_str(": ");
            content.push_str(value);
            content.push('\n');
        }
        let file = TempFile::create("headers")?;
        std::fs::write(file.path(), content.as_bytes())
            .map_err(|e| format!("cannot write header file: {e}"))?;
        Ok(HeaderFile { file })
    }
}

/// Header names must be tokens; values must not carry control characters.
fn validate_header(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty()
        || name
            .chars()
            .any(|c| c.is_control() || c == ':' || c.is_whitespace())
    {
        return Err(format!("invalid header name: {name:?}"));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(format!("header {name} contains control characters"));
    }
    Ok(())
}

/// Builds the curl command for one POST.
///
/// The body goes through stdin (`--data-binary @-`), never argv; the headers
/// go through the header file (`-H @<path>`), never argv. `extra_args` carries
/// the per-call options (`--max-time`, `-w`, `-N`, `-D -`, …) and the URL is
/// always last.
fn curl_command(url: &str, header_file: &HeaderFile, extra_args: &[String]) -> Command {
    let mut cmd = Command::new(CURL);
    cmd.args(["-sS", "-X", "POST"])
        .arg("-H")
        .arg(format!("@{}", header_file.file.path().display()))
        .args(["--data-binary", "@-"])
        .args(extra_args)
        .arg(url);
    cmd
}

/// The constant headers every JSON POST carries, before the caller's own.
fn json_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut all = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Accept".to_string(), "application/json".to_string()),
    ];
    all.extend(headers.iter().cloned());
    all
}

/// POSTs a JSON body to an HTTPS URL through `curl` and returns the reply body.
///
/// `headers` are extra request headers (`x-api-key`, `anthropic-version`, …);
/// the caller builds them per provider. The key never appears in an error
/// message: `curl` errors name the URL and the status, and the response body
/// is truncated before it reaches a caller that might log it.
///
/// Why a process spawn per call and not a kept connection: cloud round trips
/// are 500–2000 ms, dominated by the provider, not by the 5 ms `curl` needs to
/// start. The keep-alive `Conn` matters for local endpoints answering in
/// single-digit milliseconds; for cloud endpoints the spawn is noise.
pub fn https_post(
    url: &str,
    body: &str,
    headers: &[(String, String)],
    timeout: Duration,
) -> Result<String, String> {
    if !std::path::Path::new(CURL).exists() {
        return Err("curl is not available at /usr/bin/curl".into());
    }
    if !url.starts_with("https://") {
        return Err(format!("https_post needs an https:// URL, got {url:?}"));
    }
    // Headers ride in a 0600 temp file (`-H @file`): only the path appears in
    // argv, so Authorization/x-api-key values never show up in the process
    // list. The file is deleted when `header_file` drops at the end of this
    // function, after curl has exited.
    let header_file = HeaderFile::create(&json_headers(headers))?;
    let mut cmd = curl_command(
        url,
        &header_file,
        &[
            "--max-time".to_string(),
            timeout.as_secs_f64().ceil().to_string(),
        ],
    );
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("curl did not start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // The body goes through stdin (`--data-binary @-`), not argv: a body
        // with a screenshot is far too large for the process list, and stdin
        // is not recorded anywhere.
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        // curl error messages name the URL and the OS error, never headers.
        return Err(format!(
            "curl: {}",
            err.trim().chars().take(300).collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // curl -sS does not surface the HTTP status on stdout. A provider error
    // (401, 429, 500) arrives as a JSON body with an `error` field; the caller
    // parses it. We prefix nothing — the body is the reply.
    Ok(text)
}

/// POSTs with the HTTP status code, for callers that need to distinguish
/// 401 (bad key) from 429 (rate limit) from 500 (provider down).
///
/// Uses `-w` to append the status code to the output, separated by a newline
/// the body cannot contain (JSON has no raw newlines outside strings, and
/// those are escaped).
pub fn https_post_status(
    url: &str,
    body: &str,
    headers: &[(String, String)],
    timeout: Duration,
) -> Result<(u16, String), String> {
    if !std::path::Path::new(CURL).exists() {
        return Err("curl is not available at /usr/bin/curl".into());
    }
    if !url.starts_with("https://") {
        return Err(format!("https_post_status needs an https:// URL, got {url:?}"));
    }
    let header_file = HeaderFile::create(&json_headers(headers))?;
    let mut cmd = curl_command(
        url,
        &header_file,
        &[
            "--max-time".to_string(),
            timeout.as_secs_f64().ceil().to_string(),
            "-w".to_string(),
            "\n%{http_code}".to_string(),
        ],
    );
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("curl did not start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "curl: {}",
            err.trim().chars().take(300).collect::<String>()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    // The last line is the status code curl appended via -w.
    let Some((body, status_line)) = text.rsplit_once('\n') else {
        return Ok((0, text));
    };
    let status = status_line.trim().parse::<u16>().unwrap_or(0);
    Ok((status, body.to_string()))
}

/// An open connection to an HTTP/1.1 service.
pub struct Conn {
    stream: TcpStream,
    host: String,
    port: u16,
    /// Read buffer that survives across calls: after a reply the bytes of the
    /// next one may already sit in the buffer.
    buf: Vec<u8>,
    /// Has the connection become unusable?
    ///
    /// After an error the rest of an old reply is still in the socket. Buffering
    /// alone does not help: those bytes are already on their way and would be
    /// read as a header line on the next call. `status_code` then returns 0,
    /// which is not >= 400, and a real 500 would come back as a success. That is
    /// why a connection that was disturbed once is not used again.
    dead: bool,
    /// A bearer token, when the endpoint asks for one.
    ///
    /// Not every model service is a local one: an endpoint in another network,
    /// or any chat-completions service, wants a header. The value never appears
    /// in an error message — a key in a log is a published key.
    auth: Option<String>,
}

/// Upper bound for a reply.
///
/// The only place in the project that reads bytes from a foreign machine is an
/// embedding service in the tailnet. Without a lid it can fill the memory of
/// the service until the system steps in.
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

impl Conn {
    /// Opens a connection. `timeout` applies to the handshake and to each
    /// single read operation, not to the total duration — a model may compute
    /// for a long time without us declaring the connection dead.
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Conn, String> {
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("{host}:{port} not resolvable: {e}"))?
            .next()
            .ok_or_else(|| format!("{host}:{port} has no address"))?;

        let stream =
            TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("connect: {e}"))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("read timeout: {e}"))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| format!("write timeout: {e}"))?;
        let _ = stream.set_nodelay(true);

        Ok(Conn {
            stream,
            host: host.to_string(),
            port,
            buf: Vec::with_capacity(8192),
            dead: false,
            auth: None,
        })
    }

    /// Sends a bearer token with every following request.
    pub fn authorize(&mut self, key: &str) {
        let key = key.trim();
        if !key.is_empty()
            && !key
                .chars()
                .any(|c| c.is_control() || c == '\r' || c == '\n')
        {
            self.auth = Some(key.to_string());
        }
    }

    /// The header line for the token, or nothing.
    fn auth_line(&self) -> String {
        match &self.auth {
            Some(k) => format!("Authorization: Bearer {k}\r\n"),
            None => String::new(),
        }
    }

    /// Sends a POST with a JSON body and reads the reply.
    ///
    /// On a connection-level error the connection is discarded; the next call
    /// builds a new one. A half-read stream cannot be repaired, and a second
    /// attempt on the same socket would read the reply of the first call as the
    /// reply of the second.
    pub fn post_json(&mut self, path: &str, body: &str) -> Result<String, String> {
        if self.dead {
            return Err("connection was discarded; connect again".into());
        }

        let req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {len}\r\n\
             Accept: application/json\r\n\
             {auth}\
             Connection: keep-alive\r\n\
             \r\n\
             {body}",
            host = self.host,
            port = self.port,
            len = body.len(),
            auth = self.auth_line(),
        );

        if let Err(e) = self.stream.write_all(req.as_bytes()) {
            self.dead = true;
            self.buf.clear();
            return Err(format!("send: {e}"));
        }
        if let Err(e) = self.stream.flush() {
            self.dead = true;
            self.buf.clear();
            return Err(format!("send: {e}"));
        }

        self.read_response()
    }

    /// Is the connection unusable after an error?
    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// Reads one complete reply from the buffer.
    ///
    /// A protocol, transport or truncated-read error makes the connection
    /// unusable: after a timeout in the middle of the body there are leftover
    /// bytes in the socket that would be read as a header line on the next call.
    /// An HTTP error status (>= 400) whose complete body was consumed leaves
    /// the stream in sync, so the connection stays reusable — the `/completion`
    /// fallback in `llm.rs` depends on that.
    fn read_response(&mut self) -> Result<String, String> {
        if self.dead {
            return Err("connection was discarded; connect again".into());
        }
        match self.read_response_inner() {
            Ok(s) => Ok(s),
            Err(e) => {
                if !e.reusable {
                    self.dead = true;
                    self.buf.clear();
                }
                Err(e.message)
            }
        }
    }

    fn read_response_inner(&mut self) -> Result<String, ReplyError> {
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut chunk = [0u8; 16 * 1024];

        loop {
            // 1. Are the header lines complete?
            if let Some(head_end) = find_headers_end(&self.buf) {
                let head = String::from_utf8_lossy(&self.buf[..head_end]).to_string();
                let body_start = head_end + 4;
                let status = status_code(&head);

                let chunked = header_value(&head, "transfer-encoding")
                    .map(|v| v.to_ascii_lowercase().contains("chunked"))
                    .unwrap_or(false);

                // Determine the complete body together with the length used and
                // whether the peer closed the connection to delimit it.
                // `consumed` refers to `self.buf`, so the rest survives for the
                // next reply on the same connection.
                let complete: Option<(Vec<u8>, usize, bool)> = if chunked {
                    decode_chunked(&self.buf[body_start..])
                        .map(|(body, used)| (body, body_start + used, false))
                } else if let Some(len) = header_value(&head, "content-length")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                {
                    if self.buf.len() >= body_start + len {
                        Some((
                            self.buf[body_start..body_start + len].to_vec(),
                            body_start + len,
                            false,
                        ))
                    } else {
                        None
                    }
                } else {
                    // No length field: the service closes after the body.
                    // Only a real EOF means "complete". A timeout means
                    // "aborted" and must not count as a success — otherwise
                    // half a JSON comes back as the reply.
                    match self.stream.read(&mut chunk) {
                        Ok(0) => {
                            let body = self.buf[body_start..].to_vec();
                            Some((body, self.buf.len(), true))
                        }
                        Ok(n) => {
                            if self.buf.len() + n > MAX_RESPONSE {
                                return Err(ReplyError::fatal(format!(
                                    "reply larger than {MAX_RESPONSE} bytes"
                                )));
                            }
                            self.buf.extend_from_slice(&chunk[..n]);
                            None
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => None,
                        Err(e) => return Err(ReplyError::fatal(format!("read: {e}"))),
                    }
                };

                if let Some((body, consumed, peer_closed)) = complete {
                    // The connection stays in sync: only what was used is dropped.
                    self.buf.drain(..consumed);
                    if peer_closed {
                        // The peer closed to delimit the body; nothing left to reuse.
                        self.dead = true;
                    }

                    let text = match String::from_utf8(body) {
                        Ok(t) => t,
                        Err(e) => {
                            return Err(ReplyError {
                                message: format!("reply is not UTF-8: {e}"),
                                reusable: !peer_closed,
                            });
                        }
                    };

                    if status >= 400 {
                        let short: String = text.chars().take(300).collect();
                        return Err(ReplyError {
                            message: format!("HTTP {status}: {short}"),
                            reusable: !peer_closed,
                        });
                    }
                    return Ok(text);
                }
            }

            if Instant::now() > deadline {
                self.buf.clear();
                return Err(ReplyError::fatal("deadline for the reply exceeded"));
            }

            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    if self.buf.is_empty() {
                        return Err(ReplyError::fatal("connection closed without a reply"));
                    }
                    // EOF is only a complete reply if the headers ended and no
                    // announced length is still outstanding. A short
                    // Content-Length body or a cut-off chunked stream is an
                    // error, never a reply.
                    let Some(head_end) = find_headers_end(&self.buf) else {
                        return Err(ReplyError::fatal(
                            "connection closed before the reply headers were complete",
                        ));
                    };
                    let head = String::from_utf8_lossy(&self.buf[..head_end]).to_string();
                    let body_start = head_end + 4;
                    let status = status_code(&head);
                    let chunked = header_value(&head, "transfer-encoding")
                        .map(|v| v.to_ascii_lowercase().contains("chunked"))
                        .unwrap_or(false);
                    if chunked {
                        // Complete chunked bodies were returned above; reaching
                        // EOF here means the terminating zero chunk never came.
                        return Err(ReplyError::fatal(
                            "connection closed before the chunked body was complete",
                        ));
                    }
                    if let Some(len) = header_value(&head, "content-length")
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        && self.buf.len() < body_start + len
                    {
                        return Err(ReplyError::fatal(format!(
                            "connection closed after {} of {len} announced body bytes",
                            self.buf.len().saturating_sub(body_start)
                        )));
                    }
                    // No length field: the body ends at EOF and is complete, but
                    // the connection itself is gone and must not be reused.
                    self.dead = true;
                    let body = self.buf[body_start..].to_vec();
                    self.buf.clear();
                    let text = String::from_utf8(body)
                        .map_err(|e| ReplyError::fatal(format!("reply is not UTF-8: {e}")))?;
                    if status >= 400 {
                        let short: String = text.chars().take(300).collect();
                        return Err(ReplyError {
                            message: format!("HTTP {status}: {short}"),
                            reusable: false,
                        });
                    }
                    return Ok(text);
                }
                Ok(n) => {
                    if self.buf.len() + n > MAX_RESPONSE {
                        return Err(ReplyError::fatal(format!(
                            "reply larger than {MAX_RESPONSE} bytes"
                        )));
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                    self.buf.clear();
                    return Err(ReplyError::fatal("timeout while reading"));
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.buf.clear();
                    return Err(ReplyError::fatal(format!("read: {e}")));
                }
            }
        }
    }

    /// A single GET for diagnostics, without a body.
    pub fn get(&mut self, path: &str) -> Result<String, String> {
        if self.dead {
            return Err("connection was discarded; connect again".into());
        }
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nAccept: application/json\r\n{}Connection: keep-alive\r\n\r\n",
            self.host,
            self.port,
            self.auth_line()
        );
        if let Err(e) = self.stream.write_all(req.as_bytes()) {
            self.dead = true;
            self.buf.clear();
            return Err(format!("Senden: {e}"));
        }
        self.read_response()
    }
}

// ------------------------------------------------ streaming line transport
//
// The transports below turn one POST into an owned, incremental line stream:
// `HttpLines` for plain HTTP (local/tailnet), `CurlLines` for HTTPS (cloud).
// Both deliver decoded body lines one at a time, preserve incomplete UTF-8
// and incomplete lines across reads, enforce the 32 MiB cap, fail closed on
// truncation and protocol errors, and can be cancelled from another thread
// through a cloned `CancelHandle` while a read is pending.

/// A cloneable handle that cancels a stream from another thread.
///
/// The handle is deliberately separate from the stream's read state: the
/// reader blocks inside `next_line` holding the stream's lock, so `cancel`
/// must not need that lock. For a socket the handle shuts the connection down
/// (a cloned `TcpStream` refers to the same socket, and `shutdown` affects all
/// of its descriptors), which unblocks a pending read immediately; for curl it
/// kills the child process, which closes the stdout pipe the reader waits on.
#[derive(Clone)]
pub enum CancelHandle {
    /// Plain-HTTP stream: shut the socket down.
    Socket {
        /// A clone of the stream's socket; `shutdown` on it affects the socket.
        /// In an `Arc` so cloning the handle is infallible.
        stream: Arc<TcpStream>,
        /// Set before the shutdown so a read that returns EOF afterwards is
        /// reported as a cancellation, not as a clean end.
        cancelled: Arc<AtomicBool>,
    },
    /// curl stream: kill the child process.
    Process {
        /// The curl child, shared with the reader side for the final `wait`.
        child: Arc<Mutex<Child>>,
        /// Set before the kill, for the same reason as above.
        cancelled: Arc<AtomicBool>,
    },
}

impl CancelHandle {
    /// Cancels the stream. Idempotent; safe to call after the stream ended.
    pub fn cancel(&self) {
        match self {
            CancelHandle::Socket { stream, cancelled } => {
                cancelled.store(true, Ordering::SeqCst);
                let _ = stream.shutdown(Shutdown::Both);
            }
            CancelHandle::Process { child, cancelled } => {
                cancelled.store(true, Ordering::SeqCst);
                if let Ok(mut child) = child.lock() {
                    let _ = child.kill();
                }
            }
        }
    }

    /// Has `cancel` been called on this handle (or a clone of it)?
    pub fn is_cancelled(&self) -> bool {
        match self {
            CancelHandle::Socket { cancelled, .. } | CancelHandle::Process { cancelled, .. } => {
                cancelled.load(Ordering::SeqCst)
            }
        }
    }
}

/// An append-only byte buffer with a consume cursor.
///
/// Decoding consumes from the front in small steps; a plain `Vec::drain` per
/// step would memmove the whole tail each time (quadratic under an adversarial
/// dribble). The cursor avoids that; the buffer is compacted only when the
/// consumed prefix grows past 64 KiB or is fully consumed.
#[derive(Default)]
struct ByteBuf {
    bytes: Vec<u8>,
    pos: usize,
}

impl ByteBuf {
    fn new() -> Self {
        Self::default()
    }

    /// The bytes not yet consumed.
    fn unconsumed(&self) -> &[u8] {
        &self.bytes[self.pos..]
    }

    fn unconsumed_len(&self) -> usize {
        self.bytes.len() - self.pos
    }

    fn append(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
    }

    /// Marks the first `n` unconsumed bytes as consumed.
    fn consume(&mut self, n: usize) {
        debug_assert!(n <= self.unconsumed_len());
        self.pos += n;
        if self.pos >= 64 * 1024 || self.pos == self.bytes.len() {
            self.bytes.drain(..self.pos);
            self.pos = 0;
        }
    }

    fn clear(&mut self) {
        self.bytes.clear();
        self.pos = 0;
    }
}

/// Splits a byte stream into complete UTF-8 lines.
///
/// A line is only decoded once its terminating `\n` has arrived, so a
/// multi-byte character split across two reads is rejoined before decoding —
/// `\n` can never be a UTF-8 continuation byte. A complete line that is not
/// valid UTF-8 is corruption, not a split character, and fails closed.
#[derive(Default)]
struct LineSplitter {
    buf: ByteBuf,
    /// Complete lines waiting to be returned.
    queue: VecDeque<String>,
    /// Bytes held by the queued lines (plus one per line for the newline), so
    /// `held` accounts for all memory this splitter retains.
    queued_bytes: usize,
}

impl LineSplitter {
    fn new() -> Self {
        Self::default()
    }

    /// Total bytes retained: undecoded buffer plus queued lines.
    fn held(&self) -> usize {
        self.buf.unconsumed_len() + self.queued_bytes
    }

    /// Appends bytes and extracts every complete line into the queue.
    ///
    /// Only the newly appended tail is scanned for newlines: every byte
    /// before it was scanned by an earlier call and held none, so repeated
    /// feeds stay linear even for one giant line.
    fn feed(&mut self, data: &[u8]) -> Result<(), String> {
        let prev_len = self.buf.unconsumed_len();
        self.buf.append(data);
        let avail = self.buf.unconsumed();
        let mut complete: Vec<(usize, String)> = Vec::new();
        let mut line_start = 0usize;
        let mut i = prev_len;
        while i < avail.len() {
            if avail[i] == b'\n' {
                let mut line_bytes = &avail[line_start..i];
                if line_bytes.last() == Some(&b'\r') {
                    line_bytes = &line_bytes[..line_bytes.len() - 1];
                }
                let line = std::str::from_utf8(line_bytes)
                    .map_err(|e| format!("stream line is not valid UTF-8: {e}"))?
                    .to_string();
                complete.push((i + 1, line));
                line_start = i + 1;
            }
            i += 1;
        }
        let mut consumed = 0usize;
        for (end, line) in complete {
            self.queued_bytes += line.len() + 1;
            self.queue.push_back(line);
            consumed = end;
        }
        if consumed > 0 {
            self.buf.consume(consumed);
        }
        Ok(())
    }

    /// Pops the oldest complete line, if any.
    fn next_line(&mut self) -> Option<String> {
        let line = self.queue.pop_front()?;
        self.queued_bytes = self.queued_bytes.saturating_sub(line.len() + 1);
        Some(line)
    }

    /// At end of stream: the leftover bytes, if any, are the final line (a
    /// body need not end with a newline). Invalid UTF-8 here means the stream
    /// was cut mid-character — truncation, and an error.
    fn finish(&mut self) -> Result<Option<String>, String> {
        if self.buf.unconsumed_len() == 0 {
            return Ok(None);
        }
        let avail = self.buf.unconsumed();
        let mut bytes = avail;
        if bytes.last() == Some(&b'\r') {
            bytes = &bytes[..bytes.len() - 1];
        }
        let line = std::str::from_utf8(bytes)
            .map_err(|e| format!("stream ended with invalid UTF-8: {e}"))?
            .to_string();
        let n = avail.len();
        self.buf.consume(n);
        Ok(Some(line))
    }
}

/// How the body of one response is framed.
enum Framing {
    /// `Transfer-Encoding: chunked`, decoded incrementally.
    Chunked,
    /// `Content-Length: total`; `remaining` counts down as bytes are decoded.
    ContentLength { remaining: usize, total: usize },
    /// No length field: the peer closes the connection to delimit the body.
    UntilEof,
    /// The body is complete.
    Done,
}

/// Incremental decoder from framed response bytes to body bytes.
struct BodyDecoder {
    framing: Framing,
    /// Framed bytes read but not yet decoded.
    raw: ByteBuf,
}

impl BodyDecoder {
    fn new(framing: Framing) -> Self {
        BodyDecoder {
            framing,
            raw: ByteBuf::new(),
        }
    }

    fn raw_len(&self) -> usize {
        self.raw.unconsumed_len()
    }

    fn feed(&mut self, data: &[u8]) {
        self.raw.append(data);
    }

    fn is_done(&self) -> bool {
        matches!(self.framing, Framing::Done)
    }

    /// The framing of a response, from its header block.
    ///
    /// Fails closed on the combinations that enable response smuggling or that
    /// this client cannot decode: both Transfer-Encoding and Content-Length,
    /// conflicting Content-Length values, an unparseable Content-Length, or a
    /// Transfer-Encoding other than chunked.
    fn detect(head: &str) -> Result<Framing, String> {
        let te = header_values(head, "transfer-encoding");
        let cl = header_values(head, "content-length");
        let chunked = te
            .iter()
            .any(|v| v.to_ascii_lowercase().contains("chunked"));
        if chunked && !cl.is_empty() {
            return Err(
                "response carries both Transfer-Encoding and Content-Length".into(),
            );
        }
        if chunked {
            return Ok(Framing::Chunked);
        }
        if !te.is_empty() {
            return Err(format!("unsupported Transfer-Encoding: {}", te.join(", ")));
        }
        if !cl.is_empty() {
            let first = cl[0].trim();
            if cl.iter().any(|v| v.trim() != first) {
                return Err("conflicting Content-Length headers".into());
            }
            let total = first
                .parse::<usize>()
                .map_err(|_| format!("invalid Content-Length: {first:?}"))?;
            return Ok(Framing::ContentLength {
                remaining: total,
                total,
            });
        }
        Ok(Framing::UntilEof)
    }

    /// Decodes every complete body byte currently buffered into `out`.
    ///
    /// Returns true when any progress was made (bytes consumed or framing
    /// advanced). Incomplete units (a partial chunk, a partial body) stay
    /// buffered for the next call.
    fn pump(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        let mut progress = false;
        loop {
            match self.framing {
                Framing::Done => return Ok(progress),
                Framing::UntilEof => {
                    let n = self.raw.unconsumed_len();
                    if n == 0 {
                        return Ok(progress);
                    }
                    let avail = self.raw.unconsumed();
                    out.extend_from_slice(avail);
                    self.raw.consume(n);
                    return Ok(true);
                }
                Framing::ContentLength { remaining, total } => {
                    if remaining == 0 {
                        // Anything beyond the announced length is not ours;
                        // the connection is single-use, so drop it.
                        self.raw.clear();
                        self.framing = Framing::Done;
                        progress = true;
                        continue;
                    }
                    let avail = self.raw.unconsumed();
                    if avail.is_empty() {
                        return Ok(progress);
                    }
                    let take = remaining.min(avail.len());
                    out.extend_from_slice(&avail[..take]);
                    self.raw.consume(take);
                    progress = true;
                    let left = remaining - take;
                    self.framing = if left == 0 {
                        self.raw.clear();
                        Framing::Done
                    } else {
                        Framing::ContentLength {
                            remaining: left,
                            total,
                        }
                    };
                }
                Framing::Chunked => {
                    let (consumed, done) = pump_chunked(self.raw.unconsumed(), out)?;
                    if consumed > 0 {
                        self.raw.consume(consumed);
                        progress = true;
                    }
                    if done {
                        self.raw.clear();
                        self.framing = Framing::Done;
                        return Ok(true);
                    }
                    return Ok(progress);
                }
            }
        }
    }

    /// The peer closed the connection. Only an EOF-delimited body ends cleanly
    /// here; a short Content-Length body or a chunked stream without its
    /// terminating chunk is truncation and fails closed.
    fn on_eof(&mut self) -> Result<(), String> {
        match self.framing {
            Framing::Done => Ok(()),
            Framing::UntilEof => {
                self.framing = Framing::Done;
                Ok(())
            }
            Framing::Chunked => {
                Err("connection closed before the chunked body was complete".into())
            }
            Framing::ContentLength { remaining, total } => Err(format!(
                "connection closed after {} of {total} announced body bytes",
                total - remaining
            )),
        }
    }
}

/// Decodes as many complete chunks as `avail` holds into `out`.
///
/// Returns `(consumed, done)`: `consumed` bytes of `avail` belong to complete
/// chunks (or to the terminating trailers) and can be dropped; `done` is true
/// when the terminating zero chunk and its trailers were seen. An incomplete
/// unit at the tail is left for the next call — nothing is consumed past it.
fn pump_chunked(avail: &[u8], out: &mut Vec<u8>) -> Result<(usize, bool), String> {
    let mut pos = 0usize;
    loop {
        let chunk_start = pos;
        // Chunk-size line, up to CRLF; extensions after ';' are ignored.
        let Some(rel) = avail[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Ok((chunk_start, false));
        };
        let line_end = pos + rel;
        let line = std::str::from_utf8(&avail[pos..line_end])
            .map_err(|_| "chunk size line is not ASCII".to_string())?;
        let size_str = line.split(';').next().unwrap_or("").trim();
        if size_str.is_empty() || !size_str.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("invalid chunk size line: {line:?}"));
        }
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| format!("chunk size out of range: {size_str:?}"))?;
        pos = line_end + 2;

        if size == 0 {
            // Terminator: optional trailer lines, then an empty line.
            loop {
                let Some(rel) = avail[pos..].windows(2).position(|w| w == b"\r\n") else {
                    return Ok((chunk_start, false));
                };
                let end = pos + rel;
                let empty = end == pos;
                pos = end + 2;
                if empty {
                    return Ok((pos, true));
                }
            }
        }

        // Chunk data plus its trailing CRLF. `size` comes from the network;
        // checked arithmetic keeps a huge value from wrapping.
        let Some(data_end) = pos.checked_add(size) else {
            return Err("chunk size overflows the address space".into());
        };
        let Some(frame_end) = data_end.checked_add(2) else {
            return Err("chunk size overflows the address space".into());
        };
        if frame_end > avail.len() {
            return Ok((chunk_start, false));
        }
        if &avail[data_end..frame_end] != b"\r\n" {
            return Err("corrupt chunk framing: missing CRLF after chunk data".into());
        }
        out.extend_from_slice(&avail[pos..data_end]);
        pos = frame_end;
    }
}

/// All values of a header, ignoring case. Multiple values matter for
/// Content-Length: conflicting duplicates are a smuggling signal.
fn header_values(head: &str, name: &str) -> Vec<String> {
    let want = name.to_ascii_lowercase();
    head.lines()
        .skip(1)
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            (k.trim().to_ascii_lowercase() == want).then(|| v.trim().to_string())
        })
        .collect()
}

/// An owned, incremental line stream over one plain-HTTP response.
///
/// Created by `Conn::post_json_lines`, which consumes the connection: the
/// stream owns its transport and is single-use. `next_line` returns decoded
/// body lines; `Ok(None)` is a clean end. `cancel` (or a cloned
/// `CancelHandle`) shuts the socket down from another thread and unblocks a
/// pending read promptly, which then fails with an error — a cancelled stream
/// is never mistaken for a clean end.
pub struct HttpLines {
    stream: TcpStream,
    cancel: CancelHandle,
    decoder: BodyDecoder,
    splitter: LineSplitter,
    /// Sticky error: once the stream failed, every call returns this.
    failed: Option<String>,
}

impl HttpLines {
    /// The next decoded body line, or `None` at a clean end of stream.
    pub fn next_line(&mut self) -> Result<Option<String>, String> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(self.fail("stream cancelled"));
            }
            if let Some(e) = &self.failed {
                return Err(e.clone());
            }
            if let Some(line) = self.splitter.next_line() {
                return Ok(Some(line));
            }
            if self.decoder.is_done() {
                return self.splitter.finish().map_err(|e| self.fail(e));
            }
            if self.decode_available()? {
                continue;
            }
            self.read_more()?;
        }
    }

    /// Cancels the stream from any thread; a pending `next_line` unblocks
    /// promptly with an error.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A cloneable handle for cancellation from another thread, independent
    /// of this stream's lock.
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// Records a sticky error and returns it.
    fn fail(&mut self, message: impl Into<String>) -> String {
        let message = message.into();
        if self.failed.is_none() {
            self.failed = Some(message.clone());
        }
        message
    }

    /// Moves every decodable buffered byte into the line splitter.
    fn decode_available(&mut self) -> Result<bool, String> {
        let mut out = Vec::new();
        let progress = self.decoder.pump(&mut out).map_err(|e| self.fail(e))?;
        if !out.is_empty() {
            self.splitter.feed(&out).map_err(|e| self.fail(e))?;
        }
        Ok(progress)
    }

    /// One read from the socket. New bytes are the only place the retained
    /// memory grows, so the 32 MiB cap is enforced here.
    fn read_more(&mut self) -> Result<(), String> {
        let mut chunk = [0u8; 16 * 1024];
        match self.stream.read(&mut chunk) {
            Ok(0) => {
                if self.cancel.is_cancelled() {
                    return Err(self.fail("stream cancelled"));
                }
                self.decoder.on_eof().map_err(|e| self.fail(e))
            }
            Ok(n) => {
                if self.decoder.raw_len() + self.splitter.held() + n > MAX_RESPONSE {
                    return Err(self.fail(format!("reply larger than {MAX_RESPONSE} bytes")));
                }
                self.decoder.feed(&chunk[..n]);
                Ok(())
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Ok(()),
            Err(e) => {
                if self.cancel.is_cancelled() {
                    Err(self.fail("stream cancelled"))
                } else {
                    Err(self.fail(format!("read: {e}")))
                }
            }
        }
    }
}

impl Conn {
    /// Sends a POST with a JSON body and returns an owned incremental line
    /// stream over the reply, consuming the connection.
    ///
    /// The request is the same shape as `post_json`. The reply headers are
    /// read here, under the connection's read timeout, so a dead endpoint and
    /// an HTTP error status (>= 400, with a bounded drain of its body for the
    /// message) fail as `Err` from this call rather than mid-stream. After a
    /// successful header phase the read timeout is cleared: a model may take
    /// arbitrarily long between two tokens, and the stream's lifetime is
    /// bounded by `cancel`, not by a per-read timer.
    pub fn post_json_lines(self, path: &str, body: &str) -> Result<HttpLines, String> {
        if self.dead {
            return Err("connection was discarded; connect again".into());
        }
        if !self.buf.is_empty() {
            return Err("connection holds unread bytes; stream on a fresh connection".into());
        }
        let Conn {
            mut stream,
            host,
            port,
            auth,
            ..
        } = self;
        let auth_line = match &auth {
            Some(k) => format!("Authorization: Bearer {k}\r\n"),
            None => String::new(),
        };
        let req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {len}\r\n\
             Accept: application/json\r\n\
             {auth_line}\
             Connection: keep-alive\r\n\
             \r\n\
             {body}",
            len = body.len(),
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("send: {e}"))?;
        stream.flush().map_err(|e| format!("send: {e}"))?;

        // Header phase, under the connection's read timeout.
        let mut raw = ByteBuf::new();
        let mut chunk = [0u8; 16 * 1024];
        let head_end = loop {
            if let Some(pos) = find_headers_end(raw.unconsumed()) {
                break pos;
            }
            if raw.unconsumed_len() > MAX_RESPONSE {
                return Err(format!("reply headers larger than {MAX_RESPONSE} bytes"));
            }
            match stream.read(&mut chunk) {
                Ok(0) => {
                    return Err("connection closed before the reply headers were complete".into());
                }
                Ok(n) => raw.append(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e)
                    if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
                {
                    return Err("timeout while reading the reply headers".into());
                }
                Err(e) => return Err(format!("read: {e}")),
            }
        };
        let head = String::from_utf8_lossy(&raw.unconsumed()[..head_end]).to_string();
        let status = status_code(&head);
        let framing = BodyDecoder::detect(&head)?;
        raw.consume(head_end + 4);

        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_stream = Arc::new(
            stream
                .try_clone()
                .map_err(|e| format!("cannot clone the stream socket: {e}"))?,
        );
        let cancel = CancelHandle::Socket {
            stream: cancel_stream,
            cancelled,
        };

        let mut decoder = BodyDecoder::new(framing);
        let leftover = raw.unconsumed().to_vec();
        decoder.feed(&leftover);

        if status >= 400 {
            // Drain the error body (bounded) so the caller gets the provider's
            // message, then fail. Truncation and protocol errors fail closed.
            let mut body_bytes: Vec<u8> = Vec::new();
            loop {
                let mut out = Vec::new();
                decoder.pump(&mut out)?;
                body_bytes.extend_from_slice(&out);
                if body_bytes.len() + decoder.raw_len() > MAX_RESPONSE {
                    return Err(format!("error reply larger than {MAX_RESPONSE} bytes"));
                }
                if decoder.is_done() {
                    break;
                }
                match stream.read(&mut chunk) {
                    Ok(0) => decoder.on_eof()?,
                    Ok(n) => {
                        if body_bytes.len() + decoder.raw_len() + n > MAX_RESPONSE {
                            return Err(format!(
                                "error reply larger than {MAX_RESPONSE} bytes"
                            ));
                        }
                        decoder.feed(&chunk[..n]);
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(format!("read: {e}")),
                }
            }
            let text = String::from_utf8_lossy(&body_bytes);
            let short: String = text.chars().take(300).collect();
            return Err(format!("HTTP {status}: {short}"));
        }

        // Streaming phase: reads block until data, EOF, or cancellation.
        stream
            .set_read_timeout(None)
            .map_err(|e| format!("read timeout: {e}"))?;
        Ok(HttpLines {
            stream,
            cancel,
            decoder,
            splitter: LineSplitter::new(),
            failed: None,
        })
    }
}

/// Position of the first `\r\n\r\n`, that is the end of the header lines.
pub fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Status code from the status line.
pub fn status_code(head: &str) -> u16 {
    head.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// Value of a header line, ignoring case.
pub fn header_value(head: &str, name: &str) -> Option<String> {
    let want = name.to_ascii_lowercase();
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().to_ascii_lowercase() == want {
            Some(v.trim().to_string())
        } else {
            None
        }
    })
}

/// A reply that could not be returned, and whether the connection may be reused.
///
/// `reusable` is true only when the complete body of an HTTP error reply was
/// consumed: the stream is still in sync. Every protocol, transport or
/// truncated-read error leaves it false — a half-read stream is never reused.
struct ReplyError {
    message: String,
    reusable: bool,
}

impl ReplyError {
    fn fatal(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reusable: false,
        }
    }
}

/// Decodes `Transfer-Encoding: chunked`.
///
/// `None` as long as the terminating zero chunk is missing. Returns the decoded
/// body and the number of bytes used.
pub fn decode_chunked(body: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    loop {
        // Length line up to CRLF
        let line_end = body[pos..].windows(2).position(|w| w == b"\r\n")? + pos;
        let line = std::str::from_utf8(&body[pos..line_end]).ok()?;
        let size_hex = line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        pos = line_end + 2;

        if size == 0 {
            // Terminator: optional trailer headers, then an empty line.
            // Those bytes belong to the chunk frame. Whoever leaves them
            // standing shifts the next reply on the same connection by exactly
            // two bytes — and then reads nonsense.
            loop {
                let end = body[pos..].windows(2).position(|w| w == b"\r\n")? + pos;
                let empty = end == pos;
                pos = end + 2;
                if empty {
                    return Some((out, pos));
                }
            }
        }

        // `size` comes from the network. Without checked_add, 16 hex digits
        // wrap the sum in release, the check goes wrong and the slice access
        // panics.
        let end = pos.checked_add(size).and_then(|v| v.checked_add(2))?;
        if end > body.len() {
            return None;
        }
        out.extend_from_slice(&body[pos..pos + size]);
        pos = end; // chunk data plus CRLF
    }
}

// ------------------------------------------------ streaming over curl (HTTPS)

/// Where the curl line stream is in parsing the response.
enum CurlPhase {
    /// Reading response header lines (`-D -` dumps them to stdout before the
    /// body); the status line starts a block, an empty line ends it.
    HeaderLines,
    /// Delivering body lines.
    Body,
    /// Status >= 400: collecting the error body until EOF, then failing.
    ErrorBody { status: u16, collected: String },
    /// Clean end of stream reached.
    Done,
}

/// An owned, incremental line stream over one HTTPS response, through curl.
///
/// curl does the TLS and the HTTP framing; this type turns its stdout into
/// lines. The response headers are dumped to stdout (`-D -`) ahead of the body
/// and stripped here, which yields the HTTP status without a second channel;
/// a status >= 400 fails the stream with the drained error body. The request
/// headers ride in a 0600 temp file (`-H @file`) and the body on stdin, so no
/// secret appears in argv. A reader thread moves stdout bytes into a channel,
/// which is what makes a read timeout during the header phase and a prompt
/// unblock on `cancel` (kill the child, the pipe closes) possible.
pub struct CurlLines {
    /// Chunks of curl's stdout, sent by the reader thread. `Err` carries a
    /// read error; a disconnected channel means stdout reached EOF.
    rx: mpsc::Receiver<Result<Vec<u8>, String>>,
    splitter: LineSplitter,
    phase: CurlPhase,
    status: u16,
    cancel: CancelHandle,
    /// Shared with the cancel handle; reaped here at EOF and in `Drop`.
    child: Arc<Mutex<Child>>,
    /// Request headers; deleted on drop, after curl has read them.
    _header_file: HeaderFile,
    /// curl's stderr, redirected to a file so a full pipe can never stall the
    /// child; read when curl fails.
    stderr_file: TempFile,
    /// stdout reached EOF.
    eof: bool,
    /// Sticky error.
    failed: Option<String>,
}

impl CurlLines {
    /// The next line of the response body, or `None` at a clean end.
    pub fn next_line(&mut self) -> Result<Option<String>, String> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(self.fail("stream cancelled"));
            }
            if let Some(e) = &self.failed {
                return Err(e.clone());
            }
            while let Some(line) = self.splitter.next_line() {
                if let Some(text) = self.route_line(line)? {
                    return Ok(Some(text));
                }
            }
            if let Some(e) = &self.failed {
                return Err(e.clone());
            }
            if matches!(self.phase, CurlPhase::Done) {
                return self.splitter.finish().map_err(|e| self.fail(e));
            }
            if self.eof {
                self.on_eof()?;
                continue;
            }
            match self.rx.recv() {
                Ok(Ok(bytes)) => self.feed_bytes(&bytes)?,
                Ok(Err(e)) => return Err(self.fail(e)),
                Err(_) => self.eof = true,
            }
        }
    }

    /// Cancels the stream from any thread: kills curl, which closes the pipe
    /// a pending `next_line` waits on.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A cloneable handle for cancellation from another thread.
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    fn fail(&mut self, message: impl Into<String>) -> String {
        let message = message.into();
        if self.failed.is_none() {
            self.failed = Some(message.clone());
        }
        message
    }

    fn feed_bytes(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.splitter.held() + bytes.len() > MAX_RESPONSE {
            return Err(self.fail(format!("reply larger than {MAX_RESPONSE} bytes")));
        }
        self.splitter.feed(bytes).map_err(|e| self.fail(e))
    }

    /// Routes one line by phase. Returns the line when it is body text to
    /// deliver. A line starting with `HTTP/` is a status line in any phase —
    /// that is also how a second header block (a proxy CONNECT) is stripped;
    /// neither SSE nor NDJSON body lines can start that way.
    fn route_line(&mut self, line: String) -> Result<Option<String>, String> {
        if line.starts_with("HTTP/") {
            let status = status_code(&line);
            if status == 0 {
                return Err(self.fail(format!("unparseable status line: {line:?}")));
            }
            self.status = status;
            self.phase = CurlPhase::HeaderLines;
            return Ok(None);
        }
        match &mut self.phase {
            CurlPhase::HeaderLines => {
                if line.is_empty() {
                    if self.status >= 400 {
                        self.phase = CurlPhase::ErrorBody {
                            status: self.status,
                            collected: String::new(),
                        };
                    } else if self.status == 0 {
                        return Err(self.fail("header block without a status line"));
                    } else {
                        self.phase = CurlPhase::Body;
                    }
                }
                Ok(None)
            }
            CurlPhase::Body => Ok(Some(line)),
            CurlPhase::ErrorBody { collected, .. } => {
                // Bounded collection: the cap on retained bytes applies, and
                // the message only needs the beginning of the error.
                if collected.len() < 8 * 1024 {
                    collected.push_str(&line);
                    collected.push('\n');
                }
                Ok(None)
            }
            CurlPhase::Done => Ok(None),
        }
    }

    /// Reads response headers until the first header block is complete, so
    /// `stream_chat` fails on HTTP errors and unreachable endpoints instead of
    /// returning a stream that errors on first read. In the error-status case
    /// the error body is drained until curl exits, then the status and body
    /// are returned as the error.
    fn pump_headers(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            while let Some(line) = self.splitter.next_line() {
                self.route_line(line)?;
                match self.phase {
                    CurlPhase::Body => return Ok(()),
                    CurlPhase::ErrorBody { .. } => {}
                    _ => {}
                }
            }
            if self.eof {
                return self.on_eof();
            }
            let now = Instant::now();
            if now >= deadline {
                self.cancel.cancel();
                return Err(self.fail("timeout waiting for the response headers"));
            }
            match self.rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(Ok(bytes)) => self.feed_bytes(&bytes)?,
                Ok(Err(e)) => return Err(self.fail(e)),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.cancel.cancel();
                    return Err(self.fail("timeout waiting for the response headers"));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => self.eof = true,
            }
        }
    }

    /// stdout reached EOF: reap curl and turn its exit into the stream's end.
    ///
    /// A non-zero exit is always an error (DNS, TLS, reset mid-stream) and
    /// carries curl's stderr message. A clean exit ends the body, or fails
    /// with the collected error body when the status was >= 400.
    fn on_eof(&mut self) -> Result<(), String> {
        let exit = {
            let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
            child.wait()
        };
        let stderr = std::fs::read_to_string(self.stderr_file.path())
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect::<String>();
        match exit {
            Ok(status) if status.success() => {
                // Route anything still queued, so the error message below
                // sees every complete line.
                while let Some(line) = self.splitter.next_line() {
                    self.route_line(line)?;
                }
                if matches!(self.phase, CurlPhase::ErrorBody { .. }) {
                    let (code, mut text) = match &self.phase {
                        CurlPhase::ErrorBody { status, collected } => {
                            (*status, collected.clone())
                        }
                        _ => unreachable!(),
                    };
                    // A final line without a newline never became a queued
                    // line; it still belongs to the error message.
                    if let Ok(Some(tail)) = self.splitter.finish() {
                        text.push_str(&tail);
                        text.push('\n');
                    }
                    let short: String = text.trim().chars().take(300).collect();
                    return Err(self.fail(format!("HTTP {code}: {short}")));
                }
                if matches!(self.phase, CurlPhase::Body) {
                    self.phase = CurlPhase::Done;
                    return Ok(());
                }
                if matches!(self.phase, CurlPhase::Done) {
                    return Ok(());
                }
                Err(self.fail("curl finished without a complete response header block"))
            }
            Ok(status) => {
                let msg = if stderr.trim().is_empty() {
                    format!("curl exited {status}")
                } else {
                    format!("curl exited {status}: {}", stderr.trim())
                };
                Err(self.fail(msg))
            }
            Err(e) => Err(self.fail(format!("curl wait: {e}"))),
        }
    }
}

impl Drop for CurlLines {
    fn drop(&mut self) {
        // Kill (idempotent) and reap so no zombie and no reader thread is
        // left blocked on a pipe whose process still lives.
        self.cancel.cancel();
        if let Ok(mut child) = self.child.lock() {
            let _ = child.wait();
        }
    }
}

/// POSTs a JSON body to an HTTPS URL through curl and returns an owned
/// incremental line stream over the reply.
///
/// `timeout` bounds the connect and the wait for the response headers; the
/// stream itself has no total timer — its lifetime is bounded by `cancel`,
/// the same model as the plain-HTTP `HttpLines`.
pub fn https_post_lines(
    url: &str,
    body: &str,
    headers: &[(String, String)],
    timeout: Duration,
) -> Result<CurlLines, String> {
    curl_lines(url, body, headers, timeout, true)
}

/// The worker behind `https_post_lines`. `require_https` is false only for
/// tests, which run curl against a local plain-HTTP mock; the public path
/// always requires HTTPS.
fn curl_lines(
    url: &str,
    body: &str,
    headers: &[(String, String)],
    timeout: Duration,
    require_https: bool,
) -> Result<CurlLines, String> {
    if !Path::new(CURL).exists() {
        return Err("curl is not available at /usr/bin/curl".into());
    }
    if require_https && !url.starts_with("https://") {
        return Err(format!("https_post_lines needs an https:// URL, got {url:?}"));
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("curl_lines needs an http(s):// URL, got {url:?}"));
    }
    let header_file = HeaderFile::create(&json_headers(headers))?;
    let stderr_file = TempFile::create("curl-stderr")?;
    let stderr_target = std::fs::OpenOptions::new()
        .write(true)
        .open(stderr_file.path())
        .map_err(|e| format!("cannot open the curl stderr file: {e}"))?;
    // `-N` disables curl's output buffering so bytes arrive incrementally;
    // `-D -` dumps the response headers to stdout ahead of the body, where
    // `CurlLines` strips them and reads the status. No `--max-time`: the
    // stream's lifetime is bounded by cancel, not by a total timer.
    let mut cmd = curl_command(
        url,
        &header_file,
        &[
            "--connect-timeout".to_string(),
            timeout.as_secs_f64().ceil().to_string(),
            "-N".to_string(),
            "-D".to_string(),
            "-".to_string(),
        ],
    );
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(stderr_target));
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("curl did not start: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // The body goes through stdin, not argv.
        let _ = stdin.write_all(body.as_bytes());
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "curl started without a stdout pipe".to_string())?;
    let child = Arc::new(Mutex::new(child));
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel = CancelHandle::Process {
        child: Arc::clone(&child),
        cancelled,
    };

    // Reader thread: stdout bytes into the channel. When the channel's
    // receiver is dropped the send fails and the thread exits; when curl is
    // killed the pipe closes and the thread ends, disconnecting the channel.
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
    std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut buf = [0u8; 16 * 1024];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = tx.send(Err(format!("read from curl: {e}")));
                    break;
                }
            }
        }
    });

    let mut lines = CurlLines {
        rx,
        splitter: LineSplitter::new(),
        phase: CurlPhase::HeaderLines,
        status: 0,
        cancel,
        child,
        _header_file: header_file,
        stderr_file,
        eof: false,
        failed: None,
    };
    lines.pump_headers(timeout)?;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_of_headers_is_found() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(find_headers_end(raw), Some(34));
    }

    #[test]
    fn incomplete_headers_yield_none() {
        assert_eq!(find_headers_end(b"HTTP/1.1 200 OK\r\nContent"), None);
    }

    #[test]
    fn status_code_is_read() {
        assert_eq!(status_code("HTTP/1.1 200 OK\r\n"), 200);
        assert_eq!(status_code("HTTP/1.0 503 Service Unavailable\r\n"), 503);
        assert_eq!(status_code("nonsense"), 0);
    }

    #[test]
    fn header_is_case_insensitive() {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nContent-Type: application/json\r\n";
        assert_eq!(header_value(head, "content-length").as_deref(), Some("42"));
        assert_eq!(header_value(head, "Content-Length").as_deref(), Some("42"));
        assert_eq!(
            header_value(head, "content-type").as_deref(),
            Some("application/json")
        );
        assert_eq!(header_value(head, "missing"), None);
    }

    #[test]
    fn chunked_is_decoded() {
        // "Hello" in two chunks
        let raw = b"5\r\nHello\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("complete");
        assert_eq!(body, b"Hello");
    }

    #[test]
    fn incomplete_chunk_yields_none() {
        let raw = b"5\r\nHel";
        assert!(decode_chunked(raw).is_none());
    }

    #[test]
    fn chunked_without_terminator_yields_none() {
        let raw = b"5\r\nHello\r\n";
        assert!(decode_chunked(raw).is_none());
    }

    #[test]
    fn chunked_with_uppercase_hex() {
        let raw = b"A\r\n0123456789\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("complete");
        assert_eq!(body, b"0123456789");
    }

    #[test]
    fn chunked_with_extension() {
        let raw = b"5;ext=1\r\nHello\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("complete");
        assert_eq!(body, b"Hello");
    }

    #[test]
    fn chunk_overflow_yields_none_instead_of_panic() {
        // 16 hex digits are usize::MAX on 64 bit. Without checked_add,
        // pos + size + 2 wraps in release, the length check goes wrong and
        // the slice access panics.
        assert!(decode_chunked(b"ffffffffffffffff\r\nAAAAAAAAAAAA").is_none());
        assert!(decode_chunked(b"fffffffffffffff0\r\nAAAAAAAAAAAA").is_none());
    }

    // ---------------------------------------------------- against a real socket

    fn drain_request(s: &mut std::net::TcpStream) -> bool {
        use std::io::Read as _;
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let Some(head_end) = find_headers_end(&buf) else {
                match s.read(&mut chunk) {
                    Ok(0) | Err(_) => return false,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        continue;
                    }
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let len = head
                .lines()
                .skip(1)
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            if buf.len() >= head_end + 4 + len {
                return true;
            }
            match s.read(&mut chunk) {
                Ok(0) | Err(_) => return false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    fn schluckauf_server(antwort: &'static [u8], offen_halten: bool) -> u16 {
        use std::io::Write as _;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                // Drain the request so closing sends a clean FIN, not an RST.
                let _ = drain_request(&mut s);
                let _ = s.write_all(antwort);
                let _ = s.flush();
                if offen_halten {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                } else {
                    let _ = s.shutdown(std::net::Shutdown::Write);
                }
            }
        });
        port
    }

    #[test]
    fn timeout_in_the_body_is_an_error_and_not_a_half_success() {
        // Header lines promise 100 bytes, 10 are delivered, then silence.
        // That used to count as a complete reply.
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"a\":",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(300)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(
            r.is_err(),
            "a half-finished body must not be a success: {r:?}"
        );
    }

    #[test]
    fn after_an_error_the_connection_is_not_reused() {
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"a\":",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(300)).expect("connected");
        assert!(c.post_json("/x", "{}").is_err());
        assert!(c.is_dead());

        let second = c.post_json("/x", "{}");
        assert!(second.is_err());
        assert!(
            second.unwrap_err().contains("discarded"),
            "the second request must fail on the dead connection, not read the reply rest as a header line"
        );
    }

    #[test]
    fn a_whole_reply_is_read() {
        let port = schluckauf_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", true);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        assert_eq!(c.post_json("/x", "{}").unwrap(), "{}");
    }

    #[test]
    fn an_error_status_is_an_error_and_not_a_success() {
        let port = schluckauf_server(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 5\r\n\r\nbroken",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(r.is_err());
        assert!(
            r.unwrap_err().contains("500"),
            "the status must get through"
        );
    }

    #[test]
    fn empty_chunked_body() {
        let (body, _) = decode_chunked(b"0\r\n\r\n").expect("complete");
        assert!(body.is_empty());
    }

    // ------------------------------------------------- scripted keep-alive server

    /// One listening socket that answers `replies` in order on a single
    /// connection, reading each request (head + declared body) before replying.
    fn scripted_server(replies: Vec<&'static [u8]>) -> u16 {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            for reply in replies {
                loop {
                    let Some(head_end) = find_headers_end(&buf) else {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                continue;
                            }
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let len = head
                        .lines()
                        .skip(1)
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                v.trim().parse::<usize>().ok()
                            } else {
                                None
                            }
                        })
                        .unwrap_or(0);
                    let need = head_end + 4 + len;
                    if buf.len() < need {
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                continue;
                            }
                        }
                    }
                    buf.drain(..need);
                    break;
                }
                if s.write_all(reply).is_err() {
                    return;
                }
                let _ = s.flush();
            }
            std::thread::sleep(Duration::from_millis(500));
        });
        port
    }

    #[test]
    fn a_declared_length_cut_short_by_eof_is_an_error_not_a_reply() {
        // The audit's reproduction: a 500 announces 20 bytes, sends 5, closes.
        let port = schluckauf_server(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 20\r\n\r\nshort",
            false,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(
            r.is_err(),
            "a body cut short by EOF must not be a success: {r:?}"
        );
        assert!(c.is_dead(), "a half-read stream is never reused");
    }

    #[test]
    fn a_200_body_cut_short_by_eof_is_an_error() {
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"a\":",
            false,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(r.is_err(), "declared Content-Length needs all bytes: {r:?}");
        assert!(c.is_dead());
    }

    #[test]
    fn a_connection_closed_before_the_headers_finish_is_an_error() {
        let port = schluckauf_server(b"HTTP/1.1 200 OK\r\nContent", false);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        assert!(c.post_json("/x", "{}").is_err());
        assert!(c.is_dead());
    }

    #[test]
    fn a_chunked_body_cut_short_by_eof_is_an_error() {
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nHel",
            false,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        assert!(c.post_json("/x", "{}").is_err());
        assert!(c.is_dead());
    }

    #[test]
    fn an_http_error_with_a_complete_body_leaves_the_connection_reusable() {
        let port = scripted_server(vec![
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 5\r\n\r\nbroken",
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
        ]);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("500"));
        assert!(
            !c.is_dead(),
            "the complete error body was consumed; the connection is in sync"
        );
        assert_eq!(
            c.post_json("/x", "{}")
                .expect("second request on the same connection"),
            "{}"
        );
    }

    #[test]
    fn a_close_delimited_reply_at_eof_is_read_but_not_reused() {
        let port = schluckauf_server(b"HTTP/1.1 200 OK\r\n\r\n{\"a\":1}", false);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        assert_eq!(
            c.post_json("/x", "{}").expect("complete at EOF"),
            "{\"a\":1}"
        );
        assert!(c.is_dead(), "a closed connection is not reused");
    }

    #[test]
    fn an_http_error_without_content_length_at_eof_is_an_error() {
        let port = schluckauf_server(b"HTTP/1.1 503 Service Unavailable\r\n\r\nbusy", false);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("connected");
        let r = c.post_json("/x", "{}");
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("503"));
    }

    // ---------------------------------------------------- https via curl

    #[test]
    fn https_post_refuses_a_non_https_url() {
        let r = https_post(
            "http://127.0.0.1:8080/v1/chat/completions",
            "{}",
            &[],
            Duration::from_secs(2),
        );
        assert!(r.is_err());
        assert!(
            r.unwrap_err().contains("https"),
            "a plain-http URL must be refused by the https transport"
        );
    }

    #[test]
    fn https_post_status_refuses_a_non_https_url() {
        let r = https_post_status("http://example.com/x", "{}", &[], Duration::from_secs(2));
        assert!(r.is_err());
    }

    #[test]
    fn https_post_refuses_header_values_with_control_characters() {
        // Header injection: a value with CR/LF could smuggle a second header
        // past curl. The check fires before any process is spawned.
        let headers = vec![
            ("Authorization".to_string(), "Bearer sk-test\r\nX-Evil: 1".to_string()),
        ];
        let r = https_post("https://api.openai.com/v1/chat/completions", "{}", &headers, Duration::from_secs(2));
        assert!(r.is_err());
        assert!(
            r.unwrap_err().contains("control"),
            "control characters in a header value must be refused"
        );
    }

    #[test]
    fn https_post_status_refuses_header_values_with_control_characters() {
        let headers = vec![
            ("x-api-key".to_string(), "sk-ant\u{0}test".to_string()),
        ];
        let r = https_post_status("https://api.anthropic.com/v1/messages", "{}", &headers, Duration::from_secs(2));
        assert!(r.is_err());
    }
}

#[cfg(test)]
mod stream_tests {
    //! Tests for the streaming line transports: fragmentation, split UTF-8,
    //! split lines, all three framings, truncation, the size cap,
    //! cancellation, the header-file security fix, and the curl transport
    //! against a local mock. No cloud calls, no real keys.
    use super::*;
    use std::net::TcpListener;

    /// Reads one request (head + declared body) so the server's close is a
    /// clean FIN, not an RST.
    fn drain_request(s: &mut TcpStream) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let Some(head_end) = find_headers_end(&buf) else {
                match s.read(&mut chunk) {
                    Ok(0) | Err(_) => return false,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        continue;
                    }
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            let len = header_values(&head, "content-length")
                .first()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            if buf.len() >= head_end + 4 + len {
                return true;
            }
            match s.read(&mut chunk) {
                Ok(0) | Err(_) => return false,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    /// A raw mock that answers one connection with `response` written in
    /// fragments (small pauses between them, so reads fragment too). `hold`
    /// keeps the connection open afterwards, for cancellation tests.
    fn fragment_server(response: &[u8], frag: usize, hold: bool) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        let response = response.to_vec();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let _ = drain_request(&mut s);
            for piece in response.chunks(frag.max(1)) {
                if s.write_all(piece).is_err() {
                    return;
                }
                let _ = s.flush();
                std::thread::sleep(Duration::from_millis(3));
            }
            if hold {
                std::thread::sleep(Duration::from_secs(10));
            }
        });
        port
    }

    fn connect_lines(port: u16) -> HttpLines {
        let conn = Conn::connect("127.0.0.1", port, Duration::from_secs(5)).expect("connect");
        conn.post_json_lines("/x", "{}").expect("stream opens")
    }

    fn collect(lines: &mut HttpLines) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        loop {
            match lines.next_line()? {
                Some(line) => out.push(line),
                None => return Ok(out),
            }
        }
    }

    // ---------------------------------------------------- LineSplitter units

    #[test]
    fn splitter_preserves_split_lines_and_split_utf8() {
        let mut sp = LineSplitter::new();
        // "Schließen\n" with the two bytes of ß in different feeds, and the
        // newline in a third.
        sp.feed(b"Schlie").expect("feed");
        sp.feed(&[0xC3]).expect("feed");
        assert_eq!(sp.next_line(), None, "no line before the newline");
        sp.feed(&[0x9F, b'e', b'n', b'\n']).expect("feed");
        assert_eq!(sp.next_line().as_deref(), Some("Schließen"));
        assert_eq!(sp.next_line(), None);
    }

    #[test]
    fn splitter_strips_cr_and_rejects_invalid_utf8() {
        let mut sp = LineSplitter::new();
        sp.feed(b"a\r\nb\n").expect("feed");
        assert_eq!(sp.next_line().as_deref(), Some("a"));
        assert_eq!(sp.next_line().as_deref(), Some("b"));

        let mut bad = LineSplitter::new();
        // A complete line (newline present) that is not UTF-8 is corruption.
        assert!(bad.feed(&[0xFF, b'\n']).is_err());
    }

    #[test]
    fn splitter_finish_returns_the_final_line_and_rejects_cut_utf8() {
        let mut sp = LineSplitter::new();
        sp.feed(b"tail").expect("feed");
        assert_eq!(sp.finish().expect("finish").as_deref(), Some("tail"));
        assert_eq!(sp.finish().expect("finish again"), None);

        let mut cut = LineSplitter::new();
        cut.feed(&[0xC3]).expect("feed"); // lead byte, never completed
        assert!(cut.finish().is_err(), "a stream cut mid-character fails");
    }

    // ---------------------------------------------------- chunked decoder

    #[test]
    fn chunked_decoder_handles_fragmentation_extensions_and_trailers() {
        let mut out = Vec::new();
        // Fragmented size line, extension, fragmented data, trailers.
        let (consumed, done) = pump_chunked(b"5;ext=1\r\nHel", &mut out).expect("pump");
        assert_eq!((consumed, done), (0, false));
        assert!(out.is_empty());

        let (consumed, done) = pump_chunked(b"5;ext=1\r\nHello\r\n0\r\nX-T: 1\r\n\r\n", &mut out)
            .expect("pump");
        assert!(done);
        assert_eq!(consumed, b"5;ext=1\r\nHello\r\n0\r\nX-T: 1\r\n\r\n".len());
        assert_eq!(out, b"Hello");
    }

    #[test]
    fn chunked_decoder_fails_closed_on_corruption() {
        let mut out = Vec::new();
        assert!(pump_chunked(b"zz\r\nHello\r\n", &mut out).is_err(), "bad hex size");
        assert!(
            pump_chunked(b"5\r\nHelloXX", &mut out).is_err(),
            "missing CRLF after chunk data"
        );
        assert!(
            pump_chunked(b"ffffffffffffffff\r\nAA", &mut out).is_err(),
            "overflowing size"
        );
    }

    #[test]
    fn framing_detection_fails_closed() {
        assert!(matches!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n").unwrap(),
            Framing::Chunked
        ));
        assert!(matches!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\nContent-Length: 5\r\n").unwrap(),
            Framing::ContentLength { remaining: 5, total: 5 }
        ));
        assert!(matches!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\n").unwrap(),
            Framing::UntilEof
        ));
        assert!(
            BodyDecoder::detect(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 5\r\n"
            )
            .is_err(),
            "both framings at once is a smuggling signal"
        );
        assert!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 6\r\n")
                .is_err(),
            "conflicting lengths"
        );
        assert!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\nContent-Length: abc\r\n").is_err(),
            "unparseable length"
        );
        assert!(
            BodyDecoder::detect("HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n").is_err(),
            "a coding this client cannot decode"
        );
    }

    // ---------------------------------------------------- HttpLines over sockets

    #[test]
    fn http_lines_reads_fragmented_chunked_body() {
        let body = b"one\ntwo\nthree\n";
        let mut framed = format!("{:x}\r\n", body.len()).into_bytes();
        framed.extend_from_slice(body);
        framed.extend_from_slice(b"\r\n0\r\n\r\n");
        let mut response = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        response.extend_from_slice(&framed);
        // Fragment size 3 cuts chunk headers, data, and CRLFs mid-unit.
        let port = fragment_server(&response, 3, false);
        let mut lines = connect_lines(port);
        assert_eq!(collect(&mut lines).expect("lines"), vec!["one", "two", "three"]);
    }

    #[test]
    fn http_lines_reads_content_length_and_eof_delimited_bodies() {
        let port = fragment_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\na\nb\nc\n",
            2,
            false,
        );
        let mut lines = connect_lines(port);
        assert_eq!(collect(&mut lines).expect("lines"), vec!["a", "b", "c"]);

        // No length field: the close delimits the body; the final line has
        // no newline and is still delivered.
        let port = fragment_server(b"HTTP/1.1 200 OK\r\n\r\nx\ny", 3, false);
        let mut lines = connect_lines(port);
        assert_eq!(collect(&mut lines).expect("lines"), vec!["x", "y"]);
    }

    #[test]
    fn http_lines_preserves_utf8_split_across_reads() {
        // "Schließen\n" is 11 bytes; fragment size 5 puts a write boundary
        // between the two bytes of ß, so they can land in different reads.
        // The line must still decode whole.
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n".to_vec();
        response.extend_from_slice("Schließen\n".as_bytes());
        let port = fragment_server(&response, 5, false);
        let mut lines = connect_lines(port);
        assert_eq!(collect(&mut lines).expect("lines"), vec!["Schließen"]);
    }

    #[test]
    fn http_lines_fails_closed_on_truncation() {
        // Content-Length announces 100, delivers 5, closes.
        let port = fragment_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort",
            4,
            false,
        );
        let mut lines = connect_lines(port);
        let err = collect(&mut lines).unwrap_err();
        assert!(err.contains("100"), "{err}");

        // Chunked stream closes without its terminating chunk.
        let port = fragment_server(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nHello\r\n",
            4,
            false,
        );
        let mut lines = connect_lines(port);
        let err = collect(&mut lines).unwrap_err();
        assert!(err.contains("chunked"), "{err}");
    }

    #[test]
    fn http_lines_enforces_the_size_cap() {
        // One giant line (no newline) grows the retained buffer past 32 MiB.
        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let _ = drain_request(&mut s);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                MAX_RESPONSE + 1
            );
            if s.write_all(head.as_bytes()).is_err() {
                return;
            }
            let chunk = vec![b'x'; 256 * 1024];
            for _ in 0..(MAX_RESPONSE / chunk.len() + 2) {
                if s.write_all(&chunk).is_err() {
                    return;
                }
            }
        });
        let mut lines = connect_lines(port);
        let err = collect(&mut lines).unwrap_err();
        assert!(err.contains("larger than"), "{err}");
    }

    #[test]
    fn http_lines_cancel_unblocks_a_pending_read_promptly() {
        // Complete headers, then a partial line and silence, connection held.
        let port = fragment_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial",
            64,
            true,
        );
        let mut lines = connect_lines(port);
        let cancel = lines.cancel_handle();
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            let _ = tx.send(lines.next_line());
        });
        std::thread::sleep(Duration::from_millis(150));
        cancel.cancel();
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the pending read unblocks");
        let elapsed = started.elapsed();
        let err = result.expect_err("a cancelled read is an error, not a clean end");
        assert!(err.contains("cancelled"), "{err}");
        assert!(
            elapsed < Duration::from_secs(3),
            "cancel must be prompt, took {elapsed:?}"
        );
    }

    #[test]
    fn post_json_lines_surfaces_http_errors_and_header_timeouts() {
        // HTTP error status: the body is drained for the message.
        let port = fragment_server(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 13\r\n\r\nno such model",
            64,
            false,
        );
        let conn = Conn::connect("127.0.0.1", port, Duration::from_secs(5)).expect("connect");
        let err = conn
            .post_json_lines("/x", "{}")
            .err()
            .expect("the stream must fail");
        assert!(err.contains("404"), "{err}");
        assert!(err.contains("no such model"), "{err}");

        // Headers never arrive: the connect timeout bounds the wait.
        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut s, _)) = listener.accept() else {
                return;
            };
            let _ = drain_request(&mut s);
            std::thread::sleep(Duration::from_secs(10));
        });
        let conn = Conn::connect("127.0.0.1", port, Duration::from_millis(300)).expect("connect");
        let err = conn
            .post_json_lines("/x", "{}")
            .err()
            .expect("the stream must fail");
        assert!(err.contains("timeout"), "{err}");
    }

    // ---------------------------------------------------- header file security

    #[test]
    fn header_file_is_0600_create_new_and_deleted_on_drop() {
        let headers = vec![
        ("Authorization".to_string(), "Bearer sk-dummy".to_string()),
        ];
        let path = {
            let file = HeaderFile::create(&headers).expect("header file");
            let path = file.file.path().to_path_buf();
            let content = std::fs::read_to_string(&path).expect("readable");
            assert_eq!(content, "Authorization: Bearer sk-dummy\n");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "header file must be 0600");
            }
            path
        }; // dropped here
        assert!(!path.exists(), "the header file is deleted on drop");
    }

    #[test]
    fn header_file_rejects_injection() {
        let crlf = vec![(
            "Authorization".to_string(),
            "Bearer x\r\nX-Evil: 1".to_string(),
        )];
        assert!(HeaderFile::create(&crlf).is_err());
        let control = vec![("x-api-key".to_string(), "sk\u{0}test".to_string())];
        assert!(HeaderFile::create(&control).is_err());
        let bad_name = vec![("Bad:Name".to_string(), "v".to_string())];
        assert!(HeaderFile::create(&bad_name).is_err());
        let space_name = vec![("Bad Name".to_string(), "v".to_string())];
        assert!(HeaderFile::create(&space_name).is_err());
    }

    #[test]
    fn curl_argv_carries_only_the_header_file_path() {
        let headers = vec![(
            "Authorization".to_string(),
            "Bearer sk-dummy-secret".to_string(),
        )];
        let file = HeaderFile::create(&headers).expect("header file");
        let cmd = curl_command(
            "https://example.com/v1/x",
            &file,
            &["--max-time".to_string(), "5".to_string()],
        );
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        let joined = args.join(" ");
        assert!(
            !joined.contains("sk-dummy-secret"),
            "no header value may appear in argv: {joined}"
        );
        assert!(
            !joined.contains("Authorization"),
            "no header name may appear in argv either: {joined}"
        );
        let expect = format!("@{}", file.file.path().display());
        assert!(
            args.iter().any(|a| a == &expect),
            "the @path form must be present: {args:?}"
        );
        assert_eq!(args.last().map(String::as_str), Some("https://example.com/v1/x"));
    }

    // ---------------------------------------------------- CurlLines over a local mock

    /// Requests captured by the mock, as (head, body) pairs.
    type CapturedRequests = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

    /// A local HTTP mock for the curl transport: records each request (head
    /// and body) and answers with the handler's status line, raw header
    /// block, and body fragments.
    fn curl_mock(
        handler: impl Fn(&str, &[u8]) -> (u16, String, Vec<Vec<u8>>, bool) + Send + Sync + 'static,
    ) -> (u16, CapturedRequests) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = listener.local_addr().unwrap().port();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured2 = Arc::clone(&captured);
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let handler = Arc::clone(&handler);
                let captured = Arc::clone(&captured2);
                std::thread::spawn(move || {
                    let mut buf: Vec<u8> = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let (head_end, len) = loop {
                        if let Some(he) = find_headers_end(&buf) {
                            let head = String::from_utf8_lossy(&buf[..he]).to_string();
                            let len = header_values(&head, "content-length")
                                .first()
                                .and_then(|v| v.parse::<usize>().ok())
                                .unwrap_or(0);
                            if buf.len() >= he + 4 + len {
                                break (he, len);
                            }
                        }
                        match s.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let body = buf[head_end + 4..head_end + 4 + len].to_vec();
                    captured
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((head.clone(), body.clone()));
                    let (status, head_block, fragments, hold) = handler(&head, &body);
                    let head_bytes = format!("HTTP/1.1 {status} X\r\n{head_block}");
                    if s.write_all(head_bytes.as_bytes()).is_err() {
                        return;
                    }
                    for f in &fragments {
                        if s.write_all(f).is_err() {
                            return;
                        }
                        let _ = s.flush();
                        std::thread::sleep(Duration::from_millis(3));
                    }
                    if hold {
                        std::thread::sleep(Duration::from_secs(10));
                    }
                });
            }
        });
        (port, captured)
    }

    #[test]
    fn curl_lines_streams_body_and_strips_response_headers() {
        let body = "data: one\n\ndata: two\n\n";
        let (port, captured) = curl_mock(move |_head, _body| {
            (
                200,
                format!(
                    "Content-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                ),
                body.as_bytes().chunks(5).map(|c| c.to_vec()).collect(),
                false,
            )
        });
        let headers = vec![("x-dummy".to_string(), "dummy-value".to_string())];
        let mut lines = curl_lines(
            &format!("http://127.0.0.1:{port}/v1/x"),
            "{\"hello\":\"stdin\"}",
            &headers,
            Duration::from_secs(10),
            false,
        )
        .expect("curl stream opens");
        assert_eq!(lines.next_line().expect("line").as_deref(), Some("data: one"));
        assert_eq!(lines.next_line().expect("line").as_deref(), Some(""));
        assert_eq!(lines.next_line().expect("line").as_deref(), Some("data: two"));
        assert_eq!(lines.next_line().expect("line").as_deref(), Some(""));
        assert_eq!(lines.next_line().expect("end"), None);

        // The dummy header arrived via the header file, and the body via
        // stdin — neither was in argv.
        let reqs = captured.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].0.contains("x-dummy: dummy-value"),
            "header file must reach the server: {}",
            reqs[0].0
        );
        assert_eq!(reqs[0].1, b"{\"hello\":\"stdin\"}");
    }

    #[test]
    fn curl_lines_fails_on_http_error_status() {
        let body = "{\"error\":\"bad key\"}";
        let (port, _captured) = curl_mock(move |_head, _body| {
            (
                401,
                format!(
                    "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                ),
                vec![body.as_bytes().to_vec()],
                false,
            )
        });
        let err = curl_lines(
            &format!("http://127.0.0.1:{port}/v1/x"),
            "{}",
            &[],
            Duration::from_secs(10),
            false,
        )
        .err()
        .expect("a 401 must fail the stream");
        assert!(err.contains("401"), "{err}");
        assert!(err.contains("bad key"), "{err}");
    }

    #[test]
    fn curl_lines_cancel_unblocks_a_pending_read_promptly() {
        // A content-length response that never completes: one event, then
        // silence while the connection stays open.
        let (port, _captured) = curl_mock(|_head, _body| {
            (
                200,
                "Content-Type: text/event-stream\r\nContent-Length: 1000\r\n\r\n".to_string(),
                vec![b"data: one\n".to_vec()],
                true,
            )
        });
        let mut lines = curl_lines(
            &format!("http://127.0.0.1:{port}/v1/x"),
            "{}",
            &[],
            Duration::from_secs(10),
            false,
        )
        .expect("curl stream opens");
        assert_eq!(lines.next_line().expect("line").as_deref(), Some("data: one"));
        let cancel = lines.cancel_handle();
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        std::thread::spawn(move || {
            let _ = tx.send(lines.next_line());
        });
        std::thread::sleep(Duration::from_millis(150));
        cancel.cancel();
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the pending read unblocks");
        let err = result.expect_err("a cancelled read is an error");
        assert!(err.contains("cancelled"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3), "prompt cancel");
    }

    #[test]
    fn https_post_lines_refuses_plain_http() {
        let r = https_post_lines(
            "http://127.0.0.1:1/x",
            "{}",
            &[],
            Duration::from_secs(2),
        );
        assert!(r.is_err());
        assert!(
            r.err().expect("plain http must be refused").contains("https"),
            "plain http must be refused"
        );
    }
}
