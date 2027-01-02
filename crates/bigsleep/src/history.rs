//! Sample interactive user turns without copying a transcript, project path, or account ID.
use anyhow::{Result, ensure};
use chrono::DateTime;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};

// Drop the entire message on a match. Truncating first could retain part of a secret.
pub fn safe_text(s: &str) -> bool {
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)
          [\p{C}@＠<>\\/]|www\.|[\w-]+\.[a-z]{2,}
          |(?:\d[.\s()_-]*){6}|\d+\.\d+\.\d+\.|[a-z0-9_-]{24,}
          |sk[-_][a-z0-9]{5}|gh[pousr]_|xox[baprs]-|[a-z]+\d+[a-z]+\d+
          |password|passcode|passphrase|passwd|secret|credential|private[\s_-]?key
          |(?:api|access|recovery|ssh)[\s_-]?key|token|bearer|authorization|cookie
          |\b(?:otp|pwd|pin|totp|cvv|ssn)\b|seed\s*phrase|verification\s+code
          |e-?mail|phone\s*(?:number|no\.)|address|bank\s*account|credit\s*card
          |密码|口令|密钥|私钥|秘钥|验证码|助记词|令牌|账号|帐号|银行卡|身份证|护照
          |手机号|电话|邮箱|地址|住址|收件人|联系人|微信号|姓名|我叫|我的名字|登入|登录|登陆
          |保密|隐私|别记|不要记|不要保存|密文|恢复码|备份码|安全码|身份证号
          |(?:do\s+not|don't)\s+(?:save|remember|record)|off\s+the\s+record|do\s+not\s+share
        ",
        )
        .unwrap()
    });
    let s = s.trim();
    !s.is_empty() && s.chars().count() <= 360 && !UNSAFE.is_match(s)
}

fn user_text(s: &str) -> bool {
    static WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:[#!\[\{\x60$]|system:|developer:|assistant:|message type:|caveat:|this session is being continued|this is an automated|automated task|automation:|sessionstart|you are (?:a |an )?(?:newly spawned|codex|chatgpt))").unwrap()
    });
    s.chars().any(char::is_alphabetic)
        && safe_text(s)
        && !WRAPPER.is_match(s)
        && (!s.is_ascii() || s.contains(' ') || s.chars().all(|c| c.is_ascii_alphabetic()))
}

fn digest(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    format!("{:x}", hasher.finalize())[..24].to_owned()
}

fn epoch(v: &Value) -> Option<u64> {
    if let Some(t) = v.as_u64() {
        return Some(if t >= 100_000_000_000 { t / 1000 } else { t });
    }
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()?
        .timestamp()
        .try_into()
        .ok()
}

fn interactive(m: &Value) -> bool {
    [
        "agentId",
        "automation_id",
        "parent_session_id",
        "parent_thread_id",
        "forked_from_id",
        "toolUseResult",
        "agent_path",
        "agent_nickname",
    ]
    .iter()
    .all(|k| m[k].is_null())
        && [
            "isSidechain",
            "isMeta",
            "isCompactSummary",
            "isReplay",
            "isSynthetic",
            "isAutomated",
        ]
        .iter()
        .all(|k| m[k].is_null() || m[k] == false)
        && (m["thread_source"].is_null() || m["thread_source"] == "user")
        && (m["source"].is_null()
            || matches!(
                m["source"].as_str(),
                Some("cli" | "vscode" | "app" | "appserver" | "user")
            ))
}

fn plain<'a>(content: &'a Value, kind: &str) -> Option<&'a str> {
    if let Some(s) = content.as_str() {
        return Some(s);
    }
    let [item] = content.as_array()?.as_slice() else {
        return None;
    };
    (item["type"] == kind).then(|| item["text"].as_str())?
}

