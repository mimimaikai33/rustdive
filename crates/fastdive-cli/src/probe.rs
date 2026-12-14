//! Systemabfragen fuer `doctor`.
//!
//! Bewusst ohne Fremd-Crates: `df`, `sysctl`, `codesign` sind auf jedem Mac da,
//! und der HTTP-Client ist ein Dutzend Zeilen. Ein Diagnosebefehl soll nicht
//! zwei Minuten kompilieren, nur um zu sagen, ob Ollama laeuft.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// stdout eines Kommandos, getrimmt. `None` bei Fehler oder leerer Ausgabe.
pub fn cmd(prog: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(prog).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

pub fn macos_version() -> Option<String> {
    cmd("sw_vers", &["-productVersion"])
}

pub fn cpu_brand() -> Option<String> {
    cmd("sysctl", &["-n", "machdep.cpu.brand_string"])
}

pub fn disk_free_gb(mount: &str) -> Option<f64> {
    let out = cmd("df", &["-k", mount])?;
    let fields: Vec<&str> = out.lines().nth(1)?.split_whitespace().collect();
    let avail_kb: f64 = fields.get(3)?.parse().ok()?;
    Some(avail_kb / 1024.0 / 1024.0)
}

// ---------------------------------------------------------------- lokale Inferenz

pub struct Model {
    pub name: String,
    pub size_bytes: u64,
}

pub struct Ollama {
    pub version: Option<String>,
    pub models: Vec<Model>,
}

/// Fragt einen lokalen Ollama-Dienst. Reines HTTP/1.0 ueber Loopback, damit
/// weder Chunked-Encoding noch eine TLS-Schicht ins Spiel kommt.
pub fn http_get(port: u16, path: &str) -> Result<String, String> {
    let addr = ("127.0.0.1", port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or_else(|| "keine Adresse".to_string())?;

    let timeout = Duration::from_millis(600);
    let mut sock = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(timeout)).ok();
    sock.set_write_timeout(Some(timeout)).ok();

    let req = format!(
        "GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAccept: application/json\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).map_err(|e| e.to_string())?;

    let mut buf = Vec::new();
    sock.read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);

    match text.find("\r\n\r\n") {
        Some(i) => Ok(text[i + 4..].to_string()),
        None => Err("keine HTTP-Antwort".to_string()),
    }
}

fn json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = body.find(&needle)? + needle.len();
    let rest = &body[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn json_models(body: &str) -> Vec<Model> {
    let mut out = Vec::new();
    let mut cursor = 0usize;

    while let Some(i) = body[cursor..].find("\"name\":\"") {
        let name_start = cursor + i + 8;
        let Some(len) = body[name_start..].find('"') else {
            break;
        };
        let name = body[name_start..name_start + len].to_string();
        let after_name = name_start + len;

        // Die Groesse steht im selben Objekt hinter dem Namen.
        let size = body[after_name..]
            .find("\"size\":")
            .map(|j| {
                let v = &body[after_name + j + 7..];
                let digits: String = v.chars().take_while(|c| c.is_ascii_digit()).collect();
                digits.parse::<u64>().unwrap_or(0)
            })
            .unwrap_or(0);

        out.push(Model {
            name,
            size_bytes: size,
        });
        cursor = after_name;
    }

    out
}

pub fn ollama() -> Result<Ollama, String> {
    let version_body = http_get(11434, "/api/version")?;
    let tags_body = http_get(11434, "/api/tags")?;
    Ok(Ollama {
        version: json_string(&version_body, "version"),
        models: json_models(&tags_body),
    })
}

// ---------------------------------------------------------------- Signatur

#[derive(Default)]
pub struct Signature {
    pub authority: Option<String>,
    pub requirement: Option<String>,
    pub adhoc: bool,
}

/// Liest Signatur und Designated Requirement des laufenden Binaries.
///
/// Das DR ist die eigentlich interessante Zeile: verweist es auf ein
/// Zertifikat, ueberlebt der TCC-Grant einen Rebuild. Steht dort `cdhash`,
/// muss der Nutzer die Berechtigung nach jedem Build neu erteilen.
pub fn signature(exe: &Path) -> Signature {
    let mut sig = Signature::default();

    if let Ok(out) = Command::new("codesign")
        .args(["-dv", "--verbose=2"])
        .arg(exe)
        .output()
    {
        let text = String::from_utf8_lossy(&out.stderr).to_string();
        for line in text.lines() {
            // `codesign -dv` listet die ganze Kette: Developer ID Application,
            // Developer ID CA, Apple Root CA. Die erste ist die unsere.
            if sig.authority.is_none()
                && let Some(v) = line.strip_prefix("Authority=")
            {
                sig.authority = Some(v.trim().to_string());
            }
            if line.trim() == "Signature=adhoc" {
                sig.adhoc = true;
            }
        }
    }

    // `--requirements -` schreibt nach stdout, der Rest nach stderr.
    if let Ok(out) = Command::new("codesign")
        .args(["-d", "--requirements", "-"])
        .arg(exe)
        .output()
    {
        let mut text = String::from_utf8_lossy(&out.stdout).to_string();
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("designated => ") {
                sig.requirement = Some(v.trim().to_string());
            }
        }
    }

    sig
}

/// Oeffnet die richtige Systemeinstellungs-Seite. `None` wenn das Pane unbekannt ist.
pub fn open_privacy_pane(pane: &str) -> bool {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    Command::new("open")
        .arg(url)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}
