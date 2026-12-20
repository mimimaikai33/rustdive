//! Mail.app through its own scripting interface, bounded.
//!
//! The screen path can only see what a window shows; this module asks Mail
//! directly for the inbox, one message, or a draft. User text travels as
//! osascript arguments (`on run argv`), never as concatenated AppleScript, so
//! a subject with quotes cannot break out of the script. Nothing here sends
//! without the caller's explicit `--confirm`/approval: `send` is a separate
//! function and the planner asks a person before calling it.

/// One row of the inbox summary.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub index: usize,
    pub subject: String,
    pub sender: String,
    pub date: String,
    pub unread: bool,
}

/// One opened message.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub subject: String,
    pub sender: String,
    pub date: String,
    pub body: String,
}

fn run_script(script: &str, args: &[String]) -> Result<String, String> {
    let out = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .args(args)
        .output()
        .map_err(|e| format!("osascript failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let low = err.to_lowercase();
        let hint = if low.contains("not authorized") || low.contains("not allowed") {
            " — allow Terminal or RustDive to control Mail in System Settings → Privacy & Security → Automation"
        } else {
            ""
        };
        return Err(if err.is_empty() {
            "Mail refused the AppleScript request".to_string()
        } else {
            format!("{}{hint}", err.chars().take(300).collect::<String>())
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

const LIST_SCRIPT: &str = r#"on run argv
  set lim to (item 1 of argv) as integer
  tell application "Mail"
    with timeout of 8 seconds
      set n to count of messages of inbox
      if n = 0 then return ""
      if n > lim then set n to lim
      set out to ""
      repeat with i from 1 to n
        set m to message i of inbox
        set subj to subject of m
        if subj is missing value then set subj to ""
        set snd to sender of m
        if snd is missing value then set snd to ""
        set dt to (date received of m) as string
        set rflag to read status of m
        set out to out & (i as string) & tab & subj & tab & snd & tab & dt & tab & (rflag as string) & linefeed
      end repeat
    end timeout
  end tell
  return out
end run"#;

const READ_SCRIPT: &str = r#"on run argv
  set q to item 1 of argv
  tell application "Mail"
    with timeout of 8 seconds
      set n to count of messages of inbox
      if n = 0 then return "EMPTY"
      set found to missing value
      if q is in "0123456789" then
        set idx to q as integer
        if idx < 1 or idx > n then return "NO_INDEX"
        set found to message idx of inbox
      else
        set cap to n
        if cap > 60 then set cap to 60
        repeat with i from 1 to cap
          set m to message i of inbox
          set subj to subject of m
          if subj is missing value then set subj to ""
          set snd to sender of m
          if snd is missing value then set snd to ""
          if subj contains q or snd contains q then
            set found to m
            exit repeat
          end if
        end repeat
      end if
      if found is missing value then return "NOT_FOUND"
      set subj to subject of found
      if subj is missing value then set subj to ""
      set snd to sender of found
      if snd is missing value then set snd to ""
      set dt to (date received of found) as string
      set bodyText to content of found
      if bodyText is missing value then set bodyText to ""
      return subj & linefeed & snd & linefeed & dt & linefeed & bodyText
    end timeout
  end tell
end run"#;

const DRAFT_SCRIPT: &str = r#"on run argv
  set addr to item 1 of argv
  set subj to item 2 of argv
  set bodyText to item 3 of argv
  tell application "Mail"
    with timeout of 10 seconds
      set msg to make new outgoing message with properties {subject:subj, content:bodyText, visible:true}
      tell msg
        make new to recipient at end of to recipients with properties {address:addr}
      end tell
      save msg
    end timeout
  end tell
  return "draft saved"
end run"#;

const SEND_SCRIPT: &str = r#"on run argv
  set addr to item 1 of argv
  set subj to item 2 of argv
  set bodyText to item 3 of argv
  tell application "Mail"
    with timeout of 15 seconds
      set msg to make new outgoing message with properties {subject:subj, content:bodyText, visible:false}
      tell msg
        make new to recipient at end of to recipients with properties {address:addr}
      end tell
      send msg
    end timeout
  end tell
  return "sent"
end run"#;

fn field(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

fn valid_address(to: &str) -> Result<&str, String> {
    let t = to.trim();
    if t.is_empty()
        || t.len() > 300
        || !t.contains('@')
        || t.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("recipient must be one plain email address".into());
    }
    Ok(t)
}

/// The one recipient representation used by policy, journals and the Mail
/// operation. Validation still rejects whitespace inside the address.
pub fn normalize_recipient(to: &str) -> Result<String, String> {
    valid_address(to).map(str::to_string)
}

/// CLI and planner spell their mail actions differently; policy identity may not.
pub fn canonical_action(action: &str) -> &str {
    match action {
        "mail_list" | "list" => "list",
        "mail_read" | "read" => "read",
        "mail_draft" | "draft" => "draft",
        "mail_send" | "send" => "send",
        other => other,
    }
}

fn checked_subject(subject: &str) -> Result<&str, String> {
    let s = subject.trim();
    if s.is_empty() || s.chars().count() > 300 || s.chars().any(|c| c.is_control()) {
        return Err("subject must be 1..300 characters without control characters".into());
    }
    Ok(s)
}

fn checked_body(body: &str) -> Result<&str, String> {
    if body.trim().is_empty() || body.chars().count() > 4096 {
        return Err("body must be 1..4096 characters".into());
    }
    Ok(body)
}

/// Parses the tab-separated list output. Kept separate so the parser is
/// testable without Mail running.
fn parse_list(raw: &str) -> Vec<Summary> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut parts = line.split('\t');
        let index = parts.next().and_then(|v| v.trim().parse::<usize>().ok());
        let subject = parts.next().unwrap_or("");
        let sender = parts.next().unwrap_or("");
        let date = parts.next().unwrap_or("");
        let unread = parts
            .next()
            .map(|v| v.trim().eq_ignore_ascii_case("false"))
            .unwrap_or(false);
        if let Some(index) = index {
            out.push(Summary {
                index,
                subject: field(subject),
                sender: field(sender),
                date: field(date),
                unread,
            });
        }
    }
    out
}

/// Up to `limit` newest messages of the inbox.
pub fn list(limit: usize) -> Result<Vec<Summary>, String> {
    let limit = limit.clamp(1, 50);
    let raw = run_script(LIST_SCRIPT, &[limit.to_string()])?;
    Ok(parse_list(&raw))
}

/// One message by 1-based inbox index or by a subject/sender term.
pub fn read(query: &str) -> Result<Message, String> {
    let q = query.trim();
    if q.is_empty() || q.chars().count() > 120 || q.chars().any(char::is_control) {
        return Err("mail read needs an inbox index or a search term (1..120 characters)".into());
    }
    let raw = run_script(READ_SCRIPT, &[q.to_string()])?;
    match raw.as_str() {
        "EMPTY" => return Err("the Mail inbox is empty".into()),
        "NO_INDEX" => return Err(format!("no inbox message at index {q}")),
        "NOT_FOUND" => return Err(format!("no inbox message matches {q:?}")),
        _ => {}
    }
    let mut lines = raw.splitn(4, '\n');
    let subject = field(lines.next().unwrap_or(""));
    let sender = field(lines.next().unwrap_or(""));
    let date = field(lines.next().unwrap_or(""));
    let mut body = lines.next().unwrap_or("").trim().to_string();
    if body.chars().count() > 8000 {
        body = body.chars().take(8000).collect();
        body.push_str("\n… (truncated)");
    }
    Ok(Message {
        subject,
        sender,
        date,
        body,
    })
}

/// Saves a draft in Mail without sending it.
pub fn draft(to: &str, subject: &str, body: &str) -> Result<String, String> {
    let addr = valid_address(to)?;
    let subj = checked_subject(subject)?;
    let body = checked_body(body)?;
    run_script(
        DRAFT_SCRIPT,
        &[addr.to_string(), subj.to_string(), body.to_string()],
    )?;
    Ok(format!("draft saved in Mail for {addr}"))
}

/// Sends a message through Mail. The caller is responsible for confirmation.
pub fn send(to: &str, subject: &str, body: &str) -> Result<String, String> {
    let addr = valid_address(to)?;
    let subj = checked_subject(subject)?;
    let body = checked_body(body)?;
    run_script(
        SEND_SCRIPT,
        &[addr.to_string(), subj.to_string(), body.to_string()],
    )?;
    Ok(format!("sent to {addr}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_output_parses_and_strips_control_characters() {
        let raw =
            "1\tHello\tAda <ada@example.com>\tToday\tfalse\n2\tReport\tBob\tYesterday\ttrue\n";
        let rows = parse_list(raw);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].index, 1);
        assert_eq!(rows[0].subject, "Hello");
        assert!(rows[0].unread);
        assert!(!rows[1].unread);
    }

    #[test]
    fn addresses_subjects_and_bodies_are_validated_before_osascript() {
        assert!(valid_address("a@b.c").is_ok());
        assert!(valid_address("a b@c").is_err());
        assert!(valid_address("no-at-sign").is_err());
        assert!(checked_subject("Hi").is_ok());
        assert!(checked_subject("Hi\nInjected").is_err());
        assert!(checked_body("text").is_ok());
        assert!(checked_body("  ").is_err());
        // The validators run before any process is spawned, so a bad input
        // returns an error even on a machine without Mail.
        assert!(draft("bad", "s", "b").is_err());
        assert!(send("a@b.c", "", "b").is_err());
    }

    #[test]
    fn recipient_and_action_identities_are_canonical_at_the_boundary() {
        assert_eq!(
            normalize_recipient("  a@example.com  ").as_deref(),
            Ok("a@example.com")
        );
        assert!(normalize_recipient(" a @example.com ").is_err());
        for (alias, canonical) in [
            ("mail_list", "list"),
            ("list", "list"),
            ("mail_read", "read"),
            ("read", "read"),
            ("mail_draft", "draft"),
            ("draft", "draft"),
            ("mail_send", "send"),
            ("send", "send"),
        ] {
            assert_eq!(canonical_action(alias), canonical);
        }
    }
}
