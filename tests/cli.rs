//! End-to-end tests driving the real binaries.

use std::process::Command;

#[test]
fn binaries_exist_and_print_help() {
    let out = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("clanker"));
    assert!(std::path::Path::new(env!("CARGO_BIN_EXE_clanker-ref-mcp")).exists());
}

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "clanker-cli-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A raw JSON-RPC exchange with `clanker mcp-serve` (P4 exit criterion).
#[test]
fn mcp_serve_speaks_json_rpc_over_stdio() {
    let d = tmp("serve");
    std::fs::write(
        d.join("init.lua"),
        r#"h.api.tool.define{ name = "add", description = "Add", input_schema = { a = { type = "number", required = true }, b = "number" },
             handler = function(x) return { sum = x.a + (x.b or 0) } end }
           h.api.tool.define{ name = "wait", handler = function() h.api.time.sleep(30) return "late" end }"#,
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["mcp-serve", "--config"])
        .arg(d.join("init.lua"))
        .arg("--data-dir")
        .arg(d.join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    let mut recv = || -> Value {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("bad line: {line:?}"))
    };
    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
    );
    let init = recv();
    assert_eq!(init["result"]["serverInfo"]["name"], "clanker");
    assert!(init["result"]["capabilities"]["tools"].is_object());
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let list = recv();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names[..2], ["add", "wait"]);
    assert!(
        names.contains(&"harness_schedule_add"),
        "enabled system tools are served too: {names:?}"
    );
    assert_eq!(
        list["result"]["tools"][0]["inputSchema"]["required"][0],
        "a"
    );
    // A long call that we cancel, then a normal one: only the normal one answers.
    send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"wait","arguments":{}}}),
    );
    send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}));
    send(
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"add","arguments":{"a":2,"b":40}}}),
    );
    let r = recv();
    assert_eq!(r["id"], 4, "cancelled request 3 must not be answered: {r}");
    assert_eq!(r["result"]["structuredContent"]["sum"], 42);
    assert_eq!(r["result"]["isError"], false);
    send(
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"add","arguments":{}}}),
    );
    let e = recv();
    assert_eq!(e["result"]["isError"], true);
    send(json!({"jsonrpc":"2.0","id":6,"method":"bogus"}));
    assert_eq!(recv()["error"]["code"], -32601);
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    let _ = std::fs::remove_dir_all(d);
}

/// The exchange shown in docs/MCP.md, against examples/mcp-server.lua.
#[test]
#[allow(clippy::zombie_processes)]
fn mcp_serve_example_config_matches_the_guide() {
    let d = tmp("guide");
    let mut child = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["mcp-serve", "--config"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/mcp-server.lua"
        ))
        .arg("--data-dir")
        .arg(d.join("data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |v: Value| -> Value {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
        if v.get("id").is_none() {
            return Value::Null;
        }
        loop {
            let mut line = String::new();
            out.read_line(&mut line).unwrap();
            let r: Value = serde_json::from_str(&line).unwrap();
            if r.get("id") == v.get("id") {
                return r;
            }
        }
    };
    let init = ask(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"me","version":"1"}}}),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "clanker");
    assert_eq!(init["result"]["capabilities"]["tools"]["listChanged"], true);
    ask(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = ask(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"slugify") && names.contains(&"note_get"));
    assert!(
        !names.iter().any(|n| n.starts_with("harness_")),
        "{names:?}"
    );
    let r = ask(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"slugify","arguments":{"title":"Hello, World!"}}}),
    );
    assert_eq!(r["result"]["content"][0]["text"], "hello-world");
    assert_eq!(r["result"]["isError"], false);
    let e = ask(
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"note_get","arguments":{"key":"nope"}}}),
    );
    assert_eq!(e["result"]["isError"], true);
    let u = ask(
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"nope","arguments":{}}}),
    );
    assert!(
        u["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool")
    );
    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success(), "exits when stdin closes");
    let _ = std::fs::remove_dir_all(&d);
}

