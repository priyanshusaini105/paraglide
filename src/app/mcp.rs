//! `paraglide mcp`: lets other AI apps (Claude Code, Cursor...) use the running Paraglide, over the
//! Model Context Protocol on stdin and stdout. Requests take the same path as yours, with the same
//! dry run and the same questions before risky steps, and only you can answer those.

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::control::ask;

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

fn tools() -> Value {
    let none = json!({"type": "object", "properties": {}});
    json!([
        {"name": "run_task", "description": "Do something on the user's computer, said in plain words (\"open the budget sheet and add a row for rent\"). It looks at the screen, clicks and types until it is done, and returns what happened. The user is asked before risky steps. In dry run it only says what it would do.",
         "inputSchema": {"type": "object", "properties": {"task": {"type": "string", "description": "What to do, in full"}}, "required": ["task"]}},
        {"name": "list_routines", "description": "The routines the user saved: tasks that run again quickly, with their inputs.", "inputSchema": none, "annotations": {"readOnlyHint": true}},
        {"name": "run_routine", "description": "Run a saved routine by name. Inputs left out use the ones it was saved with.",
         "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "inputs": {"type": "object", "additionalProperties": {"type": "string"}}}, "required": ["name"]}},
        {"name": "see_screen", "description": "A picture of the user's screen now, with the buttons, fields and text of the window in front.", "inputSchema": none, "annotations": {"readOnlyHint": true}},
        {"name": "status", "description": "What Paraglide is doing now, whether it is waiting for the user's OK, and whether it is live or in dry run.", "inputSchema": none, "annotations": {"readOnlyHint": true}},
        {"name": "stop", "description": "Stop what Paraglide is doing now.", "inputSchema": none},
    ])
}

async fn call(name: &str, a: &Value) -> Result<Value> {
    let m = match name {
        "run_task" => json!({"do": "run", "text": a["task"]}),
        "list_routines" => json!({"do": "routines"}),
        "run_routine" => json!({"do": "run_routine", "name": a["name"], "inputs": a["inputs"]}),
        "see_screen" => json!({"do": "screen"}),
        "status" | "stop" => json!({"do": name}),
        _ => anyhow::bail!("no tool called {name:?}"),
    };
    let r = ask(m).await?;
    if let Some(e) = r["error"].as_str() {
        anyhow::bail!("{e}");
    }
    if name == "see_screen" {
        return Ok(json!({"content": [{"type": "text", "text": r["text"]}, {"type": "image", "data": r["jpeg"], "mimeType": "image/jpeg"}]}));
    }
    let failed = matches!(r["how"].as_str(), Some(h) if !matches!(h, "done" | "dry_run" | "feedback"));
    Ok(json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&r)?}], "isError": failed}))
}

/// The reply to one message; None for notifications, which get none.
async fn reply(m: &Value) -> Option<Value> {
    let id = m.get("id")?.clone();
    let p = &m["params"];
    let result = match m["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let asked = p["protocolVersion"].as_str().unwrap_or_default();
            json!({"protocolVersion": if VERSIONS.contains(&asked) { asked } else { VERSIONS[0] }, "capabilities": {"tools": {}},
                   "serverInfo": {"name": "paraglide", "version": env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": tools()}),
        "tools/call" => call(p["name"].as_str().unwrap_or_default(), &p["arguments"])
            .await
            .unwrap_or_else(|e| json!({"content": [{"type": "text", "text": format!("{e:#}")}], "isError": true})),
        other => return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("no method {other:?}")}})),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

pub async fn serve() -> Result<()> {
    let out = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut running = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let out = out.clone();
        // Side by side: "stop" and "status" have to get through while a task runs.
        running.spawn(async move {
            let r = match serde_json::from_str::<Value>(&line) {
                Ok(m) => reply(&m).await,
                Err(_) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "not JSON"}})),
            };
            if let Some(r) = r {
                let mut o = out.lock().await;
                let _ = o.write_all(format!("{r}\n").as_bytes()).await;
                let _ = o.flush().await;
            }
        });
    }
    while running.join_next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn speaks_the_protocol() {
        let r = reply(&json!({"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).await.unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert!(reply(&json!({"method": "notifications/initialized"})).await.is_none());
        let r = reply(&json!({"id": 2, "method": "tools/list"})).await.unwrap();
        assert!(r["result"]["tools"].as_array().unwrap().iter().all(|t| t["inputSchema"]["type"] == "object"));
        assert_eq!(reply(&json!({"id": 3, "method": "nope"})).await.unwrap()["error"]["code"], -32601);
        let r = reply(&json!({"id": 4, "method": "tools/call", "params": {"name": "nope"}})).await.unwrap();
        assert_eq!(r["result"]["isError"], true);
    }
}
