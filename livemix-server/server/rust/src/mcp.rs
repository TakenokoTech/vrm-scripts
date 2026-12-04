//! MCP アダプタ（stdio JSON-RPC）。実処理はすべて REST（X-Livemix-Writer: mcp）を通す。
use std::io::{BufRead, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const TOOLS_JSON: &str = include_str!("tools.json");

struct Rest {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Rest {
    fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let req = self
            .agent
            .request(method, &format!("{}{}", self.base, path))
            .set("Authorization", &format!("Bearer {}", self.token))
            .set("X-Livemix-Writer", "mcp");
        let res = match body {
            Some(b) => req.set("Content-Type", "application/json").send_string(&b.to_string()),
            None => req.call(),
        };
        match res {
            Ok(r) => {
                let st = r.status();
                (st, serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(Value::Null))
            }
            Err(ureq::Error::Status(code, r)) => {
                (code, serde_json::from_str(&r.into_string().unwrap_or_default()).unwrap_or(json!({})))
            }
            Err(e) => (0, json!({"error": {"code": "server_unreachable", "message": e.to_string()}})),
        }
    }
}

fn quote(s: &str) -> String {
    s.bytes()
        .map(|c| if c.is_ascii_alphanumeric() || b"_.-~/".contains(&c) { (c as char).to_string() } else { format!("%{c:02X}") })
        .collect()
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn summarize(s: &Value) -> Value {
    let g = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "layerModeOn": g("layerModeOn"),
        "params": g("params"),
        "activeGesture": g("activeGesture"),
        "gesturePhase": g("gesturePhase"),
        "viewerConnected": g("viewerConnected"),
    })
}

fn err_of(body: &Value) -> Value {
    json!({"error": body.get("error").cloned().unwrap_or_else(|| body.clone())})
}

fn active(body: &Value) -> Option<Value> {
    match body.get("activeGesture") {
        Some(v) if truthy(Some(v)) => Some(v.clone()),
        _ => None,
    }
}

fn call_tool(rest: &Rest, name: &str, args: &Value) -> (Value, bool) {
    let a = |k: &str| args.get(k);
    let or_null = |k: &str| a(k).cloned().unwrap_or(Value::Null);
    let summary = |(st, body): (u16, Value)| if st == 200 { (summarize(&body), false) } else { (err_of(&body), true) };
    match name {
        "trigger_gesture" => {
            let n = a("name").and_then(Value::as_str).unwrap_or("");
            let (st, body) = rest.call("POST", &format!("/api/v1/gestures/{}", quote(n)), None);
            if st == 200 {
                (json!({"accepted": true, "activeGesture": or_null("name")}), false)
            } else {
                let mut e = err_of(&body);
                e = json!({"accepted": false, "error": e["error"]});
                (e, true)
            }
        }
        "set_emotion" => summary(rest.call(
            "PUT",
            "/api/v1/emotion",
            Some(json!({"emotion": or_null("emotion"), "emotionW": a("strength").cloned().unwrap_or(json!(0.8))})),
        )),
        "set_breath" => {
            let mut p = json!({"breathOn": truthy(a("on"))});
            if let Some(s) = a("strength") {
                p["breath"] = s.clone();
            }
            summary(rest.call("PUT", "/api/v1/params", Some(p)))
        }
        "set_base_strength" => summary(rest.call("PUT", "/api/v1/params", Some(json!({"base": or_null("strength")})))),
        "set_layer_mode" => {
            let (st, body) = rest.call("POST", "/api/v1/layer-mode", Some(json!({"on": truthy(a("on"))})));
            if st == 200 {
                (json!({"layerModeOn": body.get("layerModeOn").cloned().unwrap_or(Value::Null)}), false)
            } else {
                (err_of(&body), true)
            }
        }
        "get_state" => summary(rest.call("GET", "/api/v1/state", None)),
        "wait_gesture_finished" => {
            let timeout = match a("timeout_sec") {
                None => 10.0,
                Some(Value::Number(n)) => n.as_f64().unwrap_or(10.0),
                Some(Value::String(s)) => s.trim().parse().unwrap_or(10.0),
                Some(Value::Bool(b)) => *b as u8 as f64,
                Some(_) => 10.0,
            };
            let start = Instant::now();
            let deadline = start + Duration::from_secs_f64(timeout.clamp(0.0, 3600.0));
            let appear = deadline.min(start + Duration::from_secs(2));
            let poll = Duration::from_millis(250);
            let mut seen: Option<Value> = None;
            while Instant::now() < appear {
                if let Some(n) = active(&rest.call("GET", "/api/v1/state", None).1) {
                    seen = Some(n);
                    break;
                }
                std::thread::sleep(poll);
            }
            let Some(name) = seen else {
                return (json!({"finished": true, "name": null}), false);
            };
            while Instant::now() < deadline {
                if active(&rest.call("GET", "/api/v1/state", None).1).is_none() {
                    return (json!({"finished": true, "name": name}), false);
                }
                std::thread::sleep(poll);
            }
            (json!({"finished": false, "name": name}), false)
        }
        _ => (json!({"error": {"code": "unknown_tool", "message": name}}), true),
    }
}

fn handle(rest: &Rest, tools: &Value, msg: &Value) -> Option<Value> {
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let reply = |r: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": r}));
    match method {
        "initialize" => reply(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "livemix-mcp-adapter", "version": "0.1.0"},
        })),
        "ping" => reply(json!({})),
        "tools/list" => reply(json!({"tools": tools})),
        "tools/call" => {
            let p = msg.get("params").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let name = p.get("name").and_then(Value::as_str).unwrap_or("");
            let args = p.get("arguments").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!({}));
            let (result, is_err) = call_tool(rest, name, &args);
            reply(json!({
                "content": [{"type": "text", "text": result.to_string()}],
                "isError": is_err,
            }))
        }
        _ if !id.is_null() => Some(json!({
            "jsonrpc": "2.0", "id": id,
            "error": {"code": -32601, "message": format!("method not found: {method}")},
        })),
        _ => None,
    }
}

pub fn run(root: &Path) -> Result<(), String> {
    let token = crate::load_token(root)?;
    let rest = Rest {
        base: std::env::var("LIVEMIX_BASE").unwrap_or_else(|_| "http://127.0.0.1:18080".into()),
        token,
        agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build(),
    };
    let tools: Value = serde_json::from_str(TOOLS_JSON).map_err(|e| e.to_string())?;
    let stdin = std::io::stdin();
    let mut out = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(line) else { continue };
        if !msg.is_object() {
            continue;
        }
        if let Some(resp) = handle(&rest, &tools, &msg) {
            let _ = writeln!(out, "{resp}");
            let _ = out.flush();
        }
    }
    Ok(())
}
