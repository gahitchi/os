// SPDX-License-Identifier: GPL-3.0-only
//! The test internet's stand-in for Anthropic's service (milestone 8b,
//! step 5h; decision 192): plain HTTP on port 47080, speaking just
//! enough of the Messages API (`POST /v1/messages`, streamed or not) to
//! give Claude Code a scripted working session inside Alaya. No account,
//! no key, nothing leaves the test machine.
//!
//! The script, one step per answer, chosen by how many tool results
//! Claude Code has sent back so far:
//!
//! 1. a shell command (bash and git only: Alaya's `/bin` has no other
//!    commands) that makes `/home/work` a git folder with `notes.txt`;
//! 2. read `notes.txt`;
//! 3. edit it, "draft" to "final";
//! 4. a shell command that keeps the change in git and shows the result;
//! 5. a closing sentence ([`DONE`]), only when every tool's answer was
//!    the expected one; otherwise a sentence naming the step that went
//!    wrong, which fails check 151.
//!
//! Requests without tools (Claude Code's small side questions) get a
//! short answer. Every request is logged on this machine's error output.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

pub const PORT: u16 = 47_080;

/// Keep in sync with `user/init/src/m8p.rs` (`SESSION_SAYS`).
const DONE: &str = "Alaya session: ran a command, read, edited and committed; every step checked.";

const GIT: &str = "git -c user.name=Alaya -c user.email=test@alaya.invalid";

/// Start the service; false when its port is busy.
pub fn start() -> bool {
    let Ok(listener) = TcpListener::bind(("127.0.0.1", PORT)) else {
        eprintln!("xtask: the model stand-in could not start (port {PORT} busy)");
        return false;
    };
    thread::spawn(move || {
        for conn in listener.incoming().map_while(Result::ok) {
            thread::spawn(move || {
                if let Err(e) = serve(conn) {
                    eprintln!("xtask: model stand-in: {e}");
                }
            });
        }
    });
    true
}

/// One step of the script: a tool and its input (JSON), with what its
/// answer must contain before the next step.
struct Step {
    tool: &'static str,
    input: String,
    expect: &'static [&'static str],
}

fn script() -> Vec<Step> {
    let file = "/home/work/notes.txt";
    vec![
        Step {
            tool: "Bash",
            input: obj(&[
                (
                    "command",
                    &format!(
                        "{GIT} init -q /home/work && cd /home/work && printf 'Alaya notes: draft\\n' > notes.txt && {GIT} add notes.txt && {GIT} commit -q -m first && echo step-one-done"
                    ),
                ),
                ("description", "Make a git folder with a notes file"),
            ]),
            expect: &["step-one-done"],
        },
        Step {
            tool: "Read",
            input: obj(&[("file_path", file)]),
            expect: &["Alaya notes: draft"],
        },
        Step {
            tool: "Edit",
            input: obj(&[
                ("file_path", file),
                ("old_string", "draft"),
                ("new_string", "final"),
            ]),
            expect: &["has been updated"],
        },
        Step {
            tool: "Bash",
            input: obj(&[
                (
                    "command",
                    &format!(
                        "cd /home/work && {GIT} commit -q -a -m final && echo \"commits: $({GIT} rev-list --count HEAD)\" && echo \"$(< notes.txt)\""
                    ),
                ),
                ("description", "Keep the change in git and show it"),
            ]),
            expect: &["commits: 2", "Alaya notes: final"],
        },
    ]
}

/// A JSON string.
fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// A JSON object of strings.
fn obj(fields: &[(&str, &str)]) -> String {
    let inner: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}:{}", js(k), js(v)))
        .collect();
    format!("{{{}}}", inner.join(","))
}

/// The value of the first `"key":"..."` in `body` (no escapes needed for
/// the fields read here).
fn field<'a>(body: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":\"");
    let at = body.find(&pat)? + pat.len();
    let end = body[at..].find('"')?;
    Some(&body[at..at + end])
}

