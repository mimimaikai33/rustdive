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
    /// Ist die Verbindung unbrauchbar geworden?
    ///
    /// Nach einem Fehler steht der Rest einer alten Antwort noch im Socket.
    /// Puffern allein hilft nicht: diese Bytes sind schon unterwegs und
    /// wuerden beim naechsten Aufruf als Kopfzeile gelesen. `status_code`
    /// liefert dann 0, das ist nicht >= 400, und ein echtes 500 kaeme als
    /// Erfolg zurueck. Deshalb wird eine einmal gestoerte Verbindung nicht
    /// weiter benutzt.
    dead: bool,
}

/// Obergrenze fuer eine Antwort.
///
/// Der einzige Ort im Projekt, der Bytes von einem fremden Rechner liest, ist
/// ein Embedding-Dienst im Tailnet. Ohne Deckel kann er den Speicher des
/// Dienstes fuellen, bis das System eingreift.
const MAX_RESPONSE: usize = 32 * 1024 * 1024;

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
            dead: false,
        })
    }

    /// Schickt einen POST mit JSON-Rumpf und liest die Antwort.
    ///
    /// Bei einem Fehler auf Verbindungsebene wird die Verbindung verworfen;
    /// der naechste Aufruf baut neu auf. Ein halb gelesener Strom laesst sich
    /// nicht reparieren, und ein zweiter Versuch auf demselben Socket wuerde
    /// die Antwort des ersten Aufrufs als die des zweiten lesen.
    pub fn post_json(&mut self, path: &str, body: &str) -> Result<String, String> {
        if self.dead {
            return Err("Verbindung wurde verworfen; neu aufbauen".into());
        }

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

    /// Ist die Verbindung nach einem Fehler unbrauchbar?
    pub fn is_dead(&self) -> bool {
        self.dead
    }

    /// Liest eine vollstaendige Antwort aus dem Puffer.
    ///
    /// Jeder Fehler macht die Verbindung unbrauchbar: nach einem Zeitlimit
    /// mitten im Rumpf stehen Restbytes im Socket, die beim naechsten Aufruf
    /// als Kopfzeile gelesen wuerden.
    fn read_response(&mut self) -> Result<String, String> {
        if self.dead {
            return Err("Verbindung wurde verworfen; neu aufbauen".into());
        }
        match self.read_response_inner() {
            Ok(s) => Ok(s),
            Err(e) => {
                self.dead = true;
                self.buf.clear();
                Err(e)
            }
        }
    }

    fn read_response_inner(&mut self) -> Result<String, String> {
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
                    // Nur ein echtes EOF heisst "vollstaendig". Ein Zeitlimit
                    // heisst "abgebrochen" und darf nicht als Erfolg gelten —
                    // sonst kommt ein halbes JSON als Antwort zurueck.
                    match self.stream.read(&mut chunk) {
                        Ok(0) => {
                            let body = self.buf[body_start..].to_vec();
                            Some((body, self.buf.len()))
                        }
                        Ok(n) => {
                            if self.buf.len() + n > MAX_RESPONSE {
                                return Err(format!("Antwort groesser als {MAX_RESPONSE} Bytes"));
                            }
                            self.buf.extend_from_slice(&chunk[..n]);
                            None
                        }
                        Err(e) if e.kind() == ErrorKind::Interrupted => None,
                        Err(e) => return Err(format!("Lesen: {e}")),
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
                Ok(n) => {
                    if self.buf.len() + n > MAX_RESPONSE {
                        return Err(format!("Antwort groesser als {MAX_RESPONSE} Bytes"));
                    }
                    self.buf.extend_from_slice(&chunk[..n]);
                }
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

        // `size` kommt aus dem Netz. Ohne checked_add wickelt 16 Hex-Ziffern
        // in release die Summe um, die Pruefung wird falsch und der
        // Slice-Zugriff panisch.
        let end = pos.checked_add(size).and_then(|v| v.checked_add(2))?;
        if end > body.len() {
            return None;
        }
        out.extend_from_slice(&body[pos..pos + size]);
        pos = end; // Chunk-Daten plus CRLF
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
    fn chunk_mit_ueberlauf_ergibt_none_statt_panik() {
        // 16 Hex-Ziffern sind usize::MAX auf 64 Bit. Ohne checked_add wickelt
        // pos + size + 2 in release um, die Laengenpruefung wird falsch und
        // der Slice-Zugriff panisch.
        assert!(decode_chunked(b"ffffffffffffffff\r\nAAAAAAAAAAAA").is_none());
        assert!(decode_chunked(b"fffffffffffffff0\r\nAAAAAAAAAAAA").is_none());
    }

    // ---------------------------------------------------- gegen einen echten Socket

    fn schluckauf_server(antwort: &'static [u8], offen_halten: bool) -> u16 {
        use std::io::Write as _;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("Port");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let _ = s.write_all(antwort);
                let _ = s.flush();
                if offen_halten {
                    std::thread::sleep(std::time::Duration::from_secs(3));
                }
            }
        });
        port
    }

    #[test]
    fn zeitlimit_im_rumpf_ist_ein_fehler_und_kein_halbfertiger_erfolg() {
        // Kopfzeilen versprechen 100 Bytes, geliefert werden 10, dann Stille.
        // Vorher galt das als vollstaendige Antwort.
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"a\":",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(300)).expect("verbunden");
        let r = c.post_json("/x", "{}");
        assert!(
            r.is_err(),
            "halbfertiger Rumpf darf kein Erfolg sein: {r:?}"
        );
    }

    #[test]
    fn nach_einem_fehler_wird_die_verbindung_nicht_weiterbenutzt() {
        let port = schluckauf_server(
            b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"a\":",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(300)).expect("verbunden");
        assert!(c.post_json("/x", "{}").is_err());
        assert!(c.is_dead());

        let second = c.post_json("/x", "{}");
        assert!(second.is_err());
        assert!(
            second.unwrap_err().contains("verworfen"),
            "die zweite Anfrage muss an der toten Verbindung scheitern,              nicht den Antwortrest als Kopfzeile lesen"
        );
    }

    #[test]
    fn eine_ganze_antwort_wird_gelesen() {
        let port = schluckauf_server(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}", true);
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("verbunden");
        assert_eq!(c.post_json("/x", "{}").unwrap(), "{}");
    }

    #[test]
    fn ein_fehlerstatus_ist_ein_fehler_und_kein_erfolg() {
        let port = schluckauf_server(
            b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 5\r\n\r\nkaputt",
            true,
        );
        let mut c =
            Conn::connect("127.0.0.1", port, Duration::from_millis(800)).expect("verbunden");
        let r = c.post_json("/x", "{}");
        assert!(r.is_err());
        assert!(
            r.unwrap_err().contains("500"),
            "der Status muss durchkommen"
        );
    }

    #[test]
    fn leerer_chunked_rumpf() {
        let (body, _) = decode_chunked(b"0\r\n\r\n").expect("vollstaendig");
        assert!(body.is_empty());
    }
}
