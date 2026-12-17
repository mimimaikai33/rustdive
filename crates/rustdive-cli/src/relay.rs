//! The relay: a goal from anywhere, through the same gate.
//!
//! The phone on the tailnet speaks to this listener; the listener turns the
//! sentence into a goal for `run`, which passes the brake, the gate and the
//! journal like every other goal. Nothing here can press on its own: it only
//! writes a goal into the same path a typed one takes.
//!
//! One request, one goal: `POST /goal`, header `Authorization: Bearer <token>`
//! with the session token the service already writes (0600), body either the
//! plain sentence or `{"goal": "..."}`. The answer is 202 and the goal is
//! queued; the journal shows what became of it.

use std::io::{Read, Write};

/// Longest goal a relay request may carry.
pub const MAX_GOAL_CHARS: usize = 2000;

fn bearer_ok(head: &str, token: &str) -> bool {
    head.lines().any(|line| {
        let Some((name, value)) = line.split_once(':') else {
            return false;
        };
        if !name.trim().eq_ignore_ascii_case("authorization") {
            return false;
        }
        let value = value.trim();
        let Some((scheme, given)) = value.split_once(' ') else {
            return false;
        };
        scheme.eq_ignore_ascii_case("bearer") && crate::serve::constant_time_eq(given.trim(), token)
    })
}

fn goal_of(body: &str) -> String {
    let trimmed = body.trim();
    let text = if trimmed.starts_with('{') {
        serde_json::from_str::<serde_json::Value>(trimmed)
            .ok()
            .and_then(|v| v.get("goal").and_then(|g| g.as_str()).map(str::to_string))
            .unwrap_or_default()
    } else {
        trimmed.to_string()
    };
    text.chars().take(MAX_GOAL_CHARS).collect()
}

/// One HTTP request in, one status and JSON body out. Pure: no socket, so a
/// test can hand it a request as text.
pub fn handle(request: &str, token: &str) -> (u16, String) {
    let (head, body) = request.split_once("\r\n\r\n").unwrap_or((request, ""));
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("");
    let path = first.next().unwrap_or("");
    if method != "POST" {
        return (405, r#"{"ok":false,"error":"only POST /goal"}"#.to_string());
    }
    if path != "/goal" {
        return (404, r#"{"ok":false,"error":"unknown path"}"#.to_string());
    }
    if !bearer_ok(head, token) {
        return (401, r#"{"ok":false,"error":"unauthorized"}"#.to_string());
    }
    let goal = goal_of(body);
    if goal.trim().is_empty() {
        return (400, r#"{"ok":false,"error":"no goal"}"#.to_string());
    }
    (
        202,
        serde_json::json!({"ok": true, "queued": true, "goal": goal}).to_string(),
    )
}

fn respond(mut stream: std::net::TcpStream, status: u16, body: &str) {
    let reason = match status {
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let reply = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
}

/// Runs the listener until the process is told to stop. Every accepted goal
/// goes through `run` — brake, gate, journal — on its own thread, so a slow
/// plan never blocks the next sentence.
pub fn serve(bind: &str, token: &str, pid: i32) -> bool {
    let listener = match std::net::TcpListener::bind(bind) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("relay cannot listen on {bind}: {e}");
            return false;
        }
    };
    println!("relay listening on {bind} · POST /goal with the session token · pid {pid}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
        let mut buf = vec![0u8; 64 * 1024];
        let n = stream.read(&mut buf).unwrap_or(0);
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        let (status, body) = handle(&request, token);
        respond(stream, status, &body);
        if status == 202
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body)
        {
            let goal = v["goal"].as_str().unwrap_or("").to_string();
            let _ = crate::serve::journal_direct(
                rustdive_core::Kind::Decide,
                format!("relay pid={pid} goal={goal}"),
            );
            std::thread::spawn(move || {
                let _ = crate::run::run_with(pid, &goal, true, 180, false);
            });
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "s3cr3t-token";

    fn post(goal: &str) -> String {
        format!(
            "POST /goal HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: {}\r\n\r\n{goal}",
            goal.len()
        )
    }

    #[test]
    fn a_plain_goal_with_the_token_is_accepted() {
        let (status, body) = handle(&post("open the notes window"), TOKEN);
        assert_eq!(status, 202);
        assert!(body.contains("\"queued\":true"), "{body}");
        assert!(body.contains("open the notes window"), "{body}");
    }

    #[test]
    fn a_json_goal_is_unwrapped() {
        let (status, body) = handle(&post(r#"{"goal":"click Save"}"#), TOKEN);
        assert_eq!(status, 202);
        let v: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(v["goal"], "click Save");
    }

    #[test]
    fn no_wrong_or_empty_token_is_a_goal() {
        let bare = "POST /goal HTTP/1.1\r\nHost: x\r\n\r\nopen mail";
        assert_eq!(handle(bare, TOKEN).0, 401);
        let wrong = post("open mail").replace(TOKEN, "nope");
        assert_eq!(handle(&wrong, TOKEN).0, 401);
        let empty = "POST /goal HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer \r\n\r\nopen mail";
        assert_eq!(handle(empty, TOKEN).0, 401);
    }

    #[test]
    fn only_a_post_to_goal_is_a_goal() {
        let get = format!("GET / HTTP/1.1\r\nAuthorization: Bearer {TOKEN}\r\n\r\n");
        assert_eq!(handle(&get, TOKEN).0, 405);
        let other = post("open mail").replace("/goal", "/other");
        assert_eq!(handle(&other, TOKEN).0, 404);
    }

    #[test]
    fn an_empty_body_is_refused() {
        assert_eq!(handle(&post("   "), TOKEN).0, 400);
    }

    #[test]
    fn a_huge_goal_is_cut_not_stored() {
        let big = "x".repeat(9000);
        let (status, body) = handle(&post(&big), TOKEN);
        assert_eq!(status, 202);
        assert!(body.len() < 4000, "body was {} bytes", body.len());
    }
}