/// What to answer: a tool call, or the closing text.
enum Answer {
    Tool(usize, &'static str, String),
    Text(String),
}

fn decide(body: &str) -> Answer {
    if !body.contains("\"tools\":[{") {
        return Answer::Text("ok".into());
    }
    let steps = script();
    let done = body.matches("\"type\":\"tool_result\"").count();
    if done > 0 {
        // The newest tool result: what the step before gave back.
        let at = body.rfind("\"type\":\"tool_result\"").unwrap_or(0);
        // Up to what follows the messages (the system words or tools).
        let rest = &body[at..];
        let cut = [rest.find("\"system\":"), rest.find("\"tools\":")]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(rest.len());
        let end = (at + cut.min(6000)).min(body.len());
        let mut end_at = end;
        while !body.is_char_boundary(end_at) {
            end_at -= 1;
        }
        let back = &body[at..end_at];
        // Claude Code's own notes (with --debug), read after a wrong
        // step: first how long they are, then their last lines.
        let notes = body.find("/home/.claude/debug/").map(|i| {
            let p: String = body[i..]
                .chars()
                .take_while(|c| *c != '"' && *c != '\\')
                .collect();
            p
        });
        if body.contains("\"toolu_alaya_99\"") {
            let whole = &body[at..(at + cut).min(body.len())];
            let mut shown = 0;
            for line in whole.split("\\n").filter(|l| {
                [
                    "pin", "refus", "ERROR", "WARN", "swap", "rror", "Shell", "output",
                ]
                .iter()
                .any(|w| l.contains(w))
            }) {
                let line: String = line.chars().take(600).collect();
                eprintln!("xtask: model stand-in: its notes: {line}");
                shown += 1;
            }
            if shown == 0 {
                let s: String = whole.chars().take(1500).collect();
                eprintln!("xtask: model stand-in: its notes (all): {s}");
            }
            return Answer::Text(
                "Alaya session: a step went wrong (its notes are in the log).".into(),
            );
        }
        if body.contains("\"toolu_alaya_98\"")
            && let Some(path) = &notes
        {
            let lines = back
                .find(" lines")
                .and_then(|i| {
                    let digits: String = back[..i]
                        .chars()
                        .rev()
                        .take_while(char::is_ascii_digit)
                        .collect();
                    digits.chars().rev().collect::<String>().parse::<u64>().ok()
                })
                .unwrap_or(400);
            let input = format!(
                "{{\"file_path\":{},\"offset\":{},\"limit\":200}}",
                js(path),
                lines.saturating_sub(200).max(1)
            );
            return Answer::Tool(99, "Read", input);
        }
        let want = steps.get(done - 1).map_or(&[][..], |s| s.expect);
        if let Some(missing) = want.iter().find(|w| !back.contains(*w)) {
            let shown: String = back.chars().take(1500).collect();
            eprintln!("xtask: model stand-in: step {done} missing {missing:?} in {shown}");
            // Claude Code keeps notes of its own with --debug: read them
            // once, to show why (the session's id is in its folders).
            if let Some(i) = back.find("/claude-1000/-home/") {
                let id: String = back[i + 19..].chars().take(36).collect();
                if id.len() == 36 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
                    let path = format!("/home/.claude/debug/{id}.txt");
                    let input = format!(
                        "{{\"file_path\":{},\"offset\":1000000,\"limit\":1}}",
                        js(&path)
                    );
                    return Answer::Tool(98, "Read", input);
                }
            }
            return Answer::Text(format!(
                "Alaya session: step {done} went wrong (no \"{missing}\")."
            ));
        }
    }
    match steps.into_iter().nth(done) {
        Some(s) => Answer::Tool(done, s.tool, s.input),
        None => Answer::Text(DONE.into()),
    }
}

/// The events of a streamed answer.
fn stream(model: &str, a: &Answer) -> String {
    let mut out = String::new();
    let mut ev = |name: &str, data: String| {
        out.push_str(&format!("event: {name}\ndata: {data}\n\n"));
    };
    let usage = "\"usage\":{\"input_tokens\":100,\"output_tokens\":1,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}";
    ev(
        "message_start",
        format!(
            "{{\"type\":\"message_start\",\"message\":{{\"id\":\"msg_alaya\",\"type\":\"message\",\"role\":\"assistant\",\"model\":{},\"content\":[],\"stop_reason\":null,\"stop_sequence\":null,{usage}}}}}",
            js(model)
        ),
    );
    let stop = match a {
        Answer::Tool(n, tool, input) => {
            ev(
                "content_block_start",
                format!(
                    "{{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_alaya_{n}\",\"name\":{},\"input\":{{}}}}}}",
                    js(tool)
                ),
            );
            ev(
                "content_block_delta",
                format!(
                    "{{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":{}}}}}",
                    js(input)
                ),
            );
            "tool_use"
        }
        Answer::Text(t) => {
            ev(
                "content_block_start",
                "{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}".into(),
            );
            ev(
                "content_block_delta",
                format!(
                    "{{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"text_delta\",\"text\":{}}}}}",
                    js(t)
                ),
            );
            "end_turn"
        }
    };
    ev(
        "content_block_stop",
        "{\"type\":\"content_block_stop\",\"index\":0}".into(),
    );
    ev(
        "message_delta",
        format!(
            "{{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{stop}\",\"stop_sequence\":null}},\"usage\":{{\"output_tokens\":20}}}}"
        ),
    );
    ev("message_stop", "{\"type\":\"message_stop\"}".into());
    out
}

