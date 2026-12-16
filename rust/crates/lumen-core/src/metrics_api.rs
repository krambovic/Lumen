//! Authenticated, cancellable loopback Clash API reads without ambient proxies.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::Value;

pub const MAX_DOCUMENT_BYTES: usize = 4 * 1024 * 1024;

/// Process-relative monotonic clock, the equivalent of Python `time.monotonic()`.
pub fn monotonic_seconds() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(Instant::now);
    start.elapsed().as_secs_f64()
}

#[derive(Debug, Clone)]
pub struct MetricsApiError {
    pub reason: String,
    pub status: i32,
    pub unsupported: bool,
}

impl MetricsApiError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            status: 0,
            unsupported: false,
        }
    }

    fn with_status(reason: impl Into<String>, status: u16, unsupported: bool) -> Self {
        Self {
            reason: reason.into(),
            status: i32::from(status),
            unsupported,
        }
    }
}

impl std::fmt::Display for MetricsApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for MetricsApiError {}

/// Python freezes parsed documents into `MappingProxyType` trees; serde_json
/// `Value` is immutable behind `&`, so no explicit freeze is needed here.
pub struct ClashApiClient {
    port: u16,
    secret: String,
    closed: AtomicBool,
    active: Mutex<Option<TcpStream>>,
}

impl ClashApiClient {
    pub fn new(port: u16, secret: &str) -> Self {
        Self {
            port,
            secret: secret.to_string(),
            closed: AtomicBool::new(false),
            active: Mutex::new(None),
        }
    }

    pub fn get(&self, path: &str, timeout: f64) -> Result<Value, MetricsApiError> {
        if self.secret.is_empty() {
            return Err(MetricsApiError::new("Clash API authentication unavailable"));
        }
        if self.port == 0 || !path.starts_with('/') || path.starts_with("//") {
            return Err(MetricsApiError::new("Invalid loopback API target"));
        }
        let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.05).min(3.0));
        // Check the closed flag before touching the network, exactly like the
        // Python client checks it before its first `request()` call.
        if self.closed.load(Ordering::SeqCst) {
            return Err(MetricsApiError::new("stopped"));
        }
        let addr: SocketAddr = format!("127.0.0.1:{}", self.port)
            .parse()
            .map_err(|_| MetricsApiError::new("Invalid loopback API target"))?;
        let mut stream = TcpStream::connect_timeout(&addr, to_duration(timeout))
            .map_err(|_| MetricsApiError::new("Clash API unavailable (OSError)"))?;
        stream
            .set_read_timeout(Some(to_duration(timeout)))
            .and_then(|_| stream.set_write_timeout(Some(to_duration(timeout))))
            .map_err(|_| MetricsApiError::new("Clash API unavailable (OSError)"))?;
        {
            let mut slot = self.active.lock();
            if self.closed.load(Ordering::SeqCst) {
                return Err(MetricsApiError::new("stopped"));
            }
            match stream.try_clone() {
                Ok(clone) => *slot = Some(clone),
                Err(_) => return Err(MetricsApiError::new("Clash API unavailable (OSError)")),
            }
        }
        let result = self.read_document(&mut stream, path, deadline);
        let _ = stream.shutdown(Shutdown::Both);
        {
            let mut slot = self.active.lock();
            slot.take();
        }
        result
    }

    fn read_document(
        &self,
        stream: &mut TcpStream,
        path: &str,
        deadline: Instant,
    ) -> Result<Value, MetricsApiError> {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept-Encoding: identity\r\nAuthorization: Bearer {secret}\r\nConnection: close\r\n\r\n",
            port = self.port,
            secret = self.secret,
        );
        if let Err(_) = stream.write_all(request.as_bytes()) {
            return Err(MetricsApiError::new("Clash API unavailable (OSError)"));
        }
        // HTTPConnection ignores HTTP(S)_PROXY and NO_PROXY, and never follows
        // redirects. The bearer credential cannot escape this loopback peer.
        let mut reader = BufReader::new(DeadlineReader {
            stream,
            closed: &self.closed,
            deadline,
        });
        let mut head = Vec::new();
        loop {
            let line = framed_line(&mut reader, MAX_FRAMING_BYTES - head.len())?;
            head.extend_from_slice(&line);
            if line == b"\r\n" {
                break;
            }
        }
        let (status, content_length, chunked) = parse_head(&head)?;
        if status != 200 {
            // Inspect only a bounded error prefix; do not log its contents.
            let mut prefix = Vec::new();
            if chunked {
                if let Ok(line) = framed_line(&mut reader, MAX_FRAMING_BYTES) {
                    if let Ok(length) = chunk_length(&line) {
                        let _ = (&mut reader)
                            .take(length.min(4096))
                            .read_to_end(&mut prefix);
                    }
                }
            } else {
                let _ = (&mut reader)
                    .take(content_length.unwrap_or(4096).min(4096))
                    .read_to_end(&mut prefix);
            }
            let message = String::from_utf8_lossy(&prefix).to_ascii_lowercase();
            let unsupported = ["unsupported", "not supported", "not implemented"]
                .iter()
                .any(|term| message.contains(term));
            return Err(MetricsApiError::with_status(
                format!("Clash API HTTP {status}"),
                status,
                unsupported,
            ));
        }
        let body = if chunked {
            read_chunked(&mut reader)?
        } else if let Some(length) = content_length {
            if length > MAX_DOCUMENT_BYTES as u64 {
                return Err(document_limit());
            }
            let mut body = vec![0; length as usize];
            reader.read_exact(&mut body).map_err(read_error)?;
            body
        } else {
            let mut body = Vec::new();
            reader
                .take(MAX_DOCUMENT_BYTES as u64 + 1)
                .read_to_end(&mut body)
                .map_err(read_error)?;
            if body.len() > MAX_DOCUMENT_BYTES {
                return Err(document_limit());
            }
            body
        };
        let document: Value = match serde_json::from_slice(&body) {
            Ok(value) => value,
            Err(_) => {
                return Err(MetricsApiError::new(
                    "Clash API unavailable (JSONDecodeError)",
                ));
            }
        };
        if !document.is_object() {
            return Err(MetricsApiError::new("Invalid Clash API document"));
        }
        Ok(document)
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let connection = self.active.lock().take();
        if let Some(socket) = connection {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

fn to_duration(seconds: f64) -> Duration {
    if seconds <= 0.0 {
        Duration::from_millis(1)
    } else {
        Duration::from_secs_f64(seconds)
    }
}

fn io_reason(err: &std::io::Error) -> String {
    match err.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
            "Clash API unavailable (TimeoutError)".to_string()
        }
        _ => "Clash API unavailable (OSError)".to_string(),
    }
}

fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
}

/// `(status, content_length, chunked)` parsed from the response head.
fn parse_head(buffer: &[u8]) -> Result<(u16, Option<u64>, bool), MetricsApiError> {
    let head_len = find_head_end(buffer)
        .ok_or_else(|| MetricsApiError::new("Clash API unavailable (BadStatusLine)"))?;
    let head = String::from_utf8_lossy(&buffer[..head_len]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| MetricsApiError::new("Clash API unavailable (BadStatusLine)"))?;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if name == "content-length" {
            content_length = value.parse().ok();
        } else if name == "transfer-encoding" && value.eq_ignore_ascii_case("chunked") {
            chunked = true;
        }
    }
    Ok((status, content_length, chunked))
}

const MAX_FRAMING_BYTES: usize = 64 * 1024;

struct DeadlineReader<'a> {
    stream: &'a mut TcpStream,
    closed: &'a AtomicBool,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::Error::other("stopped"));
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream
            .set_read_timeout(Some(remaining.max(Duration::from_millis(1))))?;
        self.stream.read(buf)
    }
}

fn read_error(err: io::Error) -> MetricsApiError {
    if err.kind() == io::ErrorKind::UnexpectedEof {
        MetricsApiError::new("Clash API unavailable (IncompleteRead)")
    } else {
        MetricsApiError::new(io_reason(&err))
    }
}

fn document_limit() -> MetricsApiError {
    MetricsApiError::new("Clash API document exceeds limit")
}

fn framed_line(reader: &mut impl BufRead, limit: usize) -> Result<Vec<u8>, MetricsApiError> {
    let mut line = Vec::new();
    reader
        .take(limit as u64)
        .read_until(b'\n', &mut line)
        .map_err(read_error)?;
    if !line.ends_with(b"\r\n") {
        return Err(MetricsApiError::new(
            "Invalid or incomplete Clash HTTP framing",
        ));
    }
    Ok(line)
}