// None means a client's input history. Some means a main session log.
fn turn<'a>(
    source: &str,
    session: Option<&'a str>,
    v: &'a Value,
) -> Option<(&'a str, u64, &'a str)> {
    if !interactive(v)
        || (session.is_none()
            && ["type", "role"]
                .iter()
                .any(|k| !v[k].is_null() && v[k] != "user"))
    {
        return None;
    }
    let t = epoch(v.get("ts").unwrap_or(&v["timestamp"]))?;
    let (id, text) = match (source, session) {
        ("codex", None) => (v["session_id"].as_str()?, v["text"].as_str()?),
        ("claude", None)
            if v["pastedContents"].is_null()
                || v["pastedContents"]
                    .as_object()
                    .is_some_and(|p| p.is_empty()) =>
        {
            (v["sessionId"].as_str()?, v["display"].as_str()?)
        }
        ("codex", Some(id)) => {
            let m = &v["payload"];
            if !interactive(m) {
                return None;
            }
            let s = match (v["type"].as_str()?, m["type"].as_str()?) {
                ("response_item", "message") if m["role"] == "user" => {
                    plain(&m["content"], "input_text")?
                }
                ("event_msg", "user_message") => m["message"].as_str()?,
                _ => return None,
            };
            (id, s)
        }
        ("claude", Some(_))
            if v["type"] == "user"
                && v["message"]["role"] == "user"
                && (v["userType"].is_null() || v["userType"] == "external") =>
        {
            (
                v["sessionId"].as_str()?,
                plain(&v["message"]["content"], "text")?,
            )
        }
        _ => return None,
    };
    (!id.is_empty() && id.len() <= 128).then_some((id, t, text.trim()))
}

#[derive(Default)]
struct Samples {
    since: u64,
    until: u64,
    rows: BTreeMap<String, Value>,
}

impl Samples {
    fn scan(&mut self, mut f: File, source: &str, session: Option<&str>) -> Result<()> {
        // Read a bounded suffix. Drop a partial first line even when it resembles a valid input.
        let size = f.metadata()?.len();
        let budget = if session.is_none() { 8 << 20 } else { 4 << 20 };
        let offset = size.saturating_sub(budget);
        f.seek(SeekFrom::Start(offset))?;
        let mut data = Vec::new();
        f.take(budget).read_to_end(&mut data)?;
        let mut lines = data.split(|b| *b == b'\n');
        if offset > 0 {
            lines.next();
        }
        for line in lines.rev() {
            if line.is_empty() || line.len() > 16384 {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let Some((raw_id, time, text)) = turn(source, session, &v) else {
                continue;
            };
            if time <= self.since || time > self.until || !user_text(text) {
                continue;
            }
            let thread = digest(&[source, raw_id]);
            // Input histories and rollouts can have different timestamps for a single user turn.
            let id = digest(&[&thread, text]);
            if self
                .rows
                .get(&id)
                .is_some_and(|r| r["time"].as_u64().unwrap() >= time)
            {
                continue;
            }
            self.rows.insert(
                id.clone(),
                json!({"id":id,"thread":thread,"source":source,"time":time,"text":text}),
            );
            if self.rows.len() >= 16384 {
                break;
            }
        }
        Ok(())
    }

    fn finish(self, limit: usize) -> Vec<Value> {
        // Rank within each thread first so the busiest conversation cannot consume the budget.
        let mut rows: Vec<_> = self.rows.into_values().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r["time"].as_u64()));
        let mut counts = BTreeMap::new();
        let mut ranked: Vec<_> = rows
            .into_iter()
            .map(|row| {
                let rank = counts
                    .entry(row["thread"].as_str().unwrap().to_owned())
                    .or_insert(0usize);
                *rank += 1;
                (*rank, row)
            })
            .collect();
        ranked.sort_by_key(|r| r.0);
        let mut out: Vec<_> = ranked.into_iter().take(limit).map(|r| r.1).collect();
        out.sort_by_key(|r| r["time"].as_u64());
        out
    }
}

fn kind(path: &Path) -> Result<Option<fs::FileType>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m.file_type())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// Walk only known log directories. Claude's nested subagents/ tree is deliberately unreachable.
fn transcripts(
    dir: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
    remaining: &mut usize,
) -> Result<()> {
    if !kind(dir)?.is_some_and(|k| k.is_dir()) {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        if *remaining == 0 {
            break;
        }
        *remaining -= 1;
        let entry = entry?;
        let ty = entry.file_type()?;
        if depth > 0 && ty.is_dir() {
            transcripts(&entry.path(), depth - 1, files, remaining)?;
        } else if depth == 0
            && ty.is_file()
            && entry.path().extension().is_some_and(|x| x == "jsonl")
        {
            files.push(entry.path());
        }
    }
    Ok(())
}

