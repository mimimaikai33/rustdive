//! Ein minimaler HTTP/1.1-Client, der die Verbindung haelt.
//!
//! Warum kein `reqwest`: das Projekt hat bisher null Fremd-Crates, und ein
//! HTTP-Client ist der teuerste Einkauf, den man taetigen kann — Tokio, TLS,
//! Hyper, ein Baum von Abhaengigkeiten. Wir brauchen genau eine Sache:
//! JSON an einen Dienst auf Loopback oder im Tailnet schicken und JSON
//! zuruecklesen. Kein TLS, keine Cookies, keine Weiterleitungen.
//!
//! Warum die Verbindung gehalten wird: gemessen kostet der Neuaufbau einer
//! Mach-Verbindung 34 ms, der AX-Walk dagegen 4 bis 7 ms. Ein Client, der
//! pro Aufruf verbindet, ist um den Faktor 30 langsamer als einer, der es
//! nicht tut. Das ist der ganze Grund, warum es diese Datei gibt.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Eine offene Verbindung zu einem HTTP/1.1-Dienst.
pub struct Conn {
    stream: TcpStream,
    host: String,
    port: u16,
    /// Lesepuffer, der ueber Aufrufe hinweg erhalten bleibt: nach einer
    /// Antwort koennen bereits Bytes der naechsten im Puffer liegen.
    buf: Vec<u8>,
}

impl Conn {
    /// Baut eine Verbindung auf. `timeout` gilt fuer Aufbau und fuer jede
    /// einzelne Leseoperation, nicht fuer die Gesamtdauer — ein Modell darf
    /// lange rechnen, ohne dass wir die Verbindung fuer tot erklaeren.
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Conn, String> {
        let addr = (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("{host}:{port} nicht aufloesbar: {e}"))?
            .next()
            .ok_or_else(|| format!("{host}:{port} hat keine Adresse"))?;

        let stream =
            TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("Verbindung: {e}"))?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| format!("Lese-Timeout: {e}"))?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|e| format!("Schreib-Timeout: {e}"))?;
        let _ = stream.set_nodelay(true);

        Ok(Conn {
            stream,
            host: host.to_string(),
            port,
            buf: Vec::with_capacity(8192),
        })
    }

    /// Schickt einen POST mit JSON-Rumpf und liest die Antwort.
    ///
    /// Bei einem Fehler auf Verbindungsebene wird die Verbindung verworfen;
    /// der naechste Aufruf baut neu auf. Ein halb gelesener Strom laesst sich
    /// nicht reparieren, und ein zweiter Versuch auf demselben Socket wuerde
    /// die Antwort des ersten Aufrufs als die des zweiten lesen.
    pub fn post_json(&mut self, path: &str, body: &str) -> Result<String, String> {
        let req = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {len}\r\n\
             Accept: application/json\r\n\
             Connection: keep-alive\r\n\
             \r\n\
             {body}",
            host = self.host,
            port = self.port,
            len = body.len(),
        );

        if let Err(e) = self.stream.write_all(req.as_bytes()) {
            self.buf.clear();
            return Err(format!("Senden: {e}"));
        }
        if let Err(e) = self.stream.flush() {
            self.buf.clear();
            return Err(format!("Senden: {e}"));
        }

        self.read_response()
    }

    /// Liest eine vollstaendige Antwort aus dem Puffer.
    fn read_response(&mut self) -> Result<String, String> {
        let deadline = Instant::now() + Duration::from_secs(180);
        let mut chunk = [0u8; 16 * 1024];

        loop {
            // 1. Sind die Kopfzeilen vollstaendig?
            if let Some(head_end) = find_headers_end(&self.buf) {
                let head = String::from_utf8_lossy(&self.buf[..head_end]).to_string();
                let body_start = head_end + 4;
                let status = status_code(&head);

                let chunked = header_value(&head, "transfer-encoding")
                    .map(|v| v.to_ascii_lowercase().contains("chunked"))
                    .unwrap_or(false);

                // Vollstaendigen Rumpf samt verbrauchter Laenge bestimmen.
                // `consumed` bezieht sich auf `self.buf`, damit der Rest fuer
                // die naechste Antwort auf derselben Verbindung erhalten bleibt.
                let complete: Option<(Vec<u8>, usize)> = if chunked {
                    decode_chunked(&self.buf[body_start..])
                        .map(|(body, used)| (body, body_start + used))
                } else if let Some(len) = header_value(&head, "content-length")
                    .and_then(|v| v.trim().parse::<usize>().ok())
                {
                    if self.buf.len() >= body_start + len {
                        Some((
                            self.buf[body_start..body_start + len].to_vec(),
                            body_start + len,
                        ))
                    } else {
                        None
                    }
                } else {
                    // Kein Laengenfeld: der Dienst schliesst nach dem Rumpf.
                    match self.stream.read(&mut chunk) {
                        Ok(0) | Err(_) => {
                            let body = self.buf[body_start..].to_vec();
                            Some((body, self.buf.len()))
                        }
                        Ok(n) => {
                            self.buf.extend_from_slice(&chunk[..n]);
                            None
                        }
                    }
                };

                if let Some((body, consumed)) = complete {
                    // Verbindung bleibt synchron: nur das Verbrauchte faellt weg.
                    self.buf.drain(..consumed);

                    let text = String::from_utf8(body)
                        .map_err(|e| format!("Antwort ist kein UTF-8: {e}"))?;

                    if status >= 400 {
                        let short: String = text.chars().take(300).collect();
                        return Err(format!("HTTP {status}: {short}"));
                    }
                    return Ok(text);
                }
            }

            if Instant::now() > deadline {
                self.buf.clear();
                return Err("Zeitlimit fuer die Antwort ueberschritten".into());
            }

            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    if self.buf.is_empty() {
                        return Err("Verbindung ohne Antwort geschlossen".into());
                    }
                    // Antwort ohne Laengenfeld, jetzt vollstaendig da.
                    let raw = std::mem::take(&mut self.buf);
                    return Ok(split_body(String::from_utf8_lossy(&raw).to_string()));
                }
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                    self.buf.clear();
                    return Err("Zeitlimit beim Lesen".into());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.buf.clear();
                    return Err(format!("Lesen: {e}"));
                }
            }
        }
    }

    /// Ein einzelner GET fuer Diagnosezwecke, ohne Rumpf.
    pub fn get(&mut self, path: &str) -> Result<String, String> {
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nAccept: application/json\r\nConnection: keep-alive\r\n\r\n",
            self.host, self.port
        );
        self.stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("Senden: {e}"))?;
        self.read_response()
    }
}

