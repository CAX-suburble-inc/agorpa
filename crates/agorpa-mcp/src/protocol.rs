//! The MCP side: JSON-RPC 2.0 messages in, answers out. No D-Bus here, so it is testable.

use serde_json::{Value, json};

/// Versions of the protocol this speaks, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub version: String,
    pub total_mb: u64,
    pub available_mb: u64,
    pub level: String,
    pub acting: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub name: String,
    pub processes: u32,
    pub ram_mb: u64,
    pub swap_mb: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Event {
    pub time: i64,
    pub action: String,
    pub kind: String,
    pub name: String,
    pub mb: u32,
    pub outcome: String,
}

#[derive(Clone, Debug, Default)]
pub struct Rule {
    pub kind: String,
    pub name: String,
    pub level: String,
}

/// What the service says. Each call is one look; an error is shown to the assistant as text.
pub trait Backend {
    fn status(&self) -> Result<Status, String>;
    fn programs(&self) -> Result<Vec<Program>, String>;
    fn activity(&self) -> Result<Vec<Event>, String>;
    fn rules(&self) -> Result<Vec<Rule>, String>;
}

fn tools() -> Value {
    let read_only =
        json!({ "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false });
    json!([
        {
            "name": "agorpa_status",
            "title": "AGORPA status",
            "description": "How full this computer's memory is, how AGORPA rates it (calm, getting full, critical), and whether acting (closing idle apps after asking) is switched on.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only
        },
        {
            "name": "agorpa_top_memory",
            "title": "Programs using the most memory",
            "description": "The programs using the most memory right now, by name, with memory and swap in MB. Never window titles or web addresses.",
            "inputSchema": { "type": "object", "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": 25, "default": 10 } },
                "additionalProperties": false },
            "annotations": read_only
        },
        {
            "name": "agorpa_activity",
            "title": "What AGORPA did lately",
            "description": "AGORPA's recent log, newest first: what it closed, slept or stopped, how much that freed, and how it went. A browser tab is shown as 'a browser tab', never by website.",
            "inputSchema": { "type": "object", "properties": {
                "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 } },
                "additionalProperties": false },
            "annotations": read_only
        },
        {
            "name": "agorpa_rules",
            "title": "What AGORPA may close",
            "description": "The user's rules for apps and background services: Never, Ask first, or Notify then close. Websites are only counted, not named.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only
        }
    ])
}

fn limit(arguments: &Value, default: u64, most: u64) -> usize {
    arguments
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(1, most) as usize
}

fn call(name: &str, arguments: &Value, backend: &dyn Backend, now: i64) -> Result<Value, String> {
    match name {
        "agorpa_status" => {
            let s = backend.status()?;
            let used = s.total_mb.saturating_sub(s.available_mb);
            Ok(json!({
                "version": s.version,
                "memory_total_mb": s.total_mb,
                "memory_used_mb": used,
                "memory_available_mb": s.available_mb,
                "memory_used_percent": (used * 100).checked_div(s.total_mb).unwrap_or(0),
                "level": s.level,
                "acting": s.acting,
            }))
        }
        "agorpa_top_memory" => {
            let mut all = backend.programs()?;
            all.sort_by_key(|p| std::cmp::Reverse(p.ram_mb));
            let n = limit(arguments, 10, 25);
            Ok(json!({ "programs": all.into_iter().take(n).map(|p| json!({
                "name": p.name, "processes": p.processes,
                "memory_mb": p.ram_mb, "swap_mb": p.swap_mb })).collect::<Vec<_>>() }))
        }
        "agorpa_activity" => {
            let n = limit(arguments, 20, 100);
            Ok(
                json!({ "events": backend.activity()?.into_iter().take(n).map(|e| json!({
                "unix_time": e.time,
                "minutes_ago": (now - e.time).max(0) / 60,
                "action": e.action,
                // A site's name is where the user has been: say only that it was a tab.
                "what": if e.kind == "site" { "a browser tab".to_owned() } else { e.name },
                "freed_mb": e.mb,
                "outcome": e.outcome })).collect::<Vec<_>>() }),
            )
        }
        "agorpa_rules" => {
            let rules = backend.rules()?;
            let websites = rules.iter().filter(|r| r.kind == "site").count();
            Ok(json!({
                "rules": rules.iter().filter(|r| r.kind != "site").map(|r| json!({
                    "kind": r.kind, "name": r.name, "level": r.level })).collect::<Vec<_>>(),
                "websites_with_rules": websites,
            }))
        }
        _ => Err(format!("no tool called {name}")),
    }
}

fn reply(id: &Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn failure(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// One line in, at most one line out. A notification (no id) gets no answer.
pub fn handle(line: &str, backend: &dyn Backend, now: i64) -> Option<String> {
    let Ok(request) = serde_json::from_str::<Value>(line) else {
        return Some(failure(&Value::Null, -32700, "not JSON"));
    };
    let id = request.get("id").cloned();
    let method = request.get("method").and_then(Value::as_str).unwrap_or("");
    let params = request.get("params").cloned().unwrap_or(Value::Null);
    let Some(id) = id else {
        // "notifications/initialized", "notifications/cancelled": nothing to say back.
        return None;
    };
    Some(match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = VERSIONS
                .iter()
                .find(|v| Some(**v) == asked)
                .unwrap_or(&VERSIONS[0]);
            reply(
                &id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": false } },
                    "serverInfo": { "name": "agorpa-mcp", "title": "AGORPA by CAX", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Read-only view of AGORPA, the memory and focus app running on this computer. It can report memory, the biggest programs, what AGORPA did, and the user's rules. It cannot close or change anything."
                }),
            )
        }
        "ping" => reply(&id, json!({})),
        "tools/list" => reply(&id, json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
            if !tools()
                .as_array()
                .is_some_and(|t| t.iter().any(|t| t["name"] == name))
            {
                return Some(failure(&id, -32602, "unknown tool"));
            }
            match call(name, &arguments, backend, now) {
                Ok(data) => reply(
                    &id,
                    json!({
                        "content": [{ "type": "text", "text": data.to_string() }],
                        "structuredContent": data,
                        "isError": false
                    }),
                ),
                // A tool that cannot do its job says so as a result, so the assistant can tell the user.
                Err(why) => reply(
                    &id,
                    json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
                ),
            }
        }
        _ => failure(&id, -32601, "method not found"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl Backend for Fake {
        fn status(&self) -> Result<Status, String> {
            Ok(Status {
                version: "0.1.0".into(),
                total_mb: 4000,
                available_mb: 1000,
                level: "full".into(),
                acting: true,
            })
        }
        fn programs(&self) -> Result<Vec<Program>, String> {
            Ok(vec![
                Program {
                    name: "Calculator".into(),
                    processes: 1,
                    ram_mb: 80,
                    swap_mb: 0,
                },
                Program {
                    name: "Chrome".into(),
                    processes: 20,
                    ram_mb: 1500,
                    swap_mb: 10,
                },
                Program {
                    name: "Notes".into(),
                    processes: 2,
                    ram_mb: 300,
                    swap_mb: 5,
                },
            ])
        }
        fn activity(&self) -> Result<Vec<Event>, String> {
            Ok(vec![
                Event {
                    time: 1_000,
                    action: "sleep".into(),
                    kind: "site".into(),
                    name: "bank.example".into(),
                    mb: 90,
                    outcome: "done".into(),
                },
                Event {
                    time: 900,
                    action: "close".into(),
                    kind: "app".into(),
                    name: "Calculator".into(),
                    mb: 80,
                    outcome: "done".into(),
                },
            ])
        }
        fn rules(&self) -> Result<Vec<Rule>, String> {
            Ok(vec![
                Rule {
                    kind: "site".into(),
                    name: "private.example".into(),
                    level: "never".into(),
                },
                Rule {
                    kind: "app".into(),
                    name: "Notes".into(),
                    level: "never".into(),
                },
                Rule {
                    kind: "service".into(),
                    name: "n8n".into(),
                    level: "ask".into(),
                },
            ])
        }
    }

    fn ask(line: &str) -> Value {
        serde_json::from_str(&handle(line, &Fake, 1_600).unwrap()).unwrap()
    }

    fn tool(name: &str, arguments: &str) -> Value {
        ask(&format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{{"name":"{name}","arguments":{arguments}}}}}"#
        ))
    }

    #[test]
    fn it_introduces_itself_and_lists_only_read_only_tools() {
        let hello = ask(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        );
        assert_eq!(hello["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(hello["result"]["serverInfo"]["name"], "agorpa-mcp");
        let newer = ask(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2099-01-01"}}"#,
        );
        assert_eq!(newer["result"]["protocolVersion"], "2025-06-18");
        assert!(
            handle(
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                &Fake,
                0
            )
            .is_none()
        );
        let list = ask(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#);
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);
        for t in tools {
            assert_eq!(t["annotations"]["readOnlyHint"], true, "{t}");
            assert_eq!(t["annotations"]["destructiveHint"], false);
        }
        assert_eq!(
            ask(r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#)["result"],
            json!({})
        );
    }

    #[test]
    fn status_and_top_memory_answer_in_plain_numbers_biggest_first() {
        let status = tool("agorpa_status", "{}");
        let s = &status["result"]["structuredContent"];
        assert_eq!(
            (
                s["memory_used_mb"].as_u64(),
                s["memory_used_percent"].as_u64()
            ),
            (Some(3000), Some(75))
        );
        assert_eq!(s["acting"], true);
        let top = tool("agorpa_top_memory", r#"{"limit":2}"#);
        let programs = top["result"]["structuredContent"]["programs"]
            .as_array()
            .unwrap();
        assert_eq!(programs.len(), 2);
        assert_eq!(programs[0]["name"], "Chrome");
        assert_eq!(programs[1]["name"], "Notes");
        // A silly limit is clamped, not an error.
        let many = tool("agorpa_top_memory", r#"{"limit":9999}"#);
        assert_eq!(
            many["result"]["structuredContent"]["programs"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn no_website_is_ever_named() {
        let activity = tool("agorpa_activity", "{}");
        let rules = tool("agorpa_rules", "{}");
        let all = format!("{activity}{rules}");
        assert!(
            !all.contains("bank.example") && !all.contains("private.example"),
            "{all}"
        );
        let events = activity["result"]["structuredContent"]["events"]
            .as_array()
            .unwrap();
        assert_eq!(events[0]["what"], "a browser tab");
        assert_eq!(events[0]["minutes_ago"], 10);
        assert_eq!(events[1]["what"], "Calculator");
        let r = &rules["result"]["structuredContent"];
        assert_eq!(r["websites_with_rules"], 1);
        assert_eq!(r["rules"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn unknown_things_are_refused_and_a_failing_service_is_said_in_words() {
        assert_eq!(
            tool("agorpa_close_everything", "{}")["error"]["code"],
            -32602
        );
        assert_eq!(
            ask(r#"{"jsonrpc":"2.0","id":9,"method":"resources/list"}"#)["error"]["code"],
            -32601
        );
        assert_eq!(
            serde_json::from_str::<Value>(&handle("not json", &Fake, 0).unwrap()).unwrap()["error"]
                ["code"],
            -32700
        );

        struct Down;
        impl Backend for Down {
            fn status(&self) -> Result<Status, String> {
                Err("AGORPA is not running.".into())
            }
            fn programs(&self) -> Result<Vec<Program>, String> {
                Err("x".into())
            }
            fn activity(&self) -> Result<Vec<Event>, String> {
                Err("x".into())
            }
            fn rules(&self) -> Result<Vec<Rule>, String> {
                Err("x".into())
            }
        }
        let line =
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"agorpa_status"}}"#;
        let out: Value = serde_json::from_str(&handle(line, &Down, 0).unwrap()).unwrap();
        assert_eq!(out["result"]["isError"], true);
        assert_eq!(
            out["result"]["content"][0]["text"],
            "AGORPA is not running."
        );
    }
}