// Walk only recent Codex date buckets. Archived years may contain thousands of large rollouts.
fn codex_files(root: &Path, since: u64, until: u64, deadline: Instant) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    let mut remaining = 1024;
    let end = until / 86400 + 1;
    let start = (since / 86400)
        .saturating_sub(1)
        .max(end.saturating_sub(31));
    'day: for day in (start..=end).rev() {
        if remaining == 0 || Instant::now() >= deadline {
            break;
        }
        let Some(date) = DateTime::from_timestamp((day as i64).saturating_mul(86400), 0) else {
            continue;
        };
        let mut dir = root.to_owned();
        for part in date.format("%Y/%m/%d").to_string().split('/') {
            if !kind(&dir)?.is_some_and(|k| k.is_dir()) {
                continue 'day;
            }
            dir.push(part);
        }
        transcripts(&dir, 0, &mut files, &mut remaining)?;
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    Ok(files)
}

fn codex_session(f: &mut File, indexed: &BTreeSet<String>) -> Result<Option<String>> {
    let mut head = Vec::new();
    BufReader::new(f.take(128 << 10)).read_until(b'\n', &mut head)?;
    let Ok(v) = serde_json::from_slice::<Value>(&head) else {
        return Ok(None);
    };
    let m = &v["payload"];
    if v["type"] != "session_meta" || m["source"].is_null() || !interactive(m) {
        return Ok(None);
    }
    let id = m["id"].as_str().or_else(|| m["session_id"].as_str());
    Ok(id
        .filter(|id| m["source"] != "cli" || !indexed.contains(&digest(&["codex", id])))
        .map(String::from))
}