fn chunk_length(line: &[u8]) -> Result<u64, MetricsApiError> {
    let size = line[..line.len() - 2]
        .split(|byte| *byte == b';')
        .next()
        .unwrap_or_default();
    if size.is_empty() || !size.iter().all(u8::is_ascii_hexdigit) {
        return Err(MetricsApiError::new("Invalid Clash HTTP chunk size"));
    }
    std::str::from_utf8(size)
        .ok()
        .and_then(|hex| u64::from_str_radix(hex, 16).ok())
        .ok_or_else(|| MetricsApiError::new("Invalid Clash HTTP chunk size"))
}

fn read_chunked(reader: &mut impl BufRead) -> Result<Vec<u8>, MetricsApiError> {
    let mut body = Vec::new();
    let mut framing = MAX_FRAMING_BYTES;
    loop {
        let line = framed_line(reader, framing)?;
        framing -= line.len();
        let size = chunk_length(&line)?;
        if size == 0 {
            loop {
                let trailer = framed_line(reader, framing)?;
                framing -= trailer.len();
                if trailer == b"\r\n" {
                    return Ok(body);
                }
            }
        }
        if size > (MAX_DOCUMENT_BYTES - body.len()) as u64 {
            return Err(document_limit());
        }
        if framing < 2 {
            return Err(MetricsApiError::new("Excessive Clash HTTP chunk framing"));
        }
        framing -= 2;
        let start = body.len();
        body.resize(start + size as usize, 0);
        reader.read_exact(&mut body[start..]).map_err(read_error)?;
        let mut ending = [0; 2];
        reader.read_exact(&mut ending).map_err(read_error)?;
        if ending != *b"\r\n" {
            return Err(MetricsApiError::new("Invalid Clash HTTP chunk ending"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(response: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut buffer);
            let _ = stream.write_all(response.as_bytes());
        });
        port
    }

    #[test]
    fn reads_authenticated_document() {
        let port = serve_once(
            "HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"delay\": 42}",
        );
        let client = ClashApiClient::new(port, "s3cret");
        let document = client.get("/proxies/x/delay", 2.0).unwrap();
        assert_eq!(document["delay"], 42);
    }

    #[test]
    fn reads_chunked_json_with_extensions_and_trailers() {
        let port = serve_once(concat!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n",
            "9;fixture=test\r\n{\"delay\":\r\n",
            "3\r\n42}\r\n",
            "0\r\nX-Fixture: complete\r\n\r\n",
        ));
        let client = ClashApiClient::new(port, "fixture");
        assert_eq!(client.get("/connections", 2.0).unwrap()["delay"], 42);
    }

    #[test]
    fn incomplete_chunked_document_does_not_count_as_a_sample() {
        let port = serve_once(concat!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            "2\r\n{}\r\n",
        ));
        let client = ClashApiClient::new(port, "fixture");
        assert!(client.get("/connections", 2.0).is_err());
    }

    #[test]
    fn enforces_payload_and_framing_bounds() {
        assert!(read_chunked(&mut &b"400001\r\n"[..]).is_err());
        assert!(read_chunked(&mut &b"2\r\n{}x\r0\r\n\r\n"[..]).is_err());
        assert!(framed_line(&mut &b"abcd\r\n"[..], 4).is_err());
    }

    #[test]
    fn flags_unsupported_transport_status() {
        let body = "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 21\r\nConnection: close\r\n\r\nunsupported transport";
        let port = serve_once(body);
        let client = ClashApiClient::new(port, "s3cret");
        let error = client.get("/x", 2.0).unwrap_err();
        assert_eq!(error.status, 504);
        assert!(error.unsupported);
        assert_eq!(error.reason, "Clash API HTTP 504");
    }

    #[test]
    fn rejects_unauthenticated_and_invalid_targets() {
        let client = ClashApiClient::new(19090, "");
        assert_eq!(
            client.get("/x", 1.0).unwrap_err().reason,
            "Clash API authentication unavailable"
        );
        let client = ClashApiClient::new(19090, "secret");
        assert_eq!(
            client.get("//x", 1.0).unwrap_err().reason,
            "Invalid loopback API target"
        );
        assert_eq!(
            client.get("x", 1.0).unwrap_err().reason,
            "Invalid loopback API target"
        );
    }

    #[test]
    fn closed_client_refuses_before_connecting() {
        let client = ClashApiClient::new(1, "secret");
        client.close();
        assert_eq!(client.get("/x", 1.0).unwrap_err().reason, "stopped");
    }
}
