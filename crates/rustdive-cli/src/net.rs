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

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// The `curl` binary every macOS ships. Cloud providers speak HTTPS, and this
/// workspace has no TLS stack — adding one would mean a tree of foreign crates
/// the project refuses. `curl` is the one TLS-capable HTTP client that is
/// always present, the same way `/usr/bin/fm` is always the path to Apple's
/// on-device model. Local and tailnet endpoints keep using `Conn`, which is
/// faster (keep-alive, no process spawn); only `https://` URLs go through
/// `curl`.
const CURL: &str = "/usr/bin/curl";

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
    let mut cmd = std::process::Command::new(CURL);
    cmd.args([
        "-sS",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json",
        "--max-time",
        &timeout.as_secs_f64().ceil().to_string(),
        "--data-binary",
        "@-",
    ]);
    for (name, value) in headers {
        // Header injection: a value with CR/LF could smuggle a second header.
        // Keys come from the Keychain and are validated on store, but the
        // check belongs here too — this is the last line before the wire.
        if value.chars().any(|c| c.is_control()) {
            return Err(format!("header {name} contains control characters"));
        }
        cmd.arg("-H").arg(format!("{name}: {value}"));
    }
    cmd.arg(url);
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
    let mut cmd = std::process::Command::new(CURL);
    cmd.args([
        "-sS",
        "-X",
        "POST",
        "-H",
        "Content-Type: application/json",
        "-H",
        "Accept: application/json",
        "--max-time",
        &timeout.as_secs_f64().ceil().to_string(),
        "--data-binary",
        "@-",
        "-w",
        "\n%{http_code}",
    ]);
    for (name, value) in headers {
        if value.chars().any(|c| c.is_control()) {
            return Err(format!("header {name} contains control characters"));
        }
        cmd.arg("-H").arg(format!("{name}: {value}"));
    }
    cmd.arg(url);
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