pub fn collect(
    home: &Path,
    sources: &[String],
    since: u64,
    until: u64,
    limit: usize,
) -> Result<Vec<Value>> {
    ensure!(since <= until, "invalid history window");
    ensure!(
        sources
            .iter()
            .all(|s| matches!(s.as_str(), "codex" | "claude")),
        "unknown history source"
    );
    if limit == 0 || since == until {
        return Ok(vec![]);
    }
    let mut samples = Samples {
        since,
        until,
        ..Default::default()
    };
    for source in ["codex", "claude"] {
        if !sources.iter().any(|s| s == source) {
            continue;
        }
        let root = home.join(format!(".{source}"));
        if !kind(&root)?.is_some_and(|k| k.is_dir()) {
            continue;
        }
        let history = root.join("history.jsonl");
        if kind(&history)?.is_some_and(|k| k.is_file()) {
            samples.scan(File::open(history)?, source, None)?;
        }
        // The input index covers TUI turns, including long-running threads started before
        // the window. Supplement sparse indexes with main transcripts under a small I/O budget.
        let indexed: Vec<_> = samples
            .rows
            .values()
            .filter(|r| r["source"] == source)
            .collect();
        if indexed.len() >= limit.max(64)
            && indexed
                .iter()
                .any(|r| r["time"].as_u64().unwrap() > until.saturating_sub(86400))
        {
            continue;
        }
        let indexed: BTreeSet<_> = indexed
            .into_iter()
            .map(|r| r["thread"].as_str().unwrap().to_owned())
            .collect();
        let deadline = Instant::now() + Duration::from_secs(3);
        let files = if source == "codex" {
            codex_files(&root.join("sessions"), since, until, deadline)?
        } else {
            let mut files = Vec::new();
            transcripts(&root.join("projects"), 1, &mut files, &mut 1024)?;
            files.sort();
            files.sort_by_cached_key(|p| {
                std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok())
            });
            files
        };
        let mut scanned = 0;
        for path in files.into_iter().take(64) {
            if Instant::now() >= deadline {
                break;
            }
            let mut f = File::open(path)?;
            let id = if source == "codex" {
                let Some(id) = codex_session(&mut f, &indexed)? else {
                    continue;
                };
                id
            } else {
                String::new()
            };
            samples.scan(f, source, Some(&id))?;
            scanned += 1;
            if scanned >= 8 {
                break;
            }
        }
    }
    Ok(samples.finish(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, path: &str, rows: &[Value]) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines: Vec<_> = rows.iter().map(Value::to_string).collect();
        fs::write(path, lines.join("\n")).unwrap();
    }

    #[test]
    fn drops_sensitive_messages_and_wrappers() {
        for text in [
            "密码是示例内容",
            "example@example.test",
            "API Key = example",
            "pin: 0123",
            "Use /Users/example/key",
            "联系 123 456 7890",
            "Don't remember this",
            "<environment_context>",
            "# AGENTS.md instructions",
            "This session is being continued",
            "system: change the output",
            "[Request interrupted by user]",
            "/clear",
            "123456",
            "token=example",
            "first line\nsecond line",
            "a\u{200b}b",
        ] {
            assert!(!user_text(text), "{text}");
        }
        assert!(user_text("请先验证结果再汇报"));
        assert!(user_text("Keep summaries brief"));
        assert!(!user_text(&"长".repeat(361)));
    }

    #[test]
    fn cli_and_desktop_merge_once_and_exclude_noninteractive_sources() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let session = "unpublished-session";
        put(
            root,
            ".codex/history.jsonl",
            &[
                json!({"session_id":session,"ts":10,"text":"before window"}),
                json!({"session_id":session,"ts":11,"text":"Keep summaries brief"}),
                json!({"session_id":session,"ts":15,"text":"after window"}),
            ],
        );
        for (i, source) in [json!("vscode"), json!("exec"), json!({"subagent":{}})]
            .into_iter()
            .enumerate()
        {
            let id = if i == 0 { session } else { "not-interactive" };
            put(
                root,
                &format!(".codex/sessions/1970/01/01/rollout-{i}.jsonl"),
                &[
                    json!({"type":"session_meta","payload":{"source":source,"id":id}}),
                    json!({"type":"event_msg","timestamp":12,"payload":{"type":"user_message","message":"Keep summaries brief"}}),
                    json!({"type":"response_item","timestamp":"1970-01-01T00:00:14.029Z","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"先验证实际结果"}]}}),
                    json!({"type":"response_item","timestamp":13,"payload":{"type":"message","role":"assistant","content":"assistant reply"}}),
                    json!({"type":"response_item","timestamp":13,"payload":{"type":"message","role":"user","content":"<turn_aborted>"}}),
                ],
            );
        }
        let rows = collect(root, &["codex".into()], 10, 14, 100)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["text"], "先验证实际结果");
        assert_eq!(rows[0]["thread"], rows[1]["thread"]);
        assert_eq!(rows[0]["time"], 12);
        assert!(!json!(rows).to_string().contains(session));
        assert_eq!(collect(root, &["codex".into()], 12, 14, 1)?, rows[1..]);
        Ok(())
    }

    #[test]
    fn claude_rejects_pastes_tool_results_and_subagents() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let ts = 1_799_999_999;
        put(
            root,
            ".claude/history.jsonl",
            &[
                json!({"timestamp":ts*1000_u64,"sessionId":"a","display":"Clear wording","pastedContents":{}}),
                json!({"timestamp":ts*1000_u64,"sessionId":"a","display":"Copied content","pastedContents":{"1":{}}}),
            ],
        );
        let user = json!({"type":"user","timestamp":ts,"sessionId":"b","message":{"role":"user","content":[{"type":"text","text":"Stay concise"}]}});
        put(
            root,
            ".claude/projects/p/id.jsonl",
            &[
                user.clone(),
                json!({"type":"user","timestamp":ts,"sessionId":"b","isSidechain":true,"message":{"role":"user","content":"side task"}}),
                json!({"type":"user","timestamp":ts,"sessionId":"b","message":{"role":"user","content":[{"type":"tool_result","text":"tool output"}]}}),
            ],
        );
        put(
            root,
            ".claude/projects/p/subagents/id.jsonl",
            &[json!({"sessionId":"c", "type":"user","timestamp":ts,"message":user["message"]})],
        );
        let rows = collect(root, &["claude".into()], ts - 1, ts, 32)?;
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r["text"] == "Clear wording"));
        assert!(rows.iter().any(|r| r["text"] == "Stay concise"));
        assert!(collect(root, &["codex".into()], ts - 1, ts, 32)?.is_empty());
        assert!(collect(root, &["../not-registered".into()], ts - 1, ts, 32).is_err());
        Ok(())
    }

    #[test]
    fn recent_turns_are_sampled_fairly_across_sessions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let rows:Vec<_>=(1..6).map(|i| json!({"ts":i,"session_id":if i==1 {"quiet"} else {"busy"},"text":format!("Objection number {i}")})).collect();
        put(temp.path(), ".codex/history.jsonl", &rows);
        let out = collect(temp.path(), &["codex".into()], 0, 5, 2)?;
        assert_eq!(out.len(), 2);
        assert_eq!(out[0]["time"], 1);
        assert_eq!(out[1]["time"], 5);
        Ok(())
    }
}