/// Replay fidelity (spec §11): a run file written by the real harness, with
/// an interrupted tool call and a fired schedule; `replay --raw` reproduces
/// the stored file byte for byte, and the transcript shows every field of
/// the fired and interrupted events.
#[test]
fn replay_raw_is_byte_identical_and_transcript_shows_every_field() {
    let d = tmp("replay");
    let data = d.join("data");
    std::fs::write(
        d.join("init.lua"),
        r#"
        h.api.tool.define{ name = "slow", input_schema = { ms = "number" },
          handler = function(a) h.api.time.sleep(a.ms / 1000) return "done" end }
        h.api.handler.register("wake", function(args, schedule) end)
        local r = h.api.loop.start(function(run)
          run:user("hi")
          h.api.spawn(function() h.api.time.sleep(0.2) run:cancel() end)
          h.api.tool.call("slow", { ms = 5000 }, { run = run, call_id = "c9", source = "model" })
        end, { name = "fidelity" })
        h.api.schedule.add{ handler = "wake", delay = 0.5, run = r, args = { why = "check", n = 2 } }
        "#,
    )
    .unwrap();
    let st = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["--headless", "--linger", "1.5", "--config"])
        .arg(d.join("init.lua"))
        .arg("--data-dir")
        .arg(&data)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        st.status.success(),
        "{}",
        String::from_utf8_lossy(&st.stderr)
    );
    let runs = std::fs::read_dir(data.join("runs")).unwrap();
    let id = runs
        .flatten()
        .next()
        .unwrap()
        .file_name()
        .to_string_lossy()
        .to_string();
    let file = std::fs::read(data.join("runs").join(&id).join("conversation.jsonl")).unwrap();
    let text = String::from_utf8_lossy(&file).to_string();
    assert!(
        text.contains("\"tool.call.interrupted\"") && text.contains("\"schedule.fired\""),
        "{text}"
    );
    let replay = |flag: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_clanker"));
        c.args(["replay", &id, "--data-dir"]).arg(&data);
        if let Some(f) = flag {
            c.arg(f);
        }
        let o = c.output().unwrap();
        assert!(o.status.success());
        o.stdout
    };
    assert_eq!(
        replay(Some("--raw")),
        file,
        "replay --raw is the stored file, byte for byte"
    );
    // --events: the recorded event sequence, one normalized JSON per line;
    // the writer's lines are already in that form.
    assert_eq!(
        String::from_utf8(replay(Some("--events"))).unwrap(),
        text,
        "replay --events is the event sequence"
    );
    assert!(
        text.lines()
            .all(|l| l.contains(&format!("\"run_id\":\"{id}\"")))
    );
    let t = String::from_utf8(replay(None)).unwrap();
    let fired: Value = text
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|v| v["type"] == "schedule.fired")
        .unwrap();
    let sid = fired["data"]["schedule_id"].as_str().unwrap();
    let late = fired["data"]["late_ms"].as_i64().unwrap();
    assert_eq!(fired["data"]["handler"], "wake");
    assert_eq!(fired["data"]["args"], json!({"why": "check", "n": 2}));
    let want = format!(
        "-- schedule {sid} fired: wake({}) late {late} ms ",
        fired["data"]["args"]
    );
    assert!(t.contains(&want), "missing {want:?} in\n{t}");
    assert!(
        t.contains("↳ slow interrupted (outcome unknown) call c9 args {\"ms\":5000} "),
        "{t}"
    );
    assert!(t.contains("1 interrupted · 1 schedule fires"), "{t}");
}

#[test]
fn auth_cli_status_logout_and_grok_unofficial_gate() {
    let d = tmp("auth-cli");
    let data = d.join("data");

    // status shows both providers as not signed in
    let st = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["auth", "status"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let stdout = String::from_utf8_lossy(&st.stdout);
    assert!(stdout.contains("chatgpt: not signed in"), "{stdout}");
    assert!(
        stdout.contains("grok [unofficial]: not signed in"),
        "{stdout}"
    );

    // grok login without --unofficial must fail with clear opt-in message
    let grok = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["auth", "login", "grok"])
        .output()
        .unwrap();
    assert!(!grok.status.success());
    let stderr = String::from_utf8_lossy(&grok.stderr);
    assert!(stderr.contains("--unofficial"), "{stderr}");

    // logout when not signed in succeeds cleanly
    let lo = Command::new(env!("CARGO_BIN_EXE_clanker"))
        .args(["--data-dir"])
        .arg(&data)
        .args(["auth", "logout", "chatgpt"])
        .output()
        .unwrap();
    assert!(lo.status.success());
    assert!(String::from_utf8_lossy(&lo.stdout).contains("not signed in"));

    let _ = std::fs::remove_dir_all(d);
}