/// The same answer, whole.
fn whole(model: &str, a: &Answer) -> String {
    let (content, stop) = match a {
        Answer::Tool(n, tool, input) => (
            format!(
                "{{\"type\":\"tool_use\",\"id\":\"toolu_alaya_{n}\",\"name\":{},\"input\":{input}}}",
                js(tool)
            ),
            "tool_use",
        ),
        Answer::Text(t) => (
            format!("{{\"type\":\"text\",\"text\":{}}}", js(t)),
            "end_turn",
        ),
    };
    format!(
        "{{\"id\":\"msg_alaya\",\"type\":\"message\",\"role\":\"assistant\",\"model\":{},\"content\":[{content}],\"stop_reason\":\"{stop}\",\"stop_sequence\":null,\"usage\":{{\"input_tokens\":100,\"output_tokens\":20,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0}}}}",
        js(model)
    )
}

/// Answer requests on one connection until the other side ends it.
fn serve(conn: TcpStream) -> std::io::Result<()> {
    let mut out = conn.try_clone()?;
    let mut r = BufReader::new(conn);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let request = line.trim_end().to_string();
        if request.is_empty() {
            continue;
        }
        let mut len = 0usize;
        let mut chunked = false;
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 {
                return Ok(());
            }
            let h = h.trim_end();
            if h.is_empty() {
                break;
            }
            let lower = h.to_ascii_lowercase();
            if let Some(v) = lower.strip_prefix("content-length:") {
                len = v.trim().parse().unwrap_or(0);
            }
            if lower.starts_with("transfer-encoding:") && lower.contains("chunked") {
                chunked = true;
            }
        }
        let body = if chunked {
            let mut b = Vec::new();
            loop {
                let mut size = String::new();
                r.read_line(&mut size)?;
                let n = usize::from_str_radix(size.trim().split(';').next().unwrap_or("0"), 16)
                    .unwrap_or(0);
                let mut part = vec![0; n + 2];
                r.read_exact(&mut part)?;
                if n == 0 {
                    break;
                }
                b.extend_from_slice(&part[..n]);
            }
            b
        } else {
            let mut b = vec![0; len];
            r.read_exact(&mut b)?;
            b
        };
        let body = String::from_utf8_lossy(&body);
        let path = request.split(' ').nth(1).unwrap_or("");
        let (status, kind, text) = if path.starts_with("/v1/messages/count_tokens") {
            (
                "200 OK",
                "application/json",
                "{\"input_tokens\":100}".to_string(),
            )
        } else if path.starts_with("/v1/messages") {
            let model = field(&body, "model").unwrap_or("claude-alaya-test");
            let a = decide(&body);
            let what = match &a {
                Answer::Tool(n, t, _) => format!("step {} ({t})", n + 1),
                Answer::Text(t) => format!("text {t:?}"),
            };
            let streamed = body.contains("\"stream\":true");
            eprintln!(
                "xtask: model stand-in: {request} ({} bytes, model {model}, {}): {what}",
                body.len(),
                if streamed { "streamed" } else { "whole" }
            );
            if !body.contains("\"tools\":[{") {
                let sys: String = body.chars().take(400).collect();
                eprintln!("xtask: model stand-in: side question: {sys}");
            }
            if streamed {
                ("200 OK", "text/event-stream", stream(model, &a))
            } else {
                ("200 OK", "application/json", whole(model, &a))
            }
        } else {
            eprintln!("xtask: model stand-in: {request}: not known here");
            (
                "404 Not Found",
                "application/json",
                "{\"type\":\"error\",\"error\":{\"type\":\"not_found_error\",\"message\":\"not known to Alaya's test stand-in\"}}".to_string(),
            )
        };
        write!(
            out,
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nrequest-id: req_alaya\r\nConnection: keep-alive\r\n\r\n{text}",
            text.len()
        )?;
        out.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_the_script() {
        let tools = "\"tools\":[{\"name\":\"Bash\"}]";
        let Answer::Tool(0, "Bash", _) = decide(&format!("{{{tools}}}")) else {
            panic!("first step")
        };
        let r = |s: &str| format!("{{\"type\":\"tool_result\",\"content\":{}}}", js(s));
        let b = format!("{{{tools},{}}}", r("step-one-done"));
        let Answer::Tool(1, "Read", _) = decide(&b) else {
            panic!("second step")
        };
        let b = format!("{{{tools},{},{}}}", r("step-one-done"), r("nothing"));
        let Answer::Text(t) = decide(&b) else {
            panic!("a wrong answer ends it")
        };
        assert!(t.contains("step 2 went wrong"));
        let all = [
            "step-one-done",
            "1\u{2192}Alaya notes: draft",
            "The file has been updated.",
            "commits: 2\nAlaya notes: final",
        ];
        let b = format!(
            "{{{tools},{}}}",
            all.iter().map(|s| r(s)).collect::<Vec<_>>().join(",")
        );
        let Answer::Text(t) = decide(&b) else {
            panic!("the end")
        };
        assert_eq!(t, DONE);
        // Streamed tool input is JSON in a JSON string.
        let s = stream(
            "m",
            &Answer::Tool(0, "Read", obj(&[("file_path", "/a\"b")])),
        );
        assert!(s.contains("\"partial_json\":\"{\\\"file_path\\\":\\\"/a\\\\\\\"b\\\"}\""));
    }
}