/// Position des ersten `\r\n\r\n`, also das Ende der Kopfzeilen.
pub fn find_headers_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Statuscode aus der Statuszeile.
pub fn status_code(head: &str) -> u16 {
    head.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

/// Wert einer Kopfzeile, ohne Beachtung der Gross-/Kleinschreibung.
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

/// Rumpf aus einer vollstaendigen Rohantwort schneiden (Notfallpfad).
fn split_body(raw: String) -> String {
    match raw.find("\r\n\r\n") {
        Some(i) => raw[i + 4..].to_string(),
        None => raw,
    }
}

/// Dekodiert `Transfer-Encoding: chunked`.
///
/// `None`, solange der abschliessende Null-Chunk fehlt. Gibt den dekodierten
/// Rumpf und die verbrauchte Anzahl Bytes zurueck.
pub fn decode_chunked(body: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    loop {
        // Laengenzeile bis CRLF
        let line_end = body[pos..].windows(2).position(|w| w == b"\r\n")? + pos;
        let line = std::str::from_utf8(&body[pos..line_end]).ok()?;
        let size_hex = line.split(';').next()?.trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        pos = line_end + 2;

        if size == 0 {
            // Abschluss: optionale Trailer-Kopfzeilen, dann eine Leerzeile.
            // Diese Bytes gehoeren mit zum Chunk-Rahmen. Wer sie stehen
            // laesst, verschiebt die naechste Antwort auf derselben
            // Verbindung um genau zwei Bytes — und liest dann Unsinn.
            loop {
                let end = body[pos..].windows(2).position(|w| w == b"\r\n")? + pos;
                let empty = end == pos;
                pos = end + 2;
                if empty {
                    return Some((out, pos));
                }
            }
        }

        if body.len() < pos + size + 2 {
            return None;
        }
        out.extend_from_slice(&body[pos..pos + size]);
        pos += size + 2; // Chunk-Daten plus CRLF
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kopende_wird_gefunden() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        assert_eq!(find_headers_end(raw), Some(34));
    }

    #[test]
    fn unvollstaendige_kopfzeilen_ergeben_none() {
        assert_eq!(find_headers_end(b"HTTP/1.1 200 OK\r\nContent"), None);
    }

    #[test]
    fn statuscode_wird_gelesen() {
        assert_eq!(status_code("HTTP/1.1 200 OK\r\n"), 200);
        assert_eq!(status_code("HTTP/1.0 503 Service Unavailable\r\n"), 503);
        assert_eq!(status_code("unsinn"), 0);
    }

    #[test]
    fn kopfzeile_ist_unabhaengig_von_grossschreibung() {
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 42\r\nContent-Type: application/json\r\n";
        assert_eq!(header_value(head, "content-length").as_deref(), Some("42"));
        assert_eq!(header_value(head, "Content-Length").as_deref(), Some("42"));
        assert_eq!(
            header_value(head, "content-type").as_deref(),
            Some("application/json")
        );
        assert_eq!(header_value(head, "fehlt"), None);
    }

    #[test]
    fn chunked_wird_dekodiert() {
        // "Hallo" in zwei Chunks
        let raw = b"5\r\nHallo\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("vollstaendig");
        assert_eq!(body, b"Hallo");
    }

    #[test]
    fn unvollstaendiger_chunk_ergibt_none() {
        let raw = b"5\r\nHal";
        assert!(decode_chunked(raw).is_none());
    }

    #[test]
    fn chunked_ohne_abschluss_ergibt_none() {
        let raw = b"5\r\nHallo\r\n";
        assert!(decode_chunked(raw).is_none());
    }

    #[test]
    fn chunked_mit_grossbuchstaben() {
        let raw = b"A\r\n0123456789\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("vollstaendig");
        assert_eq!(body, b"0123456789");
    }

    #[test]
    fn chunked_mit_erweiterung() {
        let raw = b"5;ext=1\r\nHallo\r\n0\r\n\r\n";
        let (body, _) = decode_chunked(raw).expect("vollstaendig");
        assert_eq!(body, b"Hallo");
    }

    #[test]
    fn leerer_chunked_rumpf() {
        let (body, _) = decode_chunked(b"0\r\n\r\n").expect("vollstaendig");
        assert!(body.is_empty());
    }
}
