//! Harness-level tests (one module per phase; `h.api` unit tests live next
//! to each API module).

use crate::harness::testkit::*;

// ---- P0 -------------------------------------------------------------------

#[test]
fn p0_config_loads_and_logs() {
    let o =
        run_ok("h.api.log.info('hello', 1, {a = 1}); h.api.log('plain'); h.api.log.debug('quiet')");
    assert_eq!(
        o.infos(),
        vec!["hello 1 {\"a\":1}".to_string(), "plain".into()]
    );
    let log = std::fs::read_to_string(o.data().join("logs/harness.log")).unwrap();
    assert!(log.contains("[debug] [g1] quiet"));
    assert!(
        o.events
            .iter()
            .any(|e| matches!(e, crate::harness::front::FrontEvent::Exit))
    );
}

#[test]
fn p0_syntax_errors_report_source_spans() {
    let o = run("local ok = 1\nlocal = 3\n", Script::default());
    let e = o.errors().join("\n");
    assert!(e.contains("init.lua:2:"), "{e}");
    assert!(e.contains("   2 | local = 3"), "{e}");
}

#[test]
fn p0_runtime_errors_carry_location() {
    let o = run(
        "local function f()\n  error('boom')\nend\nf()\n",
        Script::default(),
    );
    assert!(
        o.errors().join("\n").contains("init.lua:2: boom"),
        "{:?}",
        o.errors()
    );
}

#[test]
fn p0_runaway_lua_is_stopped() {
    let o = run(
        "h.api.config.set{ lua = { timeout_ms = 200 } }\nwhile true do end",
        Script::default(),
    );
    assert!(
        o.errors().join("\n").contains("without yielding"),
        "{:?}",
        o.errors()
    );
}

// ---- P1 -------------------------------------------------------------------

#[test]
fn p1_server_tools_config_normalizes_merges_and_validates() {
    run_ok(
        r#"
        h.api.config.set{ providers = { grok = {
          kind = "openai-responses", auth = "grok-oauth", unofficial = true,
          default_model = "grok-4.7", models = { "grok-4.7", "grok-4" },
          server_tools = { " x_search", "web_search", "x_search " },
        } } }
        local st = h.api.config.get("providers.grok.server_tools")
        assert(#st == 2 and st[1] == "x_search" and st[2] == "web_search", h.api.json.encode(st))
        -- Merging other fields keeps server_tools; setting it replaces the list.
        h.api.config.set{ providers = { grok = { default_model = "grok-4" } } }
        assert(#h.api.config.get("providers.grok.server_tools") == 2)
        h.api.config.set{ providers = { grok = { server_tools = { "web_search" } } } }
        st = h.api.config.get("providers.grok.server_tools")
        assert(#st == 1 and st[1] == "web_search")
        -- ChatGPT / plain Responses providers accept it too.
        h.api.config.set{ providers = { chatgpt = { kind = "openai-responses", auth = "chatgpt", server_tools = { "web_search" } } } }
        assert(h.api.config.get("providers.chatgpt.server_tools")[1] == "web_search")
        -- Empty entries are rejected and leave the previous value intact.
        local ok, err = pcall(h.api.config.set, { providers = { grok = { server_tools = { " " } } } })
        assert(not ok and tostring(err):find("server_tools entries must be non%-empty"), tostring(err))
        assert(h.api.config.get("providers.grok.server_tools")[1] == "web_search")
        -- Non-Responses providers reject it with a clear error.
        ok, err = pcall(h.api.config.set, { providers = { anth = { kind = "anthropic", server_tools = { "web_search" } } } })
        assert(not ok and tostring(err):find("only supported by kind", 1, true), tostring(err))
        ok, err = pcall(h.api.config.set, { providers = { oa = { kind = "openai", server_tools = { "web_search" } } } })
        assert(not ok and tostring(err):find("only supported", 1, true), tostring(err))
        -- Clearing: replace with a list that has other entries removed.
        h.api.config.set{ providers = { grok = { server_tools = { "x_search" } } } }
        assert(h.api.config.get("providers.grok.server_tools")[1] == "x_search")
    "#,
    );
}

#[test]
fn p1_config_set_get_validate_and_redact() {
    run_ok(
        r#"
        h.api.config.set{ providers = { mock = { kind = "openai", base_url = "http://x", api_key = "sk-secret", models = {"m1"} } },
                          default_model = "mock/m1" }
        h.api.config.set{ http = { timeout_secs = 3 } }
        local c = h.api.config.get()
        assert(c.providers.mock.api_key == "***", "key must be redacted")
        assert(h.api.config.get("default_model") == "mock/m1")
        assert(h.api.config.get("http.timeout_secs") == 3)
        local ok, err = pcall(h.api.config.set, { providers = { bad = { kind = "openai", typo = 1 } } })
        assert(not ok and tostring(err):find("typo"), tostring(err))
        assert(h.api.config.generation() == 1)
        assert(h.api.config.reloading() == false)
        assert(type(h.api.config.dir()) == "string" and type(h.api.config.data_dir()) == "string")
        assert(h.mode == "headless")
    "#,
    );
}

#[test]
fn p1_state_namespaces_update_and_lock() {
    let o = run_ok(
        r#"
        local s = h.api.state
        assert(s.get("missing", 42) == 42)
        s.set("counter", 1)
        s.set("obj", { a = { 1, 2 }, b = "x" })
        assert(s.get("obj").a[2] == 2)
        assert(table.concat(s.keys(), ",") == "counter,obj")
        local ns = s.ns("other")
        ns.set("counter", 100)
        assert(s.get("counter") == 1 and ns.get("counter") == 100)
        assert(s.update("counter", function(v) return (v or 0) + 1 end) == 2)
        s.delete("obj")
        assert(s.get("obj") == nil)
        assert(not pcall(s.set, "../escape", 1))
        assert(not pcall(s.ns, "../x"))
        -- lock serialises concurrent read-modify-write across tasks
        s.set("shared", 0)
        local function bump()
            s.lock("shared", function()
                local v = s.get("shared")
                h.api.time.sleep(0.05)
                s.set("shared", v + 1)
            end)
        end
        h.api.spawn(bump); h.api.spawn(bump); h.api.spawn(bump)
        -- re-entrant use is an error, not a deadlock
        s.lock("x", function()
            local ok, err = pcall(s.lock, "x", function() end)
            assert(not ok and tostring(err):find("re%-entrant"), tostring(err))
        end)
    "#,
    );
    let v = std::fs::read_to_string(o.data().join("state/shared.json")).unwrap();
    assert_eq!(v.trim(), "3");
    assert_eq!(
        std::fs::read_to_string(o.data().join("state/other/counter.json"))
            .unwrap()
            .trim(),
        "100"
    );
}

#[test]
fn p1_require_modules_and_cycles() {
    let o = run(
        r#"
        local m = require("mymod")
        assert(m.answer == 42)
        assert(require("mymod") == m, "cached")
        assert(require("sub.thing").name == "thing")
        assert(type(require("clanker.defaults")) == "table")
        local ok, err = pcall(require, "../etc/passwd")
        assert(not ok)
        local ok2, err2 = pcall(require, "cyc_a")
        assert(not ok2 and tostring(err2):find("circular"), tostring(err2))
        h.api.log.info("done")
    "#,
        Script {
            files: vec![
                ("lua/mymod.lua".into(), "return { answer = 42 }".into()),
                ("sub/thing.lua".into(), "return { name = 'thing' }".into()),
                ("lua/cyc_a.lua".into(), "return require('cyc_b')".into()),
                ("lua/cyc_b.lua".into(), "return require('cyc_a')".into()),
            ],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.infos(), vec!["done".to_string()]);
}

#[test]
fn p1_async_plumbing_time_json_util_secret() {
    let o = run(
        r#"
        local t0 = h.api.time.now()
        assert(h.api.time.sleep(0.05) == true)
        assert(h.api.time.now() - t0 >= 0.04)
        assert(h.api.time.iso(0):find("1970") or h.api.time.iso(0):find("1969"))
        local done = false
        h.api.spawn(function(x) h.api.time.sleep(0.01); h.api.state.set("spawned", x) end, "yes")
        local j = h.api.json.encode({ a = 1, b = { "x" } })
        assert(h.api.json.decode(j).b[1] == "x")
        assert(h.api.util.urlencode("a b&c") == "a%20b%26c")
        assert(#h.api.util.id() > 10)
        assert(h.api.util.html_to_text("<p>Hi <b>there</b></p>"):find("Hi there"))
        assert(h.api.secret.get("FROM_ENV") == "env-value")
        assert(h.api.secret.get("FROM_FILE") == "file-value")
        assert(h.api.secret.has("NOPE") == false)
    "#,
        Script {
            env: vec![("FROM_ENV".into(), "env-value".into())],
            files: vec![("secrets.toml".into(), "FROM_FILE = \"file-value\"\n".into())],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(
        std::fs::read_to_string(o.data().join("state/spawned.json"))
            .unwrap()
            .trim(),
        "\"yes\""
    );
}

#[test]
fn p1_http_is_guarded() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, _h) = rt.block_on(crate::testutil::serve(vec![crate::testutil::status(
        200,
        "{\"ok\":true}",
    )]));
    let code = format!(
        r#"
        local r, err = h.api.http.get("{url}/x")
        assert(r == nil and err:find("blocked"), "private address must be blocked: " .. tostring(err))
        local r2, err2 = h.api.http.get("file:///etc/passwd")
        assert(r2 == nil and err2 ~= nil)
        h.api.config.set{{ http = {{ allow_cidrs = {{ "127.0.0.0/8" }} }} }}
        local r3, err3 = h.api.http.get("{url}/x")
        assert(r3, tostring(err3))
        assert(r3.status == 200 and h.api.json.decode(r3.body).ok == true)
    "#
    );
    run_ok(&code);
}

#[test]
fn p1_hot_reload_rebuilds_vm_and_preserves_state() {
    use crate::harness::front::{FrontEvent, HostCmd};
    use crate::harness::host::{ConfigSource, spawn};
    let dir = temp_dir("reload");
    let cfg_dir = dir.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let init = cfg_dir.join("init.lua");
    let body = |tag: &str| {
        format!(
            "h.api.state.update('loads', function(n) return (n or 0) + 1 end)\nh.api.state.set('tag', '{tag}')\n"
        )
    };
    std::fs::write(&init, body("v1")).unwrap();
    let mut o = opts(&dir, "", &Script::default());
    o.config = ConfigSource::File(init.clone());
    o.watch = true;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let gens = rt.block_on(async move {
        let mut h = spawn(o);
        let mut gens = vec![];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(100), h.rx.recv()).await {
                Ok(Some(FrontEvent::Ready { generation, .. })) => {
                    gens.push(generation);
                    if gens.len() == 1 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                        std::fs::write(&init, body("v2")).unwrap();
                    } else {
                        break;
                    }
                }
                Ok(Some(FrontEvent::Exit)) | Ok(None) => break,
                _ => {}
            }
        }
        let _ = h.tx.send(HostCmd::Shutdown);
        let _ = h.thread.join();
        gens
    });
    assert_eq!(
        gens,
        vec![1, 2],
        "watcher should trigger exactly one reload"
    );
    let data = dir.join("data/state");
    assert_eq!(
        std::fs::read_to_string(data.join("loads.json"))
            .unwrap()
            .trim(),
        "2"
    );
    assert_eq!(
        std::fs::read_to_string(data.join("tag.json"))
            .unwrap()
            .trim(),
        "\"v2\""
    );
}

#[test]
fn p1_failed_reload_keeps_running_config() {
    use crate::harness::front::{FrontEvent, HostCmd};
    use crate::harness::host::{ConfigSource, spawn};
    let dir = temp_dir("badreload");
    let cfg_dir = dir.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let init = cfg_dir.join("init.lua");
    std::fs::write(&init, "h.api.log.info('v1')").unwrap();
    let mut o = opts(&dir, "", &Script::default());
    o.config = ConfigSource::File(init.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let evs = rt.block_on(async move {
        let mut h = spawn(o);
        let mut evs = vec![];
        let mut reloaded = false;
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), h.rx.recv()).await
        {
            if matches!(ev, FrontEvent::Ready { .. }) && !reloaded {
                std::fs::write(&init, "this is not lua").unwrap();
                let _ = h.tx.send(HostCmd::Reload);
                reloaded = true;
            }
            if let FrontEvent::Notify { text, .. } = &ev {
                if text.contains("reload failed") {
                    evs.push(ev);
                    break;
                }
            }
            evs.push(ev);
        }
        let _ = h.tx.send(HostCmd::Shutdown);
        let _ = h.thread.join();
        evs
    });
    let readies = evs
        .iter()
        .filter(|e| matches!(e, FrontEvent::Ready { .. }))
        .count();
    assert_eq!(readies, 1);
    assert!(evs.iter().any(|e| matches!(e, FrontEvent::Notify { text, .. } if text.contains("keeping the running config"))));
}

// ---- P2 -------------------------------------------------------------------

#[test]
fn p2_attach_stdio_list_call_cancel() {
    let dir = temp_dir("mcp");
    let log = dir.join("ref.log");
    let code = format!(
        r#"
        local srv = h.api.mcp.attach{{ name = "ref", transport = {{ type = "stdio", command = "{ref}", args = {{ "--log", "{log}" }} }} }}
        local names = {{}}
        for _, t in srv:tools() do table.insert(names, t.name) end
        assert(table.concat(names, ",") == "echo,add,slow,fail,count,crash", table.concat(names, ","))
        assert(srv:tools()[1].input_schema.required[1] == "text")
        local r = srv:call("echo", {{ text = "hi there" }})
        assert(r.content == "hi there" and r.is_error == false)
        local s = h.api.mcp.call("ref", "add", {{ a = 2, b = 3 }})
        assert(s.raw.structuredContent.sum == 5)
        assert(h.api.mcp.call("ref", "fail").is_error == true)
        assert(not pcall(h.api.mcp.call, "ref", "nope", {{}}))
        local l = h.api.mcp.list()
        assert(#l == 1 and l[1].name == "ref" and l[1].transport == "stdio" and l[1].alive)
        -- cooperative cancellation reaches the server as notifications/cancelled
        local t = h.api.spawn(function()
            local r = srv:call("slow", {{ ms = 5000 }})
            h.api.state.set("slow", r)
        end)
        h.api.time.sleep(0.3)
        local t0 = h.api.time.now()
        t.cancel()
        h.api.time.sleep(0.2)
        assert(not t.running())
        local slow = h.api.state.get("slow")
        assert(slow and slow.cancelled == true, h.api.json.encode(slow))
        -- the connection is still usable afterwards
        assert(srv:call("echo", {{ text = "still alive" }}).content == "still alive")
        -- the LLM can never attach: there is no tool for it, only h.api
        assert(srv:detach() == true)
        assert(#h.api.mcp.list() == 0)
        assert(not pcall(h.api.mcp.call, "ref", "echo", {{ text = "x" }}))
        local ok, err = pcall(h.api.mcp.attach, {{ name = "bad name!", transport = {{ command = "x" }} }})
        assert(not ok)
        local ok2, err2 = pcall(h.api.mcp.attach, {{ name = "missing", transport = {{ command = "/nonexistent/server" }} }})
        assert(not ok2 and tostring(err2):find("cannot start"), tostring(err2))
    "#,
        ref = ref_mcp(),
        log = log.display()
    );
    let o = run_in(&dir, &code, Script::default());
    o.assert_ok();
    let trace = std::fs::read_to_string(&log).unwrap();
    assert!(trace.contains("notifications/cancelled"), "{trace}");
    assert!(trace.contains("\"initialize\""));
}

#[test]
fn p2_reload_reuses_identical_server_and_closes_dropped_ones() {
    use crate::harness::front::{FrontEvent, HostCmd};
    use crate::harness::host::{ConfigSource, spawn};
    let dir = temp_dir("mcpreload");
    let cfg_dir = dir.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let init = cfg_dir.join("init.lua");
    let v1 = format!(
        r#"local s = h.api.mcp.attach{{ name = "ref", transport = {{ command = "{0}" }} }}
           h.api.state.set("count1", s:call("count").content)
           h.api.mcp.attach{{ name = "other", transport = {{ command = "{0}" }} }}"#,
        ref_mcp()
    );
    let v2 = format!(
        r#"local s = h.api.mcp.attach{{ name = "ref", transport = {{ command = "{0}" }} }}
           h.api.state.set("count2", s:call("count").content)
           local names = {{}}
           for _, c in h.api.mcp.list() do table.insert(names, c.name) end
           h.api.state.set("names", names)"#,
        ref_mcp()
    );
    std::fs::write(&init, v1).unwrap();
    let mut o = opts(&dir, "", &Script::default());
    o.config = ConfigSource::File(init.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let mut h = spawn(o);
        let mut readies = 0;
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_secs(10), h.rx.recv()).await
        {
            if let FrontEvent::Ready { .. } = ev {
                readies += 1;
                if readies == 1 {
                    std::fs::write(&init, &v2).unwrap();
                    let _ = h.tx.send(HostCmd::Reload);
                } else {
                    break;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let _ = h.tx.send(HostCmd::Shutdown);
        let _ = h.thread.join();
    });
    let st = dir.join("data/state");
    assert_eq!(
        std::fs::read_to_string(st.join("count1.json"))
            .unwrap()
            .trim(),
        "\"1\""
    );
    // Same process across the reload: the per-process counter kept going.
    assert_eq!(
        std::fs::read_to_string(st.join("count2.json"))
            .unwrap()
            .trim(),
        "\"2\""
    );
    // "other" was closed because v2 no longer attaches it (checked after activation).
    let names = std::fs::read_to_string(st.join("names.json")).unwrap();
    assert!(names.contains("ref"));
    let log = std::fs::read_to_string(dir.join("data/logs/harness.log")).unwrap();
    assert!(
        log.contains("mcp other: detached (no longer in config)"),
        "{log}"
    );
    assert!(!log.contains("mcp ref: detached"));
}

// ---- P3 -------------------------------------------------------------------

use crate::harness::events::EventBody;
use crate::testutil::{oa_text, serve, slow_sse, sse};

/// A mock provider config + a minimal chat loop driven by the input hook.
fn chat_config(url: &str, start: &str) -> String {
    format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "test-key", models = {{ "m1" }} }} }},
                          default_model = "mock/m1" }}
        local function loop(run)
            while true do
                local msg = run:receive()
                if msg == nil then return end
                run:user(msg)
                local resp = h.api.model.request{{ run = run, system = "be brief", messages = run:messages() }}
                h.api.state.set("last", {{ text = resp.text, interrupted = resp.interrupted or false, error = resp.error }})
            end
        end
        local chat = h.api.loop.start({start})
        h.api.hook.on("input", function(text)
            if text == "slow" then
                h.api.spawn(function() h.api.time.sleep(0.4); chat:cancel() end)
            end
            chat:send(text)
        end)
    "#
    )
}

fn sse_body(parts: &[&str]) -> String {
    oa_text(parts)
}

#[test]
fn p3_interrupt_mid_generation_then_resume() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let slow_parts: Vec<String> = (0..40).map(|i| format!("w{i} ")).collect();
    let slow_refs: Vec<&str> = slow_parts.iter().map(String::as_str).collect();
    let (url, reqs) = rt.block_on(serve(vec![
        slow_sse(&sse_body(&slow_refs), 50),
        sse(&sse_body(&["Second ", "answer."])),
        sse(&sse_body(&["Third ", "answer."])),
    ]));
    let dir = temp_dir("p3");
    // Process 1: interrupt the first reply, then ask again.
    let o = run_in(
        &dir,
        &chat_config(&url, "loop, { name = 'p3 chat' }"),
        Script {
            inputs: vec!["slow".into(), "again".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let ids = o.run_ids();
    assert_eq!(ids.len(), 1);
    // model.delta batches (spec §6): together they are exactly the streamed
    // text, recorded before the interruption.
    let all = o.run_events_all(&ids[0]);
    let mut streamed = String::new();
    for e in &all {
        match &e.body {
            EventBody::ModelDelta { text } => streamed.push_str(text),
            EventBody::ModelInterrupted { partial, .. } => {
                assert_eq!(&streamed, partial, "deltas before the interruption");
                break;
            }
            _ => {}
        }
    }
    assert!(!streamed.is_empty());
    let evs = o.run_events(&ids[0]);
    let types: Vec<String> = evs.iter().map(|e| e.body.type_name()).collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.interrupted",
            "user.message",
            "model.request",
            "model.response",
            "run.stopped"
        ],
        "{types:?}"
    );
    let partial = match &evs[3].body {
        EventBody::ModelInterrupted { partial, .. } => partial.clone(),
        _ => unreachable!(),
    };
    assert!(
        partial.starts_with("w0 ") && !partial.contains("w39"),
        "partial: {partial}"
    );
    assert!(matches!(&evs[7].body, EventBody::RunStopped { reason } if reason == "shutdown"));
    // Deltas streamed to the frontend while generating.
    assert!(o.events.iter().any(
        |e| matches!(e, crate::harness::front::FrontEvent::Delta { text, .. } if text == "w0 ")
    ));

    // Process 2 (a restart): resume the same run; history includes the interruption.
    let o2 = run_in(
        &dir,
        &chat_config(&url, "loop, { run = 'last' }"),
        Script {
            inputs: vec!["third".into()],
            ..Default::default()
        },
    );
    o2.assert_ok();
    assert_eq!(o2.run_ids(), ids, "resume must not create a new run");
    let evs2 = o2.run_events(&ids[0]);
    let tail: Vec<String> = evs2[8..].iter().map(|e| e.body.type_name()).collect();
    assert_eq!(
        tail,
        [
            "run.resumed",
            "user.message",
            "model.request",
            "model.response",
            "run.stopped"
        ]
    );
    drop(o2);
    let reqs = rt.block_on(reqs).unwrap();
    assert_eq!(reqs.len(), 3);
    // The second request sees the interruption...
    assert!(reqs[1].contains("[interrupted by the user]"), "{}", reqs[1]);
    assert!(reqs[1].contains("w0 w1"));
    // ...and the resumed third request carries the whole history.
    assert!(
        reqs[2].contains("Second answer.")
            && reqs[2].contains("\"slow\"")
            && reqs[2].contains("\"third\"")
    );
    assert!(reqs[2].contains("be brief"));
    assert!(
        reqs[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer test-key")
    );
}

#[test]
fn p3_model_errors_are_recorded_not_fatal() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, _r) = rt.block_on(serve(vec![crate::testutil::status(
        401,
        r#"{"error":{"message":"bad key"}}"#,
    )]));
    let o = run(
        &chat_config(&url, "loop"),
        Script {
            inputs: vec!["hi".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let id = &o.run_ids()[0];
    let evs = o.run_events(id);
    assert!(evs.iter().any(
        |e| matches!(&e.body, EventBody::ModelError { error, .. } if error.contains("bad key"))
    ));
    let last = std::fs::read_to_string(o.data().join("state/last.json")).unwrap();
    assert!(last.contains("bad key"));
}

#[test]
fn p3_loop_and_run_api() {
    run_ok(
        r#"
        h.api.config.set{ providers = { a = { kind = "anthropic", models = { "claude-x" } }, o = { kind = "openai", default_model = "gpt-y" } },
                          default_model = "o" }
        assert(h.api.model.default() == "o/gpt-y")
        assert(h.api.model.resolve("a") == "a/claude-x")
        assert(h.api.model.resolve("claude-x") == "a/claude-x")
        assert(h.api.model.resolve("o/other") == "o/other")
        assert(not pcall(h.api.model.resolve, "nope/x"))
        assert(#h.api.model.list() == 2 and h.api.model.list()[1].kind == "anthropic")

        -- a loop that echoes input into its own conversation file
        local seen = {}
        local r = h.api.loop.start{ name = "echo", meta = { model = "a/claude-x" }, fn = function(run)
            assert(h.api.run.current().id == run.id)
            while true do
                local m = run:receive()
                if not m then return end
                run:user(m)
                run:note("got " .. m)
                run:append("x.metric", { n = #m })
            end
        end }
        assert(r.id and r:status() ~= "stopped")
        assert(r:meta().model == "a/claude-x" and r:meta().name == "echo")
        r:set_meta("name", "renamed")
        -- the table form sets several fields; nil removes one
        r:set_meta{ topic = "tests", owner = "me" }
        assert(r:meta().topic == "tests" and r:meta().owner == "me" and r:meta().name == "renamed")
        r:set_meta("owner", nil)
        assert(r:meta().owner == nil)
        assert(not pcall(r.set_meta, r, "id", "x"), "id is read-only")
        r:send("hello"); r:send("world")
        h.api.time.sleep(0.05)
        local users = r:events{ types = { "user.message" } }
        assert(#users == 2 and users[2].data.text == "world", h.api.json.encode(users))
        local msgs = r:messages()
        assert(#msgs == 2 and msgs[1].role == "user" and msgs[1].content == "hello")
        assert(r:state().get("k") == nil); r:state().set("k", 1); assert(r:state().get("k") == 1)
        assert(#h.api.run.active() == 1)
        assert(not pcall(h.api.loop.start, function() end, { run = r.id }), "second loop on an active run needs takeover")
        r:stop()
        r:wait()
        assert(r:status() == "stopped")
        assert(#h.api.run.active() == 0)
        local list = h.api.run.list()
        assert(list[1].name == "renamed" and list[1].status == "stopped")
        assert(h.api.run.open("renamed").id == r.id)
        -- restart the same run with a different loop: takeover not needed now
        local r2 = h.api.loop.start(function(run) return end, { run = r.id })
        r2:wait()
        local tail = r2:events{ since = 0, types = { "run.resumed", "run.stopped" } }
        assert(#tail == 3, #tail) -- stopped, resumed, stopped
        assert(tail[3].data.reason == "returned")
        h.api.run.delete(r.id)
        assert(#h.api.run.list() == 0)
        assert(h.api.cancel.requested() == false)
        assert(pcall(h.api.cancel.check))
    "#,
    );
}

#[test]
fn p3_takeover_hands_a_run_to_a_new_loop() {
    run_ok(
        r#"
        local a = h.api.loop.start(function(run)
            while run:receive() do end
        end, { name = "t" })
        h.api.time.sleep(0.02)
        local b = h.api.loop.start(function(run)
            local m = run:receive()
            run:user("b got " .. m)
        end, { run = a.id, takeover = true })
        b:send("x")
        b:wait()
        local u = b:events{ types = { "user.message" } }
        assert(u[1].data.text == "b got x")
    "#,
    );
}

// ---- P4 -------------------------------------------------------------------

#[test]
fn p4_tool_define_schema_call_and_error_mapping() {
    run_ok(
        r#"
        h.api.system_tools.configure{ all = false }
        h.api.tool.define{ name = "weather", description = "Weather for a city",
            input_schema = { city = { type = "string", required = true, description = "City" }, days = "integer" },
            handler = function(args, ctx) return { city = args.city, days = args.days or 1, source = ctx.source } end }
        h.api.tool.define{ name = "raw", description = "raw schema",
            input_schema = { type = "object", properties = { q = { type = "string" } }, required = { "q" } },
            handler = function(args) return "q=" .. args.q end }
        h.api.tool.define{ name = "json_schema", input_schema = '{"type":"object","properties":{"n":{"type":"number"}}}',
            handler = function(args) return nil end }
        h.api.tool.define{ name = "boom", handler = function() error("kaboom") end }
        h.api.tool.define{ name = "hidden", model_visible = false, handler = function() return true end }

        local w = h.api.tool.get("weather")
        assert(w.kind == "domain" and w.input_schema.type == "object")
        assert(w.input_schema.required[1] == "city" and w.input_schema.properties.days.type == "integer")
        assert(w.input_schema.properties.city.description == "City")
        assert(h.api.tool.get("json_schema").input_schema.properties.n.type == "number")

        local r = h.api.tool.call("weather", { city = "Pune" })
        assert(not r.is_error and r.data.city == "Pune" and r.data.days == 1 and r.data.source == "config", r.content)
        assert(h.api.json.decode(r.content).city == "Pune")
        assert(h.api.tool.call("raw", { q = "x" }).content == "q=x")
        assert(h.api.tool.call("json_schema", {}).content == "")
        local e1 = h.api.tool.call("weather", {})
        assert(e1.is_error and e1.content:find("missing required argument 'city'"), e1.content)
        local e2 = h.api.tool.call("weather", { city = 5 })
        assert(e2.is_error and e2.content:find("must be of type string"), e2.content)
        local e3 = h.api.tool.call("boom", {})
        assert(e3.is_error and e3.content:find("kaboom"), e3.content)
        local e4 = h.api.tool.call("nope", {})
        assert(e4.is_error and e4.content:find("unknown tool"))

        assert(not pcall(h.api.tool.define, { name = "harness_x", handler = function() end }), "reserved prefix")
        assert(not pcall(h.api.tool.define, { name = "bad name", handler = function() end }))
        assert(not pcall(h.api.tool.define, { name = "nohandler" }))
        assert(not pcall(h.api.tool.define, { name = "notobj", input_schema = { type = "string" }, handler = print }))

        local names = {}
        for _, t in h.api.tool.list{ model_visible = true } do table.insert(names, t.name) end
        assert(table.concat(names, ",") == "boom,json_schema,raw,weather", table.concat(names, ","))
        assert(h.api.tool.remove("boom") and h.api.tool.get("boom") == nil)
        assert(h.api.tool.schema({ a = "number" }).properties.a.type == "number")
        assert(h.api.tool.enabled() == true and h.api.tool.enabled(false) == false and h.api.tool.enabled(true))
    "#,
    );
}

#[test]
fn p4_mcp_tools_exposed_into_the_registry() {
    let code = format!(
        r#"
        h.api.mcp.attach{{ name = "ref", transport = {{ command = "{}" }}, expose = {{ "echo", "add" }}, prefix = "r" }}
        local t = h.api.tool.get("r_echo")
        assert(t and t.kind == "mcp" and t.origin == "mcp:ref")
        assert(h.api.tool.get("r_slow") == nil)
        assert(h.api.tool.call("r_echo", {{ text = "via registry" }}).content == "via registry")
        assert(h.api.tool.call("r_add", {{ a = 1, b = 2 }}).data.sum == 3)
        assert(not pcall(h.api.mcp.attach, {{ name = "ref2", transport = {{ command = "{0}" }}, expose = {{ "nope" }} }}))
        h.api.mcp.detach("ref")
        assert(h.api.tool.get("r_echo") == nil)
    "#,
        ref_mcp()
    );
    run_ok(&code);
}

#[test]
fn p4_model_calls_a_lua_tool() {
    use crate::testutil::oa_tools;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&oa_tools(&[("call_1", "weather", r#"{"city":"Pune"}"#)])),
        sse(&oa_text(&["It is ", "sunny."])),
    ]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }} }}
        h.api.tool.define{{ name = "weather", description = "Weather for a city",
            input_schema = {{ city = {{ type = "string", required = true }} }},
            handler = function(args, ctx) return "sunny in " .. args.city .. " (run " .. tostring(ctx.run ~= nil) .. ")" end }}
        local chat = h.api.loop.start(function(run)
            while true do
                local m = run:receive(); if not m then return end
                run:user(m)
                for _ = 1, 4 do
                    local resp = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
                    if #resp.tool_calls == 0 then break end
                    for _, c in resp.tool_calls do
                        h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id, source = "model" }})
                    end
                end
            end
        end)
        h.api.hook.on("input", function(t) chat:send(t) end)
    "#
    );
    let o = run(
        &code,
        Script {
            inputs: vec!["weather in Pune?".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let id = &o.run_ids()[0];
    let types: Vec<String> = o
        .run_events(id)
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.response",
            "tool.call",
            "tool.result",
            "model.request",
            "model.response",
            "run.stopped"
        ]
    );
    let reqs = rt.block_on(reqs).unwrap();
    assert!(
        reqs[0].contains("\"name\":\"weather\""),
        "tools offered: {}",
        reqs[0]
    );
    assert!(reqs[1].contains("sunny in Pune (run true)"), "{}", reqs[1]);
    assert!(reqs[1].contains("\"tool_call_id\":\"call_1\""));
}

#[test]
fn p4_lua_tools_served_to_an_external_mcp_client() {
    // The served config: one Lua domain tool.
    let dir = temp_dir("serve");
    let served = dir.join("served");
    std::fs::create_dir_all(&served).unwrap();
    std::fs::write(
        served.join("init.lua"),
        r#"h.api.system_tools.configure{ all = false }
           h.api.tool.define{ name = "shout", description = "Upper-case text",
             input_schema = { text = { type = "string", required = true } },
             handler = function(a) return string.upper(a.text) end }
           h.api.tool.define{ name = "secret_internal", model_visible = false, handler = function() return "x" end }"#,
    )
    .unwrap();
    // The client config: attach `clanker mcp-serve` as a stdio MCP server.
    let code = format!(
        r#"
        local s = h.api.mcp.attach{{ name = "clanker", transport = {{ command = "{bin}",
            args = {{ "mcp-serve", "--config", "{cfg}", "--data-dir", "{data}" }} }} }}
        local names = {{}}
        for _, t in s:tools() do table.insert(names, t.name) end
        assert(table.concat(names, ",") == "shout", table.concat(names, ","))
        local r = s:call("shout", {{ text = "hello mcp" }})
        assert(r.content == "HELLO MCP" and not r.is_error, r.content)
        local e = s:call("shout", {{}})
        assert(e.is_error and e.content:find("missing required"), e.content)
        assert(s:call("secret_internal", {{}}).is_error, "non-visible tools are not served")
    "#,
        bin = bin_path("clanker"),
        cfg = served.join("init.lua").display(),
        data = dir.join("served-data").display()
    );
    run_in(&dir, &code, Script::default()).assert_ok();
}

// ---- P5 -------------------------------------------------------------------

#[test]
fn p5_tool_hooks_transform_cancel_and_rewrite() {
    let o = run(
        r#"
        local seen = {}
        h.api.tool.define{ name = "echo", input_schema = { text = "string" }, handler = function(a) return a.text or "" end }
        h.api.tool.define{ name = "danger", handler = function() seen.danger_ran = true return "ran" end }
        -- priority: higher first
        h.api.hook.on("pre_tool_call", function(call) table.insert(seen, "low:" .. call.name) end, { priority = 1 })
        h.api.hook.on("pre_tool_call", function(call)
            table.insert(seen, "high:" .. call.name)
            if call.name == "danger" then return { cancel = "policy says no" } end
            if call.name == "echo" then
                call.args.text = "[" .. call.args.text .. "]"   -- transform args
                return call
            end
        end, { priority = 10 })
        local post = h.api.hook.on("post_tool_call", function(res, call)
            if call.name == "echo" then return { content = res.content .. "!", data = { rewritten = true } } end
        end)

        local r = h.api.tool.call("echo", { text = "hi" })
        assert(r.content == "[hi]!" and r.data.rewritten, r.content)
        assert(seen[1] == "high:echo" and seen[2] == "low:echo", table.concat(seen, ","))
        local d = h.api.tool.call("danger", {})
        assert(d.is_error and d.content:find("policy says no") and not seen.danger_ran, d.content)
        -- false also cancels; hooks can be removed
        local deny = h.api.hook.on("pre_tool_call", function() return false end, { priority = 100 })
        assert(h.api.tool.call("echo", { text = "x" }).is_error)
        h.api.hook.off(deny)
        h.api.hook.off(post)
        assert(h.api.tool.call("echo", { text = "x" }).content == "[x]")
        -- a hook that errors is logged, recorded and skipped (spec §7.5) ...
        local bad = h.api.hook.on("pre_tool_call", function() error("hook broke") end, { priority = 50 })
        local b = h.api.tool.call("echo", { text = "x" })
        assert(not b.is_error and b.content == "[x]", b.content)
        h.api.hook.off(bad)
        -- ... unless it is fatal: then the call is aborted
        local fat = h.api.hook.on("pre_tool_call", function() error("fatal broke") end, { priority = 50, fatal = true })
        local okf, ferr = pcall(h.api.tool.call, "echo", { text = "x" })
        assert(not okf and tostring(ferr):find("fatal broke"), tostring(ferr))
        h.api.hook.off(fat)
        local n = 0
        for _, hk in h.api.hook.list("pre_tool_call") do n += 1 end
        assert(n == 2, "two pre_tool_call hooks left, got " .. n)
        h.api.state.set("done", true)
    "#,
        Script::default(),
    );
    let errs = o.errors();
    assert_eq!(errs.len(), 2, "{errs:#?}");
    assert!(errs[0].contains("hook broke"), "{errs:#?}");
    assert!(errs[1].contains("fatal broke"), "{errs:#?}");
    assert_eq!(o.json("state/done.json"), serde_json::json!(true));
}

#[test]
fn p5_model_hooks_and_tool_interruption() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&crate::testutil::oa_tools(&[("c1", "slow", "{}")])),
        sse(&oa_text(&["original"])),
    ]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }} }}
        h.api.tool.define{{ name = "slow", handler = function() h.api.time.sleep(10) return "finished" end }}
        h.api.hook.on("pre_model_request", function(req)
            req.system = "HOOKED SYSTEM PROMPT"
            return req
        end)
        h.api.hook.on("post_model_response", function(resp)
            if resp.text ~= "" then resp.text = resp.text .. " (post)" end
            return resp
        end)
        h.api.hook.on("on_interrupt", function(info)
            h.api.state.set("interrupt", {{ kind = info.kind, tool = info.tool, outcome = info.outcome }})
        end)
        local chat
        chat = h.api.loop.start(function(run)
            local m = run:receive()
            run:user(m)
            local r1 = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
            h.api.spawn(function() h.api.time.sleep(0.2) chat:cancel() end)
            for _, c in r1.tool_calls do
                local out = h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id }})
                h.api.state.set("tool_out", {{ content = out.content, cancelled = out.cancelled }})
            end
            -- cancellation covers the whole turn until the loop next receives
            h.api.state.set("requested", h.api.cancel.requested())
            run:user(run:receive())
            local r2 = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
            h.api.state.set("final", r2.text)
        end)
        h.api.hook.on("input", function(t) chat:send(t) end)
    "#
    );
    let o = run(
        &code,
        Script {
            inputs: vec!["go".into(), "again".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let id = &o.run_ids()[0];
    let types: Vec<String> = o
        .run_events(id)
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "hook.fired",
            "model.request",
            "hook.fired",
            "model.response",
            "tool.call",
            "tool.call.interrupted",
            "hook.fired",
            "user.message",
            "hook.fired",
            "model.request",
            "hook.fired",
            "model.response",
            "run.stopped"
        ]
    );
    assert_eq!(o.json("state/requested.json"), true);
    let ev = o.run_events(id);
    assert!(
        matches!(&ev[7].body, EventBody::ToolCallInterrupted { outcome, args, .. } if outcome == "unknown" && *args == serde_json::json!({}))
    );
    // Hook effects are recorded: the system prompt rewrite …
    match &ev[2].body {
        EventBody::HookFired {
            event,
            effect,
            after,
            ..
        } => {
            assert_eq!(
                (event.as_str(), effect.as_str()),
                ("pre_model_request", "transformed")
            );
            assert_eq!(after["system"], "HOOKED SYSTEM PROMPT");
        }
        other => panic!("{other:?}"),
    }
    // … an observe-only on_interrupt is a no-op …
    assert!(
        matches!(&ev[8].body, EventBody::HookFired { event, effect, .. } if event == "on_interrupt" && effect == "no-op")
    );
    // … and the post_model_response rewrite is what the file keeps, with
    // the original beside it.
    match &ev[13].body {
        EventBody::ModelResponse { text, original, .. } => {
            assert_eq!(text, "original (post)");
            assert_eq!(original.as_ref().unwrap()["text"], "original");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(o.json("state/interrupt.json")["outcome"], "unknown");
    assert_eq!(o.json("state/interrupt.json")["tool"], "slow");
    assert_eq!(o.json("state/tool_out.json")["cancelled"], true);
    assert_eq!(o.json("state/final.json"), "original (post)");
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains("HOOKED SYSTEM PROMPT"));
    assert!(
        reqs[1].contains("tool call interrupted: outcome unknown"),
        "{}",
        reqs[1]
    );
}

// ---- P6 -------------------------------------------------------------------

#[test]
fn p6_schedule_api_fires_and_detects_orphans() {
    let o = run(
        r#"
        h.api.handler.register("tick", function(args, c)
            local n = (h.api.state.get("ticks") or 0) + 1
            h.api.state.set("ticks", n)
            h.api.state.set("last", { args = args, same = args.n == c.args.n, schedule = c.schedule_id, late = c.late_ms >= 0, run = c.run })
        end, { description = "count" })
        h.api.handler.register("doomed", function() end)
        local id = h.api.schedule.add{ handler = "tick", delay = 0.2, args = { n = 1 } }
        assert(h.api.schedule.get(id).handler == "tick")
        -- idempotent ids: configs re-run on every start and reload
        local fixed = h.api.schedule.add{ id = "daily", handler = "tick", delay = 3600 }
        assert(fixed == "daily" and h.api.schedule.add{ id = "daily", handler = "tick", delay = 7200 } == "daily")
        assert(h.api.schedule.get("daily").due < h.api.time.now() + 3700, "not replaced without replace=true")
        assert(h.api.schedule.cancel("daily") and not h.api.schedule.cancel("daily"))
        assert(not pcall(h.api.schedule.add, { handler = "missing", delay = 1 }))
        assert(not pcall(h.api.schedule.add, { handler = "tick", every = 0.1 }))
        local hits = 0
        h.api.hook.on("schedule_fire", function(c) hits += 1; h.api.state.set("hook_hits", hits) end)
        -- an orphan: its handler goes away
        h.api.schedule.add{ id = "orphan1", handler = "doomed", delay = 0 }
        h.api.handler.unregister("doomed")
        local n = 0
        for _, s in h.api.schedule.list() do n += 1 end
        assert(n == 2, "two pending, got " .. n)
        -- the list flags it (and only it)
        assert(h.api.schedule.get("orphan1").orphan == true)
        assert(h.api.schedule.get(id).orphan == false)
    "#,
        Script {
            linger: std::time::Duration::from_millis(900),
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.json("state/ticks.json"), 1);
    assert_eq!(o.json("state/hook_hits.json"), 1);
    assert_eq!(o.json("state/last.json")["args"]["n"], 1);
    assert!(
        o.notices(crate::harness::front::Level::Warn)
            .iter()
            .any(|n| n.contains("orphan schedule orphan1")),
        "{:?}",
        o.notices(crate::harness::front::Level::Warn)
    );
    assert!(
        o.json("schedules.json")["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "orphan1"),
        "orphans are kept"
    );
}

#[test]
fn p6_system_tools_configure_and_scope() {
    run_ok(
        r#"
        h.api.handler.register("remind", function() end, { model_schedulable = true, description = "remind",
            args_schema = { text = { type = "string", required = true } } })
        h.api.handler.register("private", function() end)
        local names = {}
        for _, t in h.api.tool.list() do table.insert(names, t.name) end
        assert(#names == 9 and names[1]:sub(1, 8) == "harness_", table.concat(names, ","))
        assert(h.api.tool.get("harness_schedule_add").kind == "system")

        local r = h.api.tool.call("harness_schedule_add", { handler = "private", delay_seconds = 5 })
        assert(r.is_error and r.content:find("not model%-schedulable"), r.content)
        r = h.api.tool.call("harness_schedule_add", { handler = "remind", delay_seconds = 5 })
        assert(r.is_error and r.content:find("missing required argument 'text'"), r.content)
        r = h.api.tool.call("harness_schedule_add", { handler = "remind", delay_seconds = 5, every_seconds = 5, args = { text = "x" } })
        assert(r.is_error and r.content:find("at least 60"), r.content)
        r = h.api.tool.call("harness_schedule_add", { handler = "remind", at = "2099-01-01T00:00:00+05:30", args = { text = "x" } })
        assert(r.is_error and r.content:find("a year"), r.content)
        r = h.api.tool.call("harness_schedule_add", { handler = "remind", delay_seconds = 600, args = { text = "x" } })
        assert(not r.is_error and r.data.handler == "remind" and r.data.source == "model", r.content)
        local listed = h.api.tool.call("harness_schedule_list", {}).data
        assert(#listed == 1 and listed[1].id == r.data.id)
        h.api.schedule.add{ id = "cfg", handler = "private", delay = 600 }
        assert(#h.api.tool.call("harness_schedule_list", {}).data == 1, "config-private schedules are hidden")
        assert(h.api.tool.call("harness_schedule_cancel", { id = "cfg" }).is_error)
        assert(not h.api.tool.call("harness_schedule_cancel", { id = r.data.id }).is_error)
        local hl = h.api.tool.call("harness_handler_list", {}).data
        assert(#hl == 1 and hl[1].name == "remind")

        local ss = h.api.tool.call("harness_state_set", { key = "note", value = { a = 1 } })
        assert(not ss.is_error, ss.content)
        assert(h.api.tool.call("harness_state_get", { key = "note" }).data.value.a == 1)
        assert(h.api.state.ns("model").get("note").a == 1, "model notes live in state ns 'model'")
        assert(h.api.state.get("note") == nil, "and nowhere else")
        assert(h.api.tool.call("harness_state_get", { key = "../x" }).is_error)
        assert(h.api.tool.call("harness_time_now", {}).data.unix > 0)

        -- the handler parameter is an enum of the model-schedulable handlers,
        -- and follows registration
        local en = h.api.tool.get("harness_schedule_add").input_schema.properties.handler.enum
        assert(#en == 1 and en[1] == "remind", h.api.json.encode(en))
        h.api.handler.register("later", function() end, { model_schedulable = true })
        en = h.api.tool.get("harness_schedule_add").input_schema.properties.handler.enum
        assert(#en == 2 and en[1] == "later" and en[2] == "remind", h.api.json.encode(en))
        h.api.handler.unregister("later")

        local other = h.api.loop.start(function(run) run:user("hello there") end, { name = "other" })
        local reader = h.api.loop.start(function(run) run:user("reader") end, { name = "reader" })
        h.api.time.sleep(0.05)
        -- harness_run_read is scoped: own run, or runs shared with it (security)
        local denied = h.api.tool.call("harness_run_read", { run = "other" }, { run = reader })
        assert(denied.is_error and denied.content:find("not shared"), denied.content)
        assert(h.api.tool.call("harness_run_read", { run = "other" }).is_error, "no run: nothing readable")
        local own = h.api.tool.call("harness_run_read", { run = "reader" }, { run = reader })
        assert(not own.is_error and own.data.messages[1].text == "reader", own.content)
        reader:share(other)
        assert(reader:shared()[1] == other:meta().id)
        local rr = h.api.tool.call("harness_run_read", { run = "other" }, { run = reader }).data
        assert(rr.messages[1].text == "hello there", h.api.json.encode(rr))
        local rl = h.api.tool.call("harness_run_list", {}, { run = reader }).data
        assert(#rl == 2)
        for _, x in rl do assert(x.readable == true) end
        reader:unshare(other)
        assert(h.api.tool.call("harness_run_read", { run = "other" }, { run = reader }).is_error)
        assert(#reader:shared() == 0)

        -- harness_schedule_cancel only cancels what this run's model created
        local mine = h.api.tool.call("harness_schedule_add", { handler = "remind", delay_seconds = 600, args = { text = "a" } }, { run = reader }).data
        local theirs = h.api.tool.call("harness_schedule_add", { handler = "remind", delay_seconds = 600, args = { text = "b" } }, { run = other }).data
        local c1 = h.api.tool.call("harness_schedule_cancel", { id = theirs.id }, { run = reader })
        assert(c1.is_error and c1.content:find("only cancel your own"), c1.content)
        assert(h.api.schedule.get(theirs.id) ~= nil)
        assert(not h.api.tool.call("harness_schedule_cancel", { id = mine.id }, { run = reader }).is_error)
        assert(h.api.schedule.get(mine.id) == nil)
        h.api.schedule.cancel(theirs.id)

        -- harness_state_get: the whole state/ area, read-only, minus secrets
        h.api.state.set("shared_fact", 42)
        h.api.state.set("api_token", "s3cret")
        h.api.state.ns("notes").set("topic", "x")
        reader:state().set("progress", 3)
        local all = h.api.tool.call("harness_state_get", {}, { run = reader }).data.namespaces
        assert(table.find(all.global, "shared_fact") and not table.find(all.global, "api_token"), h.api.json.encode(all))
        assert(all.notes[1] == "topic" and all.model[1] == "note" and all.run[1] == "progress", h.api.json.encode(all))
        assert(h.api.tool.call("harness_state_get", { key = "global/shared_fact" }).data.value == 42)
        assert(h.api.tool.call("harness_state_get", { key = "notes/topic" }).data.value == "x")
        assert(h.api.tool.call("harness_state_get", { key = "run/progress" }, { run = reader }).data.value == 3)
        local sec = h.api.tool.call("harness_state_get", { key = "global/api_token" })
        assert(sec.is_error and sec.content:find("secret"), sec.content)
        assert(h.api.tool.call("harness_state_get", { key = "../../config/secrets" }).is_error)

        h.api.system_tools.configure{ schedule_add = false, harness_run_read = false }
        assert(h.api.tool.get("harness_schedule_add") == nil and h.api.tool.get("harness_run_read") == nil)
        assert(h.api.tool.call("harness_run_read", { run = "other" }, { run = reader }).is_error)
        h.api.system_tools.configure{ all = false }
        assert(#h.api.tool.list() == 0)
        h.api.system_tools.configure{ all = false, time_now = true }
        assert(#h.api.tool.list() == 1)
        assert(not pcall(h.api.system_tools.configure, { shell = true }))
        local enabled = 0
        for _, t in h.api.system_tools.list() do if t.enabled then enabled += 1 end end
        assert(enabled == 1)
    "#,
    );
}

/// P6 exit: a config with zero domain tools; the model schedules a wakeup
/// through a system tool; the process restarts; the wakeup fires and the
/// handler resumes the run.
#[test]
fn p6_model_schedules_wakeup_survives_restart_and_resumes_run() {
    use crate::testutil::oa_tools;
    let dir = temp_dir("p6restart");
    let config = |url: &str| {
        format!(
            r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }} }}
        local function turn(run)
            for _ = 1, 4 do
                local resp = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
                if #resp.tool_calls == 0 then return end
                for _, c in resp.tool_calls do
                    h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id, source = "model" }})
                end
            end
        end
        h.api.handler.register("remind", function(args, schedule)
            -- Q6: the run is stopped when this fires; the handler decides.
            h.api.loop.start{{ run = schedule.run, takeover = true, fn = function(run)
                run:note("reminder: " .. args.text)
                turn(run)
            end }}
        end, {{ model_schedulable = true, description = "Wake the conversation up later",
                args_schema = {{ text = {{ type = "string", required = true }} }} }})
        local chat = h.api.loop.start(function(run)
            while true do
                local m = run:receive(); if not m then return end
                run:user(m); turn(run)
            end
        end, {{ name = "chat" }})
        h.api.hook.on("input", function(t) chat:send(t) end)
    "#
        )
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url1, reqs1) = rt.block_on(serve(vec![
        sse(&oa_tools(&[(
            "c1",
            "harness_schedule_add",
            r#"{"handler":"remind","delay_seconds":1,"args":{"text":"stretch"}}"#,
        )])),
        sse(&oa_text(&["Scheduled."])),
    ]));
    let o1 = run_in(
        &dir,
        &config(&url1),
        Script {
            inputs: vec!["remind me to stretch in a second".into()],
            ..Default::default()
        },
    );
    o1.assert_ok();
    let run_id = o1.run_ids()[0].clone();
    let reqs1 = rt.block_on(reqs1).unwrap();
    assert!(reqs1[0].contains("harness_schedule_add"));
    assert!(reqs1[0].contains("harness_handler_list"));
    let pending = o1.json("schedules.json")["schedules"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(pending, 1, "the schedule is durable");
    std::thread::sleep(std::time::Duration::from_millis(1100));

    // "Restart": a new host process-equivalent on the same data dir.
    let (url2, reqs2) = rt.block_on(serve(vec![sse(&oa_text(&["Time to stretch!"]))]));
    let o2 = run_in(
        &dir,
        &config(&url2),
        Script {
            linger: std::time::Duration::from_millis(300),
            ..Default::default()
        },
    );
    o2.assert_ok();
    let types: Vec<String> = o2
        .run_events(&run_id)
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.response",
            "tool.call",
            "schedule.registered",
            "tool.result",
            "model.request",
            "model.response",
            "run.stopped",
            "schedule.fired",
            "run.resumed",
            "notice",
            "model.request",
            "model.response",
            "run.stopped",
        ]
    );
    let ev = o2.run_events(&run_id);
    assert!(
        matches!(&ev[10].body, EventBody::ScheduleFired { handler, late_ms, .. } if handler == "remind" && *late_ms >= 0)
    );
    assert!(
        matches!(&ev[5].body, EventBody::ScheduleRegistered { handler, source, every_ms: None, .. } if handler == "remind" && source == "model")
    );
    assert_eq!(
        o2.json("schedules.json")["schedules"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "one-shot removed"
    );
    let reqs2 = rt.block_on(reqs2).unwrap();
    assert!(
        reqs2[0].contains("Scheduled."),
        "resumed run sees its history: {}",
        reqs2[0]
    );
}

// ---- h.api.ui (Q4) -----------------------------------------------------------

fn last<T>(
    ops: &[crate::harness::front::UiOp],
    f: impl Fn(&crate::harness::front::UiOp) -> Option<T>,
) -> Option<T> {
    ops.iter().rev().find_map(f)
}

#[test]
fn ui_api_drives_the_frontend_in_tui_mode() {
    use crate::harness::front::{KeyTarget, UiOp};
    use crate::harness::host::Mode;
    let o = run(
        r##"
        local ui = h.api.ui
        assert(ui.available)
        ui.theme("mine", { accent = "#ff0000" })
        assert(not pcall(ui.theme, "bad", { accent = "blurple" }))
        ui.set_theme("mine")
        assert(ui.theme_name() == "mine")
        assert(not pcall(ui.set_theme, "nope"))
        ui.command{ name = "greet", usage = "<who>", description = "Say hi", args = { "bob", "eve" },
            run = function(arg) h.api.state.set("greeted", arg) end }
        ui.command{ name = "dyn", args = function(p) return { p .. "1" } end, run = function() end }
        assert(not pcall(ui.command, { name = "bad name", run = print }))
        ui.keymap("f5", function() end, { desc = "five" })
        ui.keymap("ctrl+p", "palette")
        assert(not pcall(ui.keymap, "ctrl+banana", "help"))
        assert(not pcall(ui.keymap, "f6", "explode"))
        ui.keymap("ctrl+p", nil)
        ui.status{ "plain", { text = "badge", style = "accent", badge = true } }
        local r = h.api.loop.start(function(run) run:user("hello") run:receive() end, { name = "shown" })
        h.api.time.sleep(0.05)
        ui.show(r)
        assert(ui.focused() == r:meta().id)
        ui.pick{ title = "P", items = { "a", { label = "B", value = 2, hint = "two" } }, on_select = function(v) end }
        assert(not pcall(ui.action, "explode"))
        local n = 0
        for _ in ui.commands() do n += 1 end
        assert(n == 2)
    "##,
        Script {
            mode: Mode::Tui,
            inputs: vec!["/greet bob".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.json("state/greeted.json"), "bob");
    let ops = o.ui_ops();
    let cmds = last(&ops, |op| {
        if let UiOp::Commands { items } = op {
            Some(items.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert_eq!(
        cmds.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["dyn", "greet"]
    );
    assert!(cmds[0].args_callback.is_some());
    assert_eq!(cmds[1].args, ["bob", "eve"]);
    let keys = last(&ops, |op| {
        if let UiOp::Keymaps { items } = op {
            Some(items.clone())
        } else {
            None
        }
    })
    .unwrap();
    // The legacy form maps in every editor mode.
    assert_eq!(keys.len(), 8, "ctrl+p was unbound: {keys:?}");
    assert!(
        keys.iter().all(|k| k.key == "<F5>"
            && matches!(k.target, KeyTarget::Lua { .. })
            && k.desc == "five")
    );
    let status = last(&ops, |op| {
        if let UiOp::Status { segments } = op {
            Some(segments.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert!(status.len() == 2 && status[1].badge && status[1].style == "accent");
    assert!(
        ops.iter()
            .any(|op| matches!(op, UiOp::SetTheme { name } if name == "mine"))
    );
    let hist = last(&ops, |op| {
        if let UiOp::History { name, events, .. } = op {
            Some((name.clone(), events.len()))
        } else {
            None
        }
    })
    .unwrap();
    assert_eq!(
        hist,
        ("shown".to_string(), 2),
        "history is read when delivered (run.created + user.message)"
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, UiOp::Show { runs, focus: 0 } if runs.len() == 1))
    );
    let pick = last(&ops, |op| {
        if let UiOp::Pick { spec } = op {
            Some(spec.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert_eq!(pick.items[1].value, 2);
    assert!(pick.on_select.is_some() && pick.on_cancel.is_none());
}

#[test]
fn ui_api_is_a_noop_when_headless() {
    let o = run_ok(
        r#"
        assert(h.api.ui.available == false)
        h.api.ui.command{ name = "x", run = function() end }
        h.api.ui.status{ "a" }
        h.api.ui.notify("hi")
        h.api.ui.keymap("f2", "help")
        h.api.ui.quit()
    "#,
    );
    assert!(o.ui_ops().is_empty());
}

// ---- default config ------------------------------------------------------------

fn mock_env(url: &str) -> Vec<(String, String)> {
    vec![
        ("OPENAI_BASE_URL".into(), format!("{url}/v1")),
        ("OPENAI_API_KEY".into(), "k".into()),
    ]
}

#[test]
fn defaults_chat_headless_like_v04() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&oa_text(&["Hi ", "there."])),
        sse(&oa_text(&["Again."])),
    ]));
    let o = run(
        crate::harness::vm::DEFAULT_INIT,
        Script {
            env: mock_env(&url),
            inputs: vec!["hello defaults".into(), "and again".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let ids = o.run_ids();
    assert_eq!(
        ids.len(),
        1,
        "one conversation, created lazily on the first message"
    );
    let types: Vec<String> = o
        .run_events(&ids[0])
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.response",
            "user.message",
            "model.request",
            "model.response",
            "run.stopped"
        ]
    );
    let meta = o.json(&format!("runs/{}/meta.json", ids[0]));
    assert_eq!(
        meta["name"], "hello defaults",
        "auto-named from the first message"
    );
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains("You are Clanker"), "default system prompt");
    assert!(reqs[0].contains("\"model\":\"gpt-4o-mini\""));
    assert!(reqs[0].contains("fetch_url") && reqs[0].contains("harness_schedule_add"));
    assert!(
        !reqs[0].contains("web_search"),
        "no search backend key, no web_search tool"
    );
    assert!(reqs[1].contains("Hi there."), "history carried");
}

#[test]
fn defaults_offer_web_search_when_a_backend_key_is_set() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["ok"]))]));
    let mut env = mock_env(&url);
    env.push(("BRAVE_API_KEY".into(), "b".into()));
    let o = run(
        crate::harness::vm::DEFAULT_INIT,
        Script {
            env,
            inputs: vec!["hi".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains("\"name\":\"web_search\""));
}

#[test]
fn defaults_tui_commands_keys_themes_and_runs() {
    use crate::harness::front::UiOp;
    use crate::harness::host::Mode;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["Hello!"]))]));
    let o = run(
        crate::harness::vm::DEFAULT_INIT,
        Script {
            mode: Mode::Tui,
            env: mock_env(&url),
            inputs: vec![
                "/theme nord".into(),
                "/tools off".into(),
                "hi".into(),
                "/new".into(),
                "/rename Second".into(),
                "/model openai/gpt-4o".into(),
            ],
            ..Default::default()
        },
    );
    o.assert_ok();
    let ops = o.ui_ops();
    let cmds = last(&ops, |op| {
        if let UiOp::Commands { items } = op {
            Some(items.clone())
        } else {
            None
        }
    })
    .unwrap();
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    for want in [
        "help",
        "model",
        "new",
        "resume",
        "rename",
        "retry",
        "tools",
        "theme",
        "prompt",
        "system",
        "schedules",
        "split",
        "quit",
    ] {
        assert!(names.contains(&want), "missing /{want}: {names:?}");
    }
    let keys = last(&ops, |op| {
        if let UiOp::Keymaps { items } = op {
            Some(items.clone())
        } else {
            None
        }
    })
    .unwrap();
    for (m, k) in [
        ("e", "<F1>"),
        ("e", "<C-p>"),
        ("e", "<F2>"),
        ("e", "<F3>"),
        ("e", "<F4>"),
        ("e", "<C-t>"),
        ("e", "<C-n>"),
        ("e", "<Esc>"),
        ("n", "<F1>"),
        ("n", "<CR>"),
        ("n", "<C-d>"),
        ("n", "gt"),
        ("n", "<Space>t"),
        ("n", "<Space>?"),
    ] {
        assert!(
            keys.iter().any(|x| x.mode == m && x.key == k),
            "missing key {m} {k}"
        );
    }
    assert!(names.contains(&"vim"));
    let themes = last(&ops, |op| {
        if let UiOp::Themes { items } = op {
            Some(items.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert_eq!(themes.len(), 6);
    // Every shipped theme builds cleanly and keeps code readable (not yellow).
    let (map, errs) = crate::theme::build(&themes);
    assert!(errs.is_empty(), "{errs:?}");
    let mut d = map["default"].clone();
    d.name = "default".into();
    assert_eq!(
        d,
        crate::theme::Theme::fallback(),
        "Rust fallback mirrors the Lua default theme"
    );
    assert!(
        map.values()
            .all(|t| t.code_fg != ratatui::style::Color::Yellow)
    );
    assert!(
        ops.iter()
            .any(|op| matches!(op, UiOp::SetTheme { name } if name == "nord"))
    );
    assert_eq!(o.json("state/clanker.theme.json"), "nord");
    let status = last(&ops, |op| {
        if let UiOp::Status { segments } = op {
            Some(segments.clone())
        } else {
            None
        }
    })
    .unwrap();
    let st: Vec<&str> = status.iter().map(|s| s.text.as_str()).collect();
    assert!(
        st.contains(&"tools off") && st.contains(&"openai/gpt-4o") && st.contains(&"Second"),
        "{st:?}"
    );
    let reqs = rt.block_on(reqs).unwrap();
    assert!(!reqs[0].contains("\"tools\""), "tools off: none offered");
    let ids = o.run_ids();
    assert_eq!(ids.len(), 2);
    let names: Vec<String> = ids
        .iter()
        .map(|i| {
            o.json(&format!("runs/{i}/meta.json"))["name"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(
        names.contains(&"hi".to_string()) && names.contains(&"Second".to_string()),
        "{names:?}"
    );
    assert!(
        ops.iter()
            .filter(|op| matches!(op, UiOp::Show { .. }))
            .count()
            >= 2
    );
}

#[test]
fn defaults_remind_handler_wakes_the_conversation() {
    use crate::testutil::{oa_tools, serve_fn};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _g = rt.enter();
    let (url, reqs) = rt.block_on(serve_fn(|req| {
        if req.contains("[scheduled reminder] stretch") {
            sse(&oa_text(&["Time to stretch!"]))
        } else if req.contains("\"tool_call_id\"") {
            sse(&oa_text(&["Scheduled."]))
        } else {
            sse(&oa_tools(&[(
                "c1",
                "harness_schedule_add",
                r#"{"handler":"remind","delay_seconds":0.3,"args":{"text":"stretch"}}"#,
            )]))
        }
    }));
    let o = run(
        crate::harness::vm::DEFAULT_INIT,
        Script {
            env: mock_env(&url),
            inputs: vec!["remind me to stretch".into()],
            linger: std::time::Duration::from_millis(800),
            ..Default::default()
        },
    );
    o.assert_ok();
    let id = &o.run_ids()[0];
    let ev = o.run_events(id);
    let types: Vec<String> = ev.iter().map(|e| e.body.type_name()).collect();
    assert!(types.contains(&"schedule.fired".to_string()), "{types:?}");
    let last_text = ev.iter().rev().find_map(|e| match &e.body {
        EventBody::ModelResponse { text, .. } if !text.is_empty() => Some(text.clone()),
        _ => None,
    });
    assert_eq!(last_text.as_deref(), Some("Time to stretch!"));
    assert_eq!(reqs.lock().unwrap().len(), 3);
}

// ---- v0.8: defaults and overriding them -----------------------------------------

#[test]
fn defaults_can_be_overridden_and_setup_is_idempotent() {
    use crate::harness::host::Mode;
    let o = run(
        r##"
        local api = h.api
        local d = require("clanker.defaults")
        d.setup()
        local function cmd(n) for _, c in api.ui.commands() do if c.name == n then return c end end end
        -- everything 0.4 had, plus aliases
        for _, n in { "help", "palette", "model", "provider", "tools", "theme", "prompt", "new",
                      "sessions", "resume", "rename", "delete", "retry", "clear", "status", "quit" } do
          assert(cmd(n), "missing /" .. n)
        end
        assert(cmd("quit").aliases[2] == "q" and cmd("sessions").aliases[1] == "history")
        local n0, hooks0 = #api.ui.commands(), #api.hook.list()
        local keys0 = #api.keymap.list()
        local themes0 = #api.ui.themes()

        -- setup again, with and without options: nothing registers twice
        d.setup({ theme = "nord", editor = "vim", prompts = { pirate = "Arr" } })
        d.setup()
        assert(#api.ui.commands() == n0, #api.ui.commands())
        assert(#api.hook.list() == hooks0)
        assert(#api.keymap.list() == keys0)
        assert(api.ui.theme_name() == "nord" and api.ui.get_option("editor.mode") == "vim")

        -- redefine a command: replaced, not duplicated; remove another
        api.ui.command{ name = "quit", description = "Bye", run = function() end }
        assert(#api.ui.commands() == n0 and cmd("quit").description == "Bye")
        assert(api.ui.remove_command("schedules") == true and not cmd("schedules"))
        assert(api.ui.remove_command("schedules") == false)
        assert(#api.ui.commands() == n0 - 1)

        -- keymaps: replace in place, delete a default
        local function count(mode, lhs)
          local n, e = 0, nil
          for _, k in api.keymap.list(mode) do if k.lhs == lhs then n += 1; e = k end end
          return n, e
        end
        assert(count("e", "<C-t>") == 1)
        api.keymap.set("e", "<C-t>", function() end, { desc = "mine" })
        local n, e = count("e", "<C-t>")
        assert(n == 1 and e.desc == "mine" and e.callback)
        api.keymap.set("*", "<F2>", "palette")
        assert(count("e", "<F2>") == 1 and count("n", "<F2>") == 1)
        api.keymap.del("e", "<C-n>")
        assert(count("e", "<C-n>") == 0 and not pcall(api.keymap.del, "e", "<C-n>"))
        -- Home/End move in the draft (0.4); Ctrl+Home/End scroll
        assert(count("e", "<Home>") == 0 and count("e", "<C-Home>") == 1)

        -- themes: redefine one, still the same list
        api.ui.theme("nord", { accent = "#ff0000" })
        assert(#api.ui.themes() == themes0)
        api.ui.theme("mine", { accent = "#00ff00" })
        assert(#api.ui.themes() == themes0 + 1)

        -- tools and handlers
        api.tool.define{ name = "fetch_url", description = "mine", input_schema = {},
                         handler = function() return "mine" end }
        local fetch = 0
        for _, t in api.tool.list() do if t.name == "fetch_url" then fetch += 1 end end
        assert(fetch == 1 and api.tool.call("fetch_url", {}).content == "mine")
        api.handler.register("remind", function() end)

        -- providers merge over the defaults; default_model overrides stick
        api.config.set{
          providers = { openai = { models = { "x" } },
                        mine = { kind = "openai", base_url = "http://127.0.0.1:1/v1", models = { "m" } } },
          default_model = "mine/m",
        }
        local cfg = api.config.get()
        assert(cfg.providers.openai.kind == "openai" and cfg.providers.openai.models[1] == "x")
        assert(cfg.providers.openai.api_key_env == "OPENAI_API_KEY")
        assert(cfg.providers.anthropic.kind == "anthropic" and cfg.providers.mine.models[1] == "m")
        assert(api.model.resolve() == "mine/m")
        d.setup()
        assert(api.config.get("default_model") == "mine/m", "setup() must not undo your default model")
        -- /status works
        assert(type(d.status_text()) == "string")
    "##,
        Script {
            mode: Mode::Tui,
            env: mock_env("http://127.0.0.1:9"),
            ..Default::default()
        },
    );
    o.assert_ok();
}

#[test]
fn calling_setup_twice_routes_each_message_once() {
    use crate::testutil::serve_fn;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _g = rt.enter();
    let (url, reqs) = rt.block_on(serve_fn(|_| sse(&oa_text(&["ok"]))));
    let o = run(
        r#"local d = require("clanker.defaults")
           d.setup()
           d.setup({ max_rounds = 2 })"#,
        Script {
            env: mock_env(&url),
            inputs: vec!["hello".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.run_ids().len(), 1, "one conversation");
    assert_eq!(reqs.lock().unwrap().len(), 1, "one model request");
}

#[test]
fn delete_clear_and_status_commands_work() {
    use crate::harness::front::HostCmd;
    let _ = HostCmd::Reload; // (commands are exercised through their Lua functions)
    let o = run(
        r#"local d = require("clanker.defaults")
           d.setup()
           local id = d.open(nil)
           local first = id
           local id2 = d.open(nil)             -- /clear: a fresh conversation in the pane
           assert(id2 ~= first and d.current == id2)
           d.delete_run(id2)                    -- the open one: replaced by a new one
           assert(d.current ~= id2 and d.current ~= nil)
           d.delete_run(first)                  -- another saved one
           local ok = pcall(h.api.run.open, first)
           assert(not ok, "deleted run is gone")
           assert(d.status_text():find("model:", 1, true))"#,
        Script {
            mode: crate::harness::host::Mode::Tui,
            env: mock_env("http://127.0.0.1:9"),
            ..Default::default()
        },
    );
    o.assert_ok();
}

#[test]
fn example_minimal_config_has_every_default_command() {
    let src = include_str!("../../examples/minimal.lua");
    assert!(
        src.lines()
            .filter(|l| !l.trim_start().starts_with("--") && !l.trim().is_empty())
            .count()
            < 15
    );
    let code = format!(
        r#"{src}
        local names = {{}}
        for _, c in h.api.ui.commands() do names[c.name] = true end
        for _, n in {{ "help", "palette", "model", "provider", "tools", "theme", "prompt", "new",
                      "sessions", "resume", "rename", "delete", "retry", "clear", "status", "quit",
                      "split", "close", "system", "schedules", "reload", "vim" }} do
          assert(names[n], "missing /" .. n)
        end
        assert(h.api.config.get("default_model") == "openai/gpt-4.1-mini")
        assert(h.api.config.get("providers.openai.models")[1] == "gpt-4.1-mini")
        assert(h.api.config.get("providers.openai.api_key_env") == "OPENAI_API_KEY")
        assert(h.api.config.get("providers.gemini.kind") == "gemini")
        assert(#h.api.keymap.list() > 20)"#
    );
    let o = run(
        &code,
        Script {
            mode: crate::harness::host::Mode::Tui,
            env: mock_env("http://127.0.0.1:9"),
            ..Default::default()
        },
    );
    o.assert_ok();
}

// ---- examples -----------------------------------------------------------------

#[test]
fn example_from_scratch_config_works_and_is_short() {
    let src = include_str!("../../examples/from-scratch.lua");
    assert!(src.lines().count() < 50);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&crate::testutil::oa_tools(&[(
            "c1",
            "word_count",
            r#"{"text":"one two three"}"#,
        )])),
        sse(&oa_text(&["3 words."])),
    ]));
    let o = run(
        src,
        Script {
            env: mock_env(&url),
            inputs: vec!["count: one two three".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(
        reqs[0].contains("word_count")
            && reqs[0].contains("harness_time_now")
            && !reqs[0].contains("harness_schedule_add")
    );
    assert!(reqs[1].contains("\"content\":\"3\""), "{}", reqs[1]);
}

#[test]
fn example_mcp_server_template_serves_its_tools() {
    let dir = temp_dir("mcptemplate");
    let code = format!(
        r#"
        local s = h.api.mcp.attach{{ name = "tpl", transport = {{ command = "{bin}",
            args = {{ "mcp-serve", "--config", "{cfg}", "--data-dir", "{data}" }} }} }}
        local names = {{}}
        for _, t in s:tools() do table.insert(names, t.name) end
        table.sort(names)
        assert(table.concat(names, ",") == "fetch_title,note_get,note_put,slugify", table.concat(names, ","))
        assert(s:call("slugify", {{ title = "Hello, World!" }}).content == "hello-world")
        assert(not s:call("note_put", {{ key = "k", text = "v" }}).is_error)
        assert(s:call("note_get", {{ key = "k" }}).content == "v")
        assert(s:call("note_get", {{ key = "missing" }}).is_error)
        local f = s:call("fetch_title", {{ url = "http://127.0.0.1:1/" }})
        assert(f.is_error and f.content:find("block"), f.content)
    "#,
        bin = bin_path("clanker"),
        cfg = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/mcp-server.lua"),
        data = dir.join("served").display()
    );
    run_in(&dir, &code, Script::default()).assert_ok();
}

// ---- P7: parallel runs -----------------------------------------------------------

/// Parallel-chat conformance: two concurrent loops; one reads the other's file.
#[test]
fn p7_parallel_chat_two_concurrent_loops_one_reads_the_others_file() {
    use crate::testutil::{serve_fn, slow_sse};
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _g = rt.enter();
    let (url, _reqs) = rt.block_on(serve_fn(|req| {
        if req.contains("You are Alice") {
            slow_sse(&oa_text(&["Alice ", "answers ", "first."]), 80)
        } else {
            slow_sse(&oa_text(&["Bob ", "doubts."]), 80)
        }
    }));
    let o = run(
        include_str!("../../examples/parallel-chat.lua"),
        Script {
            env: mock_env(&url),
            inputs: vec!["Is Rust fast?".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let runs = o.json("state/panel.runs.json");
    let (a, b) = (
        runs["alice"].as_str().unwrap().to_string(),
        runs["bob"].as_str().unwrap().to_string(),
    );
    let (ea, eb) = (o.run_events(&a), o.run_events(&b));
    let ts = |ev: &[crate::harness::events::Event], t: &str| {
        ev.iter().find(|e| e.body.type_name() == t).unwrap().ts
    };
    // The two model requests overlapped in time: truly concurrent loops.
    assert!(
        ts(&ea, "model.request") < ts(&eb, "model.response")
            && ts(&eb, "model.request") < ts(&ea, "model.response")
    );
    // Bob read Alice's conversation file for the same round.
    let note = eb.iter().rev().find_map(|e| match &e.body {
        EventBody::Notice { text, .. } => Some(text.clone()),
        _ => None,
    });
    assert_eq!(
        note.as_deref(),
        Some("alice said 20 chars, bob said 11 chars")
    );
    // Run-scoped state is namespaced per run.
    assert_eq!(
        o.json(&format!("runs/{a}/state/last_answer.json")),
        "Alice answers first."
    );
    assert_eq!(
        o.json(&format!("runs/{b}/state/last_answer.json")),
        "Bob doubts."
    );
    assert_eq!(
        o.json("state/panel.done.json"),
        serde_json::json!({"alice": 1, "bob": 1})
    );
}

#[test]
fn p7_state_lock_serializes_concurrent_loops() {
    run_ok(
        r#"
        local function worker(run)
            for _ = 1, 20 do
                h.api.state.lock("counter", function()
                    local v = h.api.state.get("n") or 0
                    h.api.time.sleep(0.001)      -- yield while holding the lock
                    h.api.state.set("n", v + 1)
                end)
            end
            run:state().set("mine", run:meta().name)
        end
        local a = h.api.loop.start(worker, { name = "a" })
        local b = h.api.loop.start(worker, { name = "b" })
        assert(#h.api.run.active() == 2)
        a:wait() b:wait()
        assert(h.api.state.get("n") == 40, "lost update: " .. tostring(h.api.state.get("n")))
        assert(a:state().get("mine") == "a" and b:state().get("mine") == "b")
        assert(h.api.run.open(b:meta().id):state().get("mine") == "b")
        assert(#h.api.run.list() == 2)
    "#,
    );
}

// ---- §11 integration (P8 included) ------------------------------------------------

/// Mock model, mock MCP server, one interruption, one schedule fire, one
/// resume across a simulated restart, and a hook that transforms a tool
/// result. Then a replay in a fresh process with no providers: the replayed
/// event sequence is the recorded one, and counters prove that no hook,
/// handler or tool ran again.
#[test]
fn integration_interrupt_schedule_restart_resume_replay() {
    use crate::testutil::oa_tools;
    let dir = temp_dir("integration");
    let config = |url: Option<&str>| {
        let live = url.is_some();
        format!(
            r#"
        local live = {live}
        local function count(k)
            h.api.state.update("calls", function(c) c = c or {{}}; c[k] = (c[k] or 0) + 1; return c end)
        end
        if live then
            h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }} }}
            h.api.mcp.attach{{ name = "ref", transport = {{ command = "{mcp}" }}, expose = {{ "echo", "slow" }} }}
        end
        h.api.system_tools.configure{{ all = false, schedule_add = true }}
        h.api.tool.define{{ name = "stamp", input_schema = {{ text = "string" }}, handler = function(a)
            count("tool")
            return "stamped " .. a.text
        end }}
        local function turn(run)
            for _ = 1, 4 do
                local r = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
                if r.error or r.interrupted or #r.tool_calls == 0 then return end
                for _, c in r.tool_calls do
                    local out = h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id, source = "model" }})
                    if out.cancelled then return end
                end
            end
        end
        -- Simulate the user pressing Esc while the slow MCP tool runs.
        h.api.hook.on("pre_tool_call", function(call)
            count("hook")
            if call.name == "ref_slow" then
                h.api.spawn(function() h.api.time.sleep(0.3) h.api.run.open(call.run):cancel() end)
            end
        end)
        -- A transforming hook: the rewritten result is what the file keeps.
        h.api.hook.on("post_tool_call", function(res, call)
            count("hook")
            if call.name == "stamp" then
                res.content = res.content .. " [checked]"
                return res
            end
        end)
        h.api.hook.on("on_interrupt", function(info)
            count("hook")
            h.api.state.set("interrupt", {{ kind = info.kind, tool = info.tool, outcome = info.outcome }})
        end)
        h.api.handler.register("wake", function(args, schedule)
            count("handler")
            h.api.loop.start{{ run = schedule.run, takeover = true, fn = function(run)
                run:note("woke: " .. args.why)
                turn(run)
            end }}
        end, {{ model_schedulable = true, args_schema = {{ why = "string" }} }})
        if live then
            local chat = h.api.loop.start(function(run)
                while true do
                    local m = run:receive(); if not m then return end
                    run:user(m); turn(run)
                end
            end, {{ name = "it" }})
            h.api.hook.on("input", function(t) chat:send(t) end)
        end
    "#,
            url = url.unwrap_or(""),
            mcp = ref_mcp()
        )
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url1, reqs1) = rt.block_on(serve(vec![
        sse(&oa_tools(&[("c1", "ref_slow", r#"{"ms":5000}"#)])),
        sse(&oa_tools(&[(
            "c2",
            "harness_schedule_add",
            r#"{"handler":"wake","delay_seconds":1,"args":{"why":"check"}}"#,
        )])),
        sse(&oa_text(&["Will do."])),
    ]));
    let o1 = run_in(
        &dir,
        &config(Some(&url1)),
        Script {
            inputs: vec!["go".into(), "schedule it".into()],
            ..Default::default()
        },
    );
    o1.assert_ok();
    let id = o1.run_ids()[0].clone();
    assert_eq!(
        o1.json("state/interrupt.json"),
        serde_json::json!({"kind": "tool", "tool": "ref_slow", "outcome": "unknown"})
    );
    let reqs1 = rt.block_on(reqs1).unwrap();
    assert!(
        reqs1[1].contains("tool call interrupted: outcome unknown"),
        "next prompt sees the interruption"
    );
    std::thread::sleep(std::time::Duration::from_millis(1000));

    // Restart: the schedule fires, the handler resumes the run.
    let (url2, reqs2) = rt.block_on(serve(vec![
        sse(&oa_tools(&[("c3", "stamp", r#"{"text":"awake"}"#)])),
        sse(&oa_text(&["All done."])),
    ]));
    let o2 = run_in(
        &dir,
        &config(Some(&url2)),
        Script {
            linger: std::time::Duration::from_millis(400),
            ..Default::default()
        },
    );
    o2.assert_ok();
    let types: Vec<String> = o2
        .run_events(&id)
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.response",
            "hook.fired",
            "tool.call",
            "tool.call.interrupted",
            "hook.fired",
            "user.message",
            "model.request",
            "model.response",
            "hook.fired",
            "tool.call",
            "schedule.registered",
            "hook.fired",
            "tool.result",
            "model.request",
            "model.response",
            "run.stopped",
            "schedule.fired",
            "run.resumed",
            "notice",
            "model.request",
            "model.response",
            "hook.fired",
            "tool.call",
            "hook.fired",
            "tool.result",
            "model.request",
            "model.response",
            "run.stopped",
        ]
    );
    let live = o2.run_events_all(&id);
    // Every line carries the run id.
    assert!(live.iter().all(|e| e.run_id == id));
    // The transformed result is recorded, with the original beside it.
    let stamped = live
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ToolResult {
                name,
                content,
                original,
                ..
            } if name == "stamp" => Some((content.clone(), original.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(stamped.0, "stamped awake [checked]");
    assert_eq!(stamped.1.unwrap()["content"], "stamped awake");
    assert!(live.iter().any(|e| matches!(&e.body,
        EventBody::HookFired { event, effect, after, .. }
            if event == "post_tool_call" && effect == "transformed" && after["content"] == "stamped awake [checked]")));
    // The interruption records the arguments and outcome.
    assert!(live.iter().any(|e| matches!(&e.body,
        EventBody::ToolCallInterrupted { name, args, outcome, .. }
            if name == "ref_slow" && args["ms"] == 5000 && outcome == "unknown")));
    let reqs2 = rt.block_on(reqs2).unwrap();
    assert_eq!((reqs1.len(), reqs2.len()), (3, 2));
    assert!(
        reqs2[0].contains("Will do.") && reqs2[0].contains("outcome unknown"),
        "resumed with full history"
    );
    assert!(reqs2[1].contains("stamped awake [checked]"));

    // Everything that ran live, counted once.
    let calls = o2.json("state/calls.json");
    assert_eq!(calls["handler"], 1);
    assert_eq!(calls["tool"], 1);
    let file = dir.join("data/runs").join(&id).join("conversation.jsonl");
    let file_before = std::fs::read_to_string(&file).unwrap();

    // Replay in a third, fresh process with no providers at all. The same
    // hooks, handler and tool are registered, so a re-execution would count.
    let o3 = run_in(
        &dir,
        &format!(
            r#"{}
            local r = h.api.replay("{id}")
            h.api.state.set("replay", {{ stats = r.stats, n = #r.messages, count = r.count,
                last = r.messages[#r.messages].content }})
            h.api.state.set("replay_events", r.events)
            assert(r.transcript:find("ref_slow interrupted %(outcome unknown%)"), r.transcript)
            assert(r.transcript:find("schedule .- fired: wake"))
            assert(r.transcript:find("hook post_tool_call#%d+ transformed"), r.transcript)
        "#,
            config(None)
        ),
        Script {
            linger: std::time::Duration::from_millis(300),
            ..Default::default()
        },
    );
    o3.assert_ok();
    assert_eq!(
        o3.json("state/calls.json"),
        calls,
        "replay re-ran a hook, handler or tool"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        file_before,
        "replay must not write to the run"
    );
    // The replayed sequence is the recorded one, event for event.
    fn norm(v: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value as V;
        match v {
            V::Array(a) if a.is_empty() => V::Null,
            V::Object(o) if o.is_empty() => V::Null,
            V::Array(a) => V::Array(a.iter().map(norm).collect()),
            V::Object(o) => V::Object(o.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
            V::Number(n) => serde_json::json!(n.as_f64().unwrap()),
            other => other.clone(),
        }
    }
    let replayed = o3.json("state/replay_events.json");
    let replayed = replayed.as_array().unwrap();
    assert_eq!(replayed.len(), live.len());
    for (r, l) in replayed.iter().zip(&live) {
        assert_eq!(norm(r), norm(&l.to_value()), "replayed event differs");
    }
    // `clanker replay --events` prints the same sequence, byte for byte.
    let lines = crate::harness::replay::event_lines(&dir.join("data"), &id).unwrap();
    let file_lines: Vec<&str> = file_before.lines().collect();
    assert_eq!(lines, file_lines);

    let rep = o3.json("state/replay.json");
    assert_eq!(rep["count"], live.len());
    assert_eq!(rep["stats"]["tool_interrupted"], 1);
    assert_eq!(rep["stats"]["schedules_fired"], 1);
    assert_eq!(rep["stats"]["schedules_registered"], 1);
    assert_eq!(rep["stats"]["resumes"], 1);
    assert_eq!(rep["stats"]["model_responses"], 5);
    assert_eq!(rep["last"], "All done.");
    // Fidelity: for every model request the live runs actually sent (three
    // before the restart, two after it), the history rebuilt from the file
    // up to that request is exactly the `messages` array on the wire.
    let evs = o3.run_events(&id);
    let ep = crate::provider::Endpoint {
        name: "mock".into(),
        base_url: "http://x".into(),
        api_key: None,
        client: reqwest::Client::new(),
        max_tokens: None,
        temperature: None,
        stream_usage: true,
        headers: vec![],
        server_tools: vec![],
    };
    let wire: Vec<serde_json::Value> = reqs1
        .iter()
        .chain(reqs2.iter())
        .map(|r| {
            let body = r.split("\r\n\r\n").nth(1).unwrap_or("");
            serde_json::from_str::<serde_json::Value>(body).unwrap()["messages"].clone()
        })
        .collect();
    let at: Vec<usize> = evs
        .iter()
        .enumerate()
        .filter(|(_, e)| e.body.type_name() == "model.request")
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        at.len(),
        wire.len(),
        "one model.request event per request sent"
    );
    let rebuilt: Vec<serde_json::Value> = at
        .iter()
        .map(|&i| {
            let req = crate::provider::ChatRequest {
                model: "m".into(),
                system: None,
                messages: crate::harness::api::run::events_to_messages(&evs[..i], true),
                tools: vec![],
            };
            crate::provider::openai::build_body(&req, &ep)["messages"].clone()
        })
        .collect();
    for (k, (r, w)) in rebuilt.iter().zip(&wire).enumerate() {
        assert_eq!(
            r, w,
            "request {k}: replayed history differs from what was sent"
        );
    }
    // The resumed run's requests carry the interrupted call and its
    // "outcome unknown" result, and the schedule-fired turn.
    let first_after_restart = &wire[3];
    let msgs = first_after_restart.as_array().unwrap();
    assert!(msgs.iter().any(|m| m["role"] == "assistant"
        && m["tool_calls"][0]["id"] == "c1"
        && m["tool_calls"][0]["function"]["name"] == "ref_slow"));
    assert!(msgs.iter().any(|m| {
        m["role"] == "tool"
            && m["tool_call_id"] == "c1"
            && m["content"]
                .as_str()
                .unwrap_or("")
                .contains("outcome unknown")
    }));
    assert!(
        msgs.iter()
            .any(|m| m["role"] == "tool" && m["tool_call_id"] == "c2")
    );
    let last = wire[4].as_array().unwrap();
    assert!(last.iter().any(|m| {
        m["role"] == "tool"
            && m["tool_call_id"] == "c3"
            && m["content"]
                .as_str()
                .unwrap_or("")
                .contains("stamped awake [checked]")
    }));
    // h.api.replay's message list is the same rebuild of the whole file.
    assert_eq!(
        rep["n"],
        crate::harness::api::run::events_to_messages(&evs, true).len()
    );
    let text = crate::harness::replay::transcript(&evs);
    assert!(text.contains("assistant: All done."));
}

// ---- v0.6: keymaps and vim -------------------------------------------------

#[test]
fn keymap_api_and_editor_options() {
    use crate::harness::front::{KeyTarget, UiOp};
    use crate::harness::host::Mode;
    let o = run(
        r##"
        local km, ui = h.api.keymap, h.api.ui
        assert(ui.get_option("editor.mode") == "standard")
        assert(ui.get_option("timeoutlen") == 1000)
        assert(ui.get_option("which_key") == true)
        assert(km.leader() == "<Space>")
        ui.set_option("leader", ",")
        ui.set_option("editor.mode", "vim")
        ui.set_option("timeoutlen", 300)
        assert(ui.get_option("leader") == ",")
        km.set("n", "<leader>ff", "palette", { desc = "find" })
        km.set({ "n", "v" }, "<c-D>", "scroll_down_half")
        km.set("i", "jk", "<Esc>")
        km.set("n", "Q", "gg", { remap = true })
        km.set("n", "<leader>x", function() end, { desc = "lua" })
        km.set("*", "<F9>", "help")
        assert(not pcall(km.set, "n", "<leader>ff", "help", { unique = true }))
        assert(not pcall(km.set, "z", "a", "help"))
        assert(not pcall(km.set, "n", "<Bogus>", "help"))
        assert(not pcall(km.set, "n", "", "help"))
        assert(not pcall(km.set, "n", "a", "explode", { action = true }))
        assert(not pcall(ui.set_option, "nope", 1))
        assert(not pcall(ui.set_option, "editor.mode", "nano"))
        assert(not pcall(ui.set_option, "timeoutlen", -5))
        km.del("n", "<F9>")
        assert(not pcall(km.del, "n", "<F9>"))
        local n = 0
        for _ in km.list("n") do n += 1 end
        assert(n == 4, tostring(n))
        local i = km.list("i")
        assert(i[1].lhs == "jk" and i[1].keys == "<Esc>")
        assert(km.list("v")[1].action == "scroll_down_half")
        assert(#km.list("e") == 1 and #km.list() == 13, tostring(#km.list()))
        -- transcript modes, long names, the clipboard option
        km.set("t", "Y", "yank_message", { desc = "copy" })
        km.set({ "transcript", "transcript_visual" }, "<C-x>", "focus_input")
        assert(km.list("t")[2].lhs == "Y" and #km.list("T") == 2)
        local names = km.modes()
        assert(names.t == "transcript" and names.T == "transcript visual")
        assert(not pcall(km.set, "transcripts", "a", "help"))
        assert(ui.get_option("clipboard") == "osc52")
        ui.set_option("clipboard", "none")
        assert(not pcall(ui.set_option, "clipboard", "xclip"))
        local found = false
        for _, a in km.actions() do if a.name == "scroll_down_half" then found = true end end
        assert(found)
    "##,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    let ops = o.ui_ops();
    let opts = last(&ops, |op| match op {
        UiOp::Options { values } => Some(values.clone()),
        _ => None,
    })
    .unwrap();
    assert_eq!(opts["editor.mode"], "vim");
    assert_eq!(opts["leader"], ",");
    assert_eq!(opts["timeoutlen"], 300);
    assert_eq!(opts["vim.start_mode"], "normal");
    assert_eq!(opts["vim.cmdline_completion"], "tab");
    let keys = last(&ops, |op| match op {
        UiOp::Keymaps { items } => Some(items.clone()),
        _ => None,
    })
    .unwrap();
    let find = |m: &str, k: &str| keys.iter().find(|x| x.mode == m && x.key == k).cloned();
    assert_eq!(
        find("n", ",ff").unwrap().target,
        KeyTarget::Builtin("palette".into())
    );
    assert!(find("n", "<C-d>").is_some() && find("v", "<C-d>").is_some());
    let q = find("n", "Q").unwrap();
    assert!(q.remap && q.target == KeyTarget::Keys("gg".into()));
    assert!(find("n", "<F9>").is_none() && find("c", "<F9>").is_some());
}

#[test]
fn keymap_errors_carry_file_and_line() {
    let o = run(
        "local x = 1\nh.api.keymap.set('n', '<Nope>', 'help')\n",
        Script::default(),
    );
    let e = o.errors().join("\n");
    assert!(e.contains("init.lua:2:"), "{e}");
    assert!(e.contains("unknown key <Nope>"), "{e}");
    let o = run(
        "h.api.keymap.set('n', 'gt', 'help')\nh.api.keymap.set('n', 'gt', 'quit', { unique = true })\n",
        Script::default(),
    );
    let e = o.errors().join("\n");
    assert!(
        e.contains("init.lua:2:") && e.contains("already exists"),
        "{e}"
    );
}

#[test]
fn example_mcp_client_config_attaches_filters_and_recovers() {
    let dir = temp_dir("mcpclient");
    let example = include_str!("../../examples/mcp-client.lua");
    assert!(example.contains("command = \"clanker-ref-mcp\""));
    // The example as shipped, with the test build of the server, then checks
    // that use its locals.
    let code = example.replace(
        "command = \"clanker-ref-mcp\"",
        &format!("command = \"{}\"", ref_mcp()),
    ) + r#"
        local function names()
          local out = {}
          for _, t in tool.list() do
            if t.origin == "mcp:ref" then table.insert(out, t.name) end
          end
          table.sort(out)
          return table.concat(out, ",")
        end
        -- allowlist + prefix
        assert(names() == "ref_add,ref_count,ref_echo", names())
        assert(tool.call("ref_echo", { text = "hi" }).content == "hi")
        assert(tool.call("ref_count", {}).content == "1")
        -- pre_tool_call filter
        local long = tool.call("ref_echo", { text = string.rep("x", 3000) })
        assert(long.is_error and long.content:find("too long"), long.content)
        -- off and on again: same process (the counter continues)
        ref_tools_on(false)
        assert(names() == "", names())
        ref_tools_on(true)
        assert(names() == "ref_add,ref_count,ref_echo", names())
        assert(tool.call("ref_count", {}).content == "2")
        -- crash: the server dies, the hook restarts it and retries
        assert(not pcall(mcp.call, "ref", "crash"))
        assert(mcp.list()[1].alive == false)
        local r = tool.call("ref_count", {})
        assert(not r.is_error and r.content == "1", r.content)
        assert(mcp.list()[1].alive == true)
    "#;
    let o = run_in(
        &dir,
        &code,
        Script {
            env: mock_env("http://127.0.0.1:9"),
            ..Default::default()
        },
    );
    o.assert_ok();
}

#[test]
fn example_vim_config_loads() {
    use crate::harness::front::{KeyTarget, UiOp};
    use crate::harness::host::Mode;
    let o = run(
        include_str!("../../examples/vim.lua"),
        Script {
            mode: Mode::Tui,
            env: mock_env("http://127.0.0.1:9"),
            ..Default::default()
        },
    );
    o.assert_ok();
    let ops = o.ui_ops();
    let opts = last(&ops, |op| match op {
        UiOp::Options { values } => Some(values.clone()),
        _ => None,
    })
    .unwrap();
    assert_eq!(opts["editor.mode"], "vim");
    assert_eq!(opts["timeoutlen"], 600);
    let keys = last(&ops, |op| match op {
        UiOp::Keymaps { items } => Some(items.clone()),
        _ => None,
    })
    .unwrap();
    let find = |m: &str, k: &str| keys.iter().find(|x| x.mode == m && x.key == k);
    assert_eq!(
        find("i", "jk").unwrap().target,
        KeyTarget::Keys("<Esc>".into())
    );
    assert!(find("n", "Q").unwrap().remap);
    assert_eq!(
        find("t", "Y").unwrap().target,
        KeyTarget::Builtin("yank_message".into())
    );
    assert!(find("t", "<Tab>").is_some() && find("n", "<Tab>").is_some());
    assert!(find("v", "<Space>y").is_some());
    assert!(find("n", "<Space>q").is_none(), "deleted default");
    assert!(find("n", "<Space>t").is_some(), "defaults kept");
}

fn status_texts(ops: &[crate::harness::front::UiOp]) -> Vec<String> {
    use crate::harness::front::UiOp;
    last(ops, |op| match op {
        UiOp::Status { segments } => Some(segments.iter().map(|s| s.text.clone()).collect()),
        _ => None,
    })
    .unwrap_or_default()
}

#[test]
fn v09_header_shows_the_configured_model_only() {
    use crate::harness::host::Mode;
    // Configured after setup: the header shows it before any message.
    let o = run(
        r#"
        local d = require("clanker.defaults")
        d.setup()
        h.api.config.set{ default_model = "anthropic/claude-3-5-haiku-latest" }
        "#,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    let t = status_texts(&o.ui_ops());
    assert!(
        t.contains(&"anthropic/claude-3-5-haiku-latest".to_string()),
        "{t:?}"
    );
    // Nothing configured and no key: no placeholder model.
    let o = run(
        r#"require("clanker.defaults").setup()"#,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    let t = status_texts(&o.ui_ops());
    assert_eq!(t, vec!["clanker", "tools on"], "{t:?}");
    // A key in the environment is a choice: its provider's model shows.
    let o = run(
        r#"require("clanker.defaults").setup()"#,
        Script {
            mode: Mode::Tui,
            env: vec![("ANTHROPIC_API_KEY".into(), "k".into())],
            ..Default::default()
        },
    );
    o.assert_ok();
    let t = status_texts(&o.ui_ops());
    assert!(
        t.contains(&"anthropic/claude-sonnet-4-5".to_string()),
        "{t:?}"
    );
}

#[test]
fn v09_ui_text_header_formatter_palette_and_prefix() {
    use crate::harness::host::Mode;
    let o = run(
        r##"
        local api = h.api
        local d = require("clanker.defaults")
        d.setup{
          header = function(i) return "H:" .. tostring(i.model) .. ":" .. tostring(i.tools) end,
          text = { badges = { normal = "NOR", recording = "REC {reg}" }, placeholder = "type here" },
        }
        api.config.set{ default_model = "gemini/gemini-2.5-pro" }
        assert(api.ui.command_prefix() == "/")
        api.ui.set_option("editor.mode", "vim")
        assert(api.ui.command_prefix() == ":")
        for _, c in api.ui.commands() do
          assert(c.palette == (c.name ~= "palette"), c.name)
        end
        assert(api.ui.get_option("vim.start_mode") == "normal")
        assert(api.ui.get_option("vim.cmdline_completion") == "tab")
        local b = api.ui.get_option("text.badges")
        assert(b.normal == "NOR" and b.insert == "INSERT" and b.recording == "REC {reg}")
        assert(api.ui.get_option("text.placeholder") == "type here")
        assert(not pcall(api.ui.set_option, "text.badges", { normal = 1 }))
        assert(not pcall(api.ui.set_option, "vim.cmdline_completion", "always"))
        api.ui.set_option("text.hints", false)
        api.ui.set_option("text.hints", { { key = "<CR>", desc = "send" } })
        -- Enter: normal mode sends, insert mode is left to the editor
        local function has(mode, lhs) for _, k in api.keymap.list(mode) do if k.lhs == lhs then return true end end return false end
        assert(has("n", "<CR>") and not has("i", "<CR>"))
        "##,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(
        status_texts(&o.ui_ops()),
        vec!["H:gemini/gemini-2.5-pro:true"]
    );
}

// ---- v0.10: attachments, context trimming, file access, background runs ----

#[test]
fn v010_attachments_hooks_sidecar_and_request() {
    use crate::harness::front::UiOp;
    use crate::harness::host::Mode;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["Got it."]))]));
    let mut big = String::new();
    for i in 0..600 {
        big.push_str(&format!("line {i} ```x```\n"));
    }
    let code = format!(
        "{}\n{}",
        crate::harness::vm::DEFAULT_INIT,
        r#"
        h.api.hook.on("pre_attach", function(a)
          if a.content:find("SECRET") then return { cancel = "contains a secret" } end
          a.name = "Log dump"
          return a
        end)
        h.api.hook.on("post_attach", function(a)
          h.api.state.set("post", a.name .. ":" .. a.lines .. ":" .. a.kind)
        end)
        "#
    );
    let o = run(
        &code,
        Script {
            mode: Mode::Tui,
            env: mock_env(&url),
            inputs: vec![
                format!("\u{0}attach:{big}"),
                "\u{0}attach:my SECRET token".into(),
                "what is in this log?".into(),
            ],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert!(
        o.notices(crate::harness::front::Level::Warn)
            .iter()
            .any(|n| n.contains("attachment not added: contains a secret")),
        "pre_attach cancel shows a notice"
    );
    assert_eq!(
        o.json("state/post.json"),
        serde_json::json!("Log dump:600:paste")
    );
    // chips: shown after the add, cleared on submit
    let chips: Vec<usize> = o
        .ui_ops()
        .iter()
        .filter_map(|op| match op {
            UiOp::Attachments { items } => Some(items.len()),
            _ => None,
        })
        .collect();
    assert_eq!(chips, [1, 0]);
    let id = &o.run_ids()[0];
    let evs = o.run_events(id);
    let user = evs
        .iter()
        .find_map(|e| match &e.body {
            crate::harness::events::EventBody::UserMessage { attachments, .. } => {
                Some(attachments.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(user.len(), 1);
    let a = &user[0];
    assert_eq!(
        (a.name.as_str(), a.lines, a.size),
        ("Log dump", 600, big.len())
    );
    let file = a.file.as_ref().expect("large content goes to a sidecar");
    assert!(a.content.is_none());
    let side = std::fs::read_to_string(o.data().join("runs").join(id).join(file)).unwrap();
    assert_eq!(side, big);
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains("what is in this log?"));
    assert!(reqs[0].contains("[attachment: Log dump]"));
    assert!(reqs[0].contains("line 599"), "the content is sent");
    assert!(
        reqs[0].contains("````"),
        "fence longer than the content's backtick runs"
    );
    // replay mentions it; the transcript can re-read it through run:messages()
    let md = crate::harness::replay::transcript(&evs);
    assert!(md.contains("[+ Log dump (600 lines"), "{md}");
}

#[test]
fn v010_small_attachment_inline_and_api() {
    let o = run_ok(
        r#"
        h.api.hook.on("ready", function() end)
        h.api.spawn(function()
          local id = h.api.attach.add{ name = "notes.txt", content = "a\nb\n", meta = { path = "x" } }
          local id2 = h.api.attach.add{ content = "zzz" }
          local l = h.api.attach.list()
          assert(#l == 2 and l[1].name == "notes.txt" and l[1].lines == 2 and l[1].size == 4)
          assert(l[1].meta.path == "x" and l[2].name == "Attachment" and l[2].kind == "text")
          assert(h.api.attach.get(id).content == "a\nb\n")
          assert(h.api.attach.remove(id2) == true and h.api.attach.remove(id2) == false)
          assert(h.api.attach.clear() == 1 and #h.api.attach.list() == 0)
          local ok, err = pcall(h.api.attach.add, { name = "x" })
          assert(not ok and tostring(err):find("content"))
          -- recorded inline on a run
          local r = h.api.loop.start(function(run) end)
          r:user("see", nil, { attachments = { { name = "n", kind = "text", content = "small" } } })
          local m = r:messages()
          assert(m[1].content == "see" and m[1].attachments[1].content == "small")
          local total, per = h.api.util.estimate_tokens(m)
          assert(per[1] == 4 + 1 + 8 + 2, "estimate " .. per[1])
          assert(h.api.util.estimate_tokens("abcd") == 1 and h.api.util.estimate_tokens("abcde") == 2)
          h.api.state.set("done", true)
        end)
    "#,
    );
    assert_eq!(o.json("state/done.json"), serde_json::json!(true));
}

#[test]
fn v010_context_trimming_default_strategy() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&oa_text(&["one"])),
        sse(&oa_text(&["two"])),
        sse(&oa_text(&["three"])),
    ]));
    let code = format!(
        "{}\n{}",
        crate::harness::vm::DEFAULT_INIT,
        r#"
        local d = require("clanker.defaults")
        d.setup{ context = function(messages, info)
          assert(info.limit > 0 and info.reserve > 0 and info.system_tokens > 0)
          assert(#info.tokens == #messages and info.total > 0 and info.model)
          info.limit, info.reserve = 400, 50
          return d.fit_context(messages, info)
        end }
        "#
    );
    let msg = |c: char| std::iter::repeat_n(c, 600).collect::<String>();
    let o = run(
        &code,
        Script {
            env: mock_env(&url),
            inputs: vec![msg('a'), msg('b'), msg('c')],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains(&msg('a')));
    assert!(!reqs[2].contains(&msg('a')) && !reqs[2].contains(&msg('b')));
    assert!(reqs[2].contains(&msg('c')));
    assert!(
        reqs[2].contains("[4 earlier messages omitted]"),
        "{}",
        reqs[2]
    );
    let id = &o.run_ids()[0];
    let evs = o.run_events(id);
    let trims: Vec<u64> = evs
        .iter()
        .filter_map(|e| match &e.body {
            crate::harness::events::EventBody::Custom { name, data }
                if name == "context.trimmed" =>
            {
                data["omitted"].as_u64()
            }
            _ => None,
        })
        .collect();
    assert_eq!(trims, [2, 4]);
    // the file keeps everything
    let users = evs
        .iter()
        .filter(|e| e.body.type_name() == "user.message")
        .count();
    assert_eq!(users, 3);
}

#[test]
fn v010_context_false_sends_everything() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["1"])), sse(&oa_text(&["2"]))]));
    let code = format!(
        "{}\n{}",
        crate::harness::vm::DEFAULT_INIT,
        r#"require("clanker.defaults").setup{ context = function() error("not called") end }
           require("clanker.defaults").setup{ context = false }"#
    );
    let o = run(
        &code,
        Script {
            env: mock_env(&url),
            inputs: vec!["first".into(), "second".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[1].contains("first") && reqs[1].contains("second"));
    assert!(!reqs[1].contains("omitted"));
}

#[test]
fn v010_context_windows_resolve() {
    let o = run_ok(
        r#"
        h.api.config.set{ providers = {
          x = { kind = "openai", api_key = "k", models = { "m1", "zzz" },
                context_window = 1000, context_windows = { m1 = 5000 }, max_tokens = 777 },
          y = { kind = "openai", api_key = "k", models = { "claude-sonnet-4", "mystery" } },
        } }
        assert(h.api.model.context_window("x/m1").limit == 5000)
        assert(h.api.model.context_window("x/zzz").limit == 1000)
        assert(h.api.model.context_window("x/zzz").reserve == 777)
        local c = h.api.model.context_window("y/claude-sonnet-4")
        assert(c.limit == 200000 and c.source == "builtin" and c.reserve == 4096)
        local f = h.api.model.context_window("y/mystery")
        assert(f.limit == 32768 and f.source == "fallback")
        h.api.state.set("cw", true)
    "#,
    );
    assert_eq!(o.json("state/cw.json"), serde_json::json!(true));
}

#[test]
fn v010_fs_is_off_by_default_and_confined() {
    let dir = temp_dir("fs");
    let root = dir.join("notes");
    let outside = dir.join("outside");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(root.join("a.md"), "hello world\nTODO: x\n").unwrap();
    std::fs::write(root.join("sub/b.md"), "deep todo here\n").unwrap();
    std::fs::write(root.join("sub/c.txt"), "nothing").unwrap();
    std::fs::write(outside.join("secret.txt"), "TOP SECRET").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link.txt")).unwrap();
    let code = format!(
        r#"
        local root = "{root}"
        local function fails(f, pat, ...)
          local ok, err = pcall(f, ...)
          assert(not ok, "expected an error")
          assert(tostring(err):find(pat, 1, true), tostring(err))
        end
        -- off by default
        assert(h.api.fs.allowed() == nil)
        fails(h.api.fs.read, "file access is off", root .. "/a.md")
        fails(h.api.fs.allow, "root", {{ roots = {{ root .. "/missing" }} }})
        h.api.fs.allow{{ roots = {{ root }} }}
        assert(h.api.fs.allowed().write == false)
        local t, trunc = h.api.fs.read("a.md")
        assert(t == "hello world\nTODO: x\n" and trunc == false)
        local t2, trunc2 = h.api.fs.read(root .. "/a.md", {{ max_bytes = 5 }})
        assert(t2 == "hello" and trunc2 == true)
        assert(h.api.fs.stat("sub").type == "dir" and h.api.fs.stat("nope") == nil)
        local names = {{}}
        for _, e in h.api.fs.list() do table.insert(names, e.name) end
        assert(table.concat(names, ",") == "a.md,escape,link.txt,sub", table.concat(names, ","))
        local g = h.api.fs.glob("**/*.md")
        assert(#g == 2 and g[1]:find("a.md") and g[2]:find("b.md"), #g)
        local hits = h.api.fs.search("todo", {{ ignore_case = true }})
        assert(#hits == 2 and hits[1].line == 2, #hits)
        assert(#h.api.fs.search("todo") == 1)
        -- escapes
        fails(h.api.fs.read, "outside the allowed roots", "../outside/secret.txt")
        fails(h.api.fs.read, "outside the allowed roots", root .. "/../outside/secret.txt")
        fails(h.api.fs.read, "outside the allowed roots", "escape/secret.txt")
        fails(h.api.fs.read, "outside the allowed roots", "link.txt")
        fails(h.api.fs.read, "outside the allowed roots", "/etc/passwd")
        fails(h.api.fs.list, "outside the allowed roots", "escape")
        -- writing needs write = true
        fails(h.api.fs.write, "writing is off", "new.txt", "x")
        fails(h.api.fs.mkdir, "writing is off", "d")
        fails(h.api.fs.read, "fs:", "nothere/../../outside/secret.txt")
        h.api.state.set("fs1", true)
        "#,
        root = root.display()
    );
    let o = run_in(&dir, &code, Script::default());
    o.assert_ok();
    assert_eq!(o.json("state/fs1.json"), serde_json::json!(true));
    let code3 = format!(
        r#"
        local root = "{root}"
        local function fails(f, pat, ...)
          local ok, err = pcall(f, ...)
          assert(not ok, "expected an error")
          assert(tostring(err):find(pat, 1, true), tostring(err))
        end
        h.api.fs.allow{{ roots = {{ root }}, write = true }}
        assert(h.api.fs.mkdir("made/deeper"))
        assert(h.api.fs.write("made/deeper/n.txt", "one") == 3)
        assert(h.api.fs.append("made/deeper/n.txt", "+two") == 4)
        assert(h.api.fs.read("made/deeper/n.txt") == "one+two")
        fails(h.api.fs.write, "outside the allowed roots", "escape/pwned.txt", "x")
        fails(h.api.fs.write, "outside the allowed roots", "link.txt", "x")
        fails(h.api.fs.write, "outside the allowed roots", "../pwned.txt", "x")
        fails(h.api.fs.write, "is a directory", "made", "x")
        h.api.state.set("fs_done", true)
        "#,
        root = root.display()
    );
    let o = run_in(&dir, &code3, Script::default());
    o.assert_ok();
    assert_eq!(o.json("state/fs_done.json"), serde_json::json!(true));
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "TOP SECRET"
    );
    assert!(!outside.join("pwned.txt").exists() && !dir.join("pwned.txt").exists());
}

#[test]
fn v010_run_finished_hook_and_background_notice() {
    use crate::harness::host::Mode;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, _reqs) = rt.block_on(serve(vec![sse(&oa_text(&["Hi"]))]));
    let code = format!(
        "{}\n{}",
        crate::harness::vm::DEFAULT_INIT,
        r#"
        local d = require("clanker.defaults")
        h.api.hook.on("run_finished", function(run, info)
          h.api.state.set("finished", info.name)
          assert(run.id == info.id)
          -- the default notice is quiet for the conversation in front ...
          d.on_run_finished(run, info)
          -- ... and speaks up for one that is not
          d.on_run_finished(run, { id = "other", name = "Rust question" })
          d.opts.background_notice = false
          d.on_run_finished(run, { id = "other", name = "Silenced" })
        end)
        "#
    );
    let o = run(
        &code,
        Script {
            mode: Mode::Tui,
            env: mock_env(&url),
            inputs: vec!["hello there".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(
        o.json("state/finished.json"),
        serde_json::json!("hello there")
    );
    let infos = o.infos();
    assert!(
        infos
            .iter()
            .any(|n| n == "“Rust question” finished — /resume to view"),
        "{infos:?}"
    );
    assert!(
        !infos
            .iter()
            .any(|n| n.contains("hello there") || n.contains("Silenced"))
    );
}

// ---- docs/MCP.md: every snippet is checked --------------------------------------

/// A minimal Streamable-HTTP MCP server: one tool, `lookup`, behind a bearer token.
fn mock_mcp_http(req: &str) -> crate::testutil::Canned {
    use crate::testutil::{Canned, status};
    let body = req.split("\r\n\r\n").nth(1).unwrap_or("");
    let msg: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    if !req
        .to_ascii_lowercase()
        .contains("authorization: bearer tok-123")
    {
        return status(401, r#"{"error":"unauthorized"}"#);
    }
    let id = msg["id"].clone();
    let result = match msg["method"].as_str().unwrap_or("") {
        "initialize" => serde_json::json!({"protocolVersion": "2025-06-18",
            "capabilities": {"tools": {}}, "serverInfo": {"name": "mock-docs", "version": "1"}}),
        "tools/list" => {
            serde_json::json!({"tools": [{"name": "lookup", "description": "Look up docs",
            "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]}}]})
        }
        "tools/call" => serde_json::json!({"content": [{"type": "text",
            "text": format!("docs for {}", msg["params"]["arguments"]["q"].as_str().unwrap_or(""))}]}),
        _ => return status(202, ""),
    };
    Canned {
        headers: "Mcp-Session-Id: sess-1\r\n".into(),
        ..status(
            200,
            &serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        )
    }
}

#[test]
fn mcp_guide_snippets() {
    use crate::harness::host::Mode;
    use crate::testutil::serve_fn;
    let md = include_str!("../../docs/MCP.md");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _g = rt.enter();
    let (url, reqs) = rt.block_on(serve_fn(mock_mcp_http));
    let lua = mlua::Lua::new();
    let mut ran = 0;
    for (i, block) in md.split("```lua\n").skip(1).enumerate() {
        let code = block.split("```").next().unwrap_or("");
        // Every block compiles.
        if let Err(e) = lua.load(code).into_function() {
            panic!("MCP.md lua block {i} does not compile: {e}\n{code}");
        }
        if code.contains("-- example only") {
            continue;
        }
        let mut code = code.replace("\"clanker-ref-mcp\"", &format!("{:?}", ref_mcp()));
        if code.contains("type = \"http\"") {
            code.push_str("\nassert(ok, tostring(err))\nassert(h.api.tool.get(\"docs_lookup\"))\nlocal r = h.api.tool.call(\"docs_lookup\", { q = \"mcp\" })\nassert(r.content == \"docs for mcp\", r.content)\n");
        }
        code.push_str(&format!("\nh.api.state.set(\"snippet_{i}\", true)\n"));
        let o = run(
            &code,
            Script {
                mode: Mode::Tui,
                env: vec![
                    ("DOCS_MCP_URL".into(), format!("{url}/mcp")),
                    ("DOCS_MCP_TOKEN".into(), "tok-123".into()),
                ],
                ..Default::default()
            },
        );
        o.assert_ok();
        assert_eq!(
            o.json(&format!("state/snippet_{i}.json")),
            serde_json::json!(true),
            "block {i} ran to the end"
        );
        ran += 1;
    }
    assert!(ran >= 10, "ran {ran} blocks");
    let seen = reqs.lock().unwrap().join("\n");
    assert!(
        seen.contains("tools/call") && seen.contains("mcp-session-id: sess-1")
            || seen.contains("Mcp-Session-Id: sess-1"),
        "session id sent back"
    );
    // JSON client configs parse and name `mcp-serve`.
    let mut n = 0;
    for block in md.split("```json\n").skip(1) {
        let j: serde_json::Value =
            serde_json::from_str(block.split("```").next().unwrap()).unwrap();
        assert_eq!(j["mcpServers"]["clanker"]["args"][0], "mcp-serve");
        n += 1;
    }
    assert_eq!(n, 2);
}

#[test]
fn v010_files_example_attaches_and_reads_notes() {
    use crate::harness::host::Mode;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["ok"]))]));
    let dir = temp_dir("files-example");
    std::fs::create_dir_all(dir.join("home/notes")).unwrap();
    std::fs::write(dir.join("home/notes/todo.md"), "buy milk\n").unwrap();
    let mut env = mock_env(&url);
    env.push(("HOME".into(), dir.join("home").display().to_string()));
    let o = run_in(
        &dir,
        include_str!("../../examples/files.lua"),
        Script {
            mode: Mode::Tui,
            env,
            inputs: vec!["/attach todo.md".into(), "what is on my list?".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(reqs[0].contains("[attachment: todo.md]") && reqs[0].contains("buy milk"));
    assert!(reqs[0].contains("notes_read") && reqs[0].contains("notes_search"));
}

// ----- v0.11: layouts, panes, floats ------------------------------------------

/// A TUI frontend fed everything the harness sent, drawn at `w` x `h`.
fn v011_front(o: &Outcome, w: u16, h: u16) -> (crate::tui_app::App, String) {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = crate::tui_app::App::new(tx);
    for e in &o.events {
        app.on_front(e.clone());
    }
    let s = v011_draw(&mut app, w, h);
    (app, s)
}

fn v011_draw(app: &mut crate::tui_app::App, w: u16, h: u16) -> String {
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::view::draw(f, app)).unwrap();
    let buf = term.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn v011_contents(o: &Outcome, id: &str) -> Vec<crate::harness::front::UiOp> {
    o.ui_ops()
        .into_iter()
        .filter(
            |op| matches!(op, crate::harness::front::UiOp::PaneContent { id: i, .. } if i == id),
        )
        .collect()
}

fn v011_text(op: &crate::harness::front::UiOp) -> String {
    use crate::harness::front::{PBlock, UiOp};
    let UiOp::PaneContent { blocks, error, .. } = op else {
        return String::new();
    };
    if let Some(e) = error {
        return format!("ERROR {e}");
    }
    let spans =
        |s: &[crate::harness::front::PSpan]| s.iter().map(|x| x.text.clone()).collect::<String>();
    blocks
        .iter()
        .map(|b| match b {
            PBlock::Line { spans: s } => spans(s),
            PBlock::List { items, selected } => format!(
                "list[{}] sel={selected:?}",
                items.iter().map(|i| spans(i)).collect::<Vec<_>>().join("|")
            ),
            PBlock::Gauge { ratio, label, .. } => format!("gauge {label} {ratio:.2}"),
            PBlock::Table { rows, .. } => format!("table {}", rows.len()),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn v011_defaults_declare_the_builtin_layout_and_switch() {
    use crate::harness::front::UiOp;
    use crate::harness::host::Mode;
    let o = run(
        r#"
        local d = require("clanker.defaults")
        d.setup()
        local ui = h.api.ui
        -- the declared layout reads back in the same form
        local l = ui.get_layout()
        assert(l[1] == "col" and l[2].pane == "header" and l[2].size == 1)
        assert(l[3].pane == "chats" and l[3].fill == 1 and l[3].min == 3 and l[5].pane == "footer")
        assert(l[4].size == "auto")
        -- bad trees raise
        assert(not pcall(ui.layout, { "diagonal", { pane = "chats" } }))
        assert(not pcall(ui.layout, { "col", { pane = "chats" }, { pane = "chats" } }))
        assert(not pcall(ui.layout, { "col", { pane = "x", size = "huge" } }))
        assert(not pcall(ui.layout, { "col", { pane = "bad id!" } }))
        -- resize and visibility
        assert(ui.resize("header", 1) == 2 and ui.resize("header", -5) == 1)
        assert(ui.resize("chats", 2) == 3)
        assert(ui.get_layout()[3].fill == 3)
        assert(not pcall(ui.resize, "input", 1))
        assert(not pcall(ui.resize, "nope", 1))
        assert(ui.visible("header"))
        assert(ui.toggle("header") == false and not ui.visible("header"))
        ui.set_visible("header", true)
        assert(not pcall(d.set_layout, "nope"))
        local names = d.layout_names()
        assert(#names == 2 and names[1] == "default" and names[2] == "zen")
        assert(not pcall(ui.focus, "nope"))
        ui.focus("input")
        d.set_layout("default")
        "#,
        Script {
            mode: Mode::Tui,
            inputs: vec!["/layout zen".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let layouts: Vec<_> = o
        .ui_ops()
        .into_iter()
        .filter_map(|op| match op {
            UiOp::Layout { tree } => Some(tree),
            _ => None,
        })
        .collect();
    // setup() declares exactly the built-in layout
    assert_eq!(layouts[0], Some(crate::layout::default_tree()));
    // :layout zen: no header or footer
    let last = layouts.last().unwrap().clone().unwrap();
    assert_eq!(last.panes(), vec!["chats", "input"]);
    assert_eq!(o.json("state/clanker.layout.json"), "zen");
    let (_, screen) = v011_front(&o, 60, 12);
    // no header row on top, the input box is the last thing (no footer)
    let first = screen.lines().next().unwrap();
    assert!(!first.contains("tools") && !first.contains('│'), "{screen}");
    assert!(screen.lines().last().unwrap().starts_with('╰'), "{screen}");
}

#[test]
fn v011_lua_panes_render_keys_refresh_and_errors() {
    use crate::harness::front::UiOp;
    use crate::harness::host::Mode;
    let o = run(
        r##"
        h.api.config.set{ lua = { timeout_ms = 100 } }
        local ui = h.api.ui
        ui.layout{ "row", { pane = "board", size = 20 }, { pane = "chats" } }
        ui.pane{
            id = "board", title = "Board", state = { sel = 1, keys = {} },
            render = function(ctx)
                return {
                    "plain line",
                    { text = "styled", style = "accent", bold = true },
                    { "a", { text = "b", fg = "#ff0000" } },
                    { widget = "list", items = { "one", "two", "three" }, selected = ctx.state.sel },
                    { widget = "gauge", value = 3, max = 4, label = "ctx" },
                    { widget = "table", header = { "k", "v" }, rows = { { "a", 1 }, { "b", 2 } } },
                    "w=" .. ctx.width .. " h=" .. ctx.height .. " f=" .. tostring(ctx.focused),
                    "keys=" .. table.concat(ctx.state.keys, ","),
                }
            end,
            on_key = function(ctx, key)
                table.insert(ctx.state.keys, key)
                if key == "j" then ctx.state.sel += 1 end
            end,
        }
        local ticks = 0
        ui.pane{ id = "ticker", render = function() ticks += 1 return "tick " .. ticks end,
            refresh = { every_ms = 50 } }
        ui.pane{ id = "evt", render = function(ctx) return "got " .. tostring(ctx.state.last) end,
            on_event = function(ctx, ev, a) ctx.state.last = ev .. ":" .. tostring(a) end,
            refresh = { on = { "my_event" } } }
        ui.pane{ id = "bad", render = function() error("kaboom") end }
        ui.pane{ id = "slow", render = function() while true do end end }
        ui.pane{ id = "badwidget", render = function() return { widget = "pie" } end }
        assert(not pcall(ui.pane, { id = "x" }))
        assert(not pcall(ui.pane, { id = "x", render = print, border = "wavy" }))
        assert(not pcall(ui.pane, { id = "header", render = print }))
        assert(not pcall(ui.pane, { id = "has space", render = print }))
        assert(not pcall(ui.pane, { id = "x", render = print, refresh = { on = { "bad event!" } } }))
        ui.pane{ id = "header", title = "Top", border = "double" }
        assert(#ui.panes() >= 9)
        assert(ui.pane_state("board").sel == 1)
        h.api.keymap.set("pane:board", "J", function() ui.pane_state("board").sel = 3 ui.refresh("board") end)
        assert(not pcall(h.api.keymap.set, "pane:", "J", "help"))
        h.api.hook.on("ready", function()
            h.api.hook.emit("my_event", 42)
        end)
        "##,
        Script {
            mode: Mode::Tui,
            inputs: vec![
                "\u{0}pane:size:board:18:10:1".into(),
                "\u{0}pane:key:board:j".into(),
                "\u{0}pane:key:board:<C-x>".into(),
            ],
            linger: std::time::Duration::from_millis(400),
            ..Default::default()
        },
    );
    let board = v011_contents(&o, "board");
    let last = v011_text(board.last().unwrap());
    assert!(last.contains("plain line\nstyled\nab"), "{last}");
    assert!(last.contains("list[one|two|three] sel=Some(1)"), "{last}");
    assert!(
        last.contains("gauge ctx 0.75") && last.contains("table 2"),
        "{last}"
    );
    assert!(last.contains("w=18 h=10 f=true"), "{last}");
    assert!(last.contains("keys=j,<C-x>"), "{last}");
    // the timer re-renders
    let ticks = v011_contents(&o, "ticker").len();
    assert!(ticks >= 3, "ticker rendered {ticks} times");
    // events reach on_event with their arguments
    let evt: Vec<String> = v011_contents(&o, "evt").iter().map(v011_text).collect();
    assert!(evt.contains(&"got my_event:42".to_string()), "{evt:?}");
    // errors and timeouts show in the pane, nothing else breaks
    let bad = v011_text(v011_contents(&o, "bad").last().unwrap());
    assert!(bad.starts_with("ERROR") && bad.contains("kaboom"), "{bad}");
    let slow = v011_text(v011_contents(&o, "slow").last().unwrap());
    assert!(slow.starts_with("ERROR"), "{slow}");
    let bw = v011_text(v011_contents(&o, "badwidget").last().unwrap());
    assert!(bw.contains("unknown pane widget 'pie'"), "{bw}");
    // builtin panes take a title and border
    let defs = o
        .ui_ops()
        .into_iter()
        .rev()
        .find_map(|op| match op {
            UiOp::Panes { items } => Some(items),
            _ => None,
        })
        .unwrap();
    let hd = defs.iter().find(|d| d.id == "header").unwrap();
    assert_eq!(
        (hd.kind.as_str(), hd.border.as_deref()),
        ("builtin", Some("double"))
    );
    // the frontend draws it: a 20-column sidebar left of the chats
    let (_, screen) = v011_front(&o, 60, 14);
    let first: Vec<&str> = screen.lines().collect();
    assert!(first[0].starts_with("╭ Board"), "{screen}");
    assert!(screen.contains("plain line"), "{screen}");
    assert!(screen.contains("▸ two"), "{screen}");
}

#[test]
fn v011_floats_open_close_and_hot_reload_keeps_layout() {
    use crate::harness::front::{FrontEvent, HostCmd, UiOp};
    use crate::harness::host::{ConfigSource, spawn};
    let dir = temp_dir("v011-reload");
    let cfg_dir = dir.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let init = cfg_dir.join("init.lua");
    let body = |side: &str| {
        format!(
            r#"
            local ui = h.api.ui
            ui.layout{{ "col", {{ pane = "{side}", size = 3 }}, {{ pane = "chats" }}, {{ pane = "input", size = "auto" }} }}
            ui.pane{{ id = "{side}", title = "{side}", render = function() return "{side} body" end }}
            ui.float{{ id = "pop", title = "Pop", width = 20, height = 5, render = function() return "popped" end,
                on_close = function() h.api.state.set("closed", true) end }}
            "#
        )
    };
    std::fs::write(&init, body("alpha")).unwrap();
    let mut o = opts(&dir, "", &Script::default());
    o.config = ConfigSource::File(init.clone());
    o.mode = crate::harness::host::Mode::Tui;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let evs = rt.block_on(async move {
        let mut h = spawn(o);
        let mut evs = vec![];
        let mut gens = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            match tokio::time::timeout(std::time::Duration::from_millis(300), h.rx.recv()).await {
                Ok(Some(ev)) => {
                    if matches!(ev, FrontEvent::Ready { .. }) {
                        gens += 1;
                        if gens == 1 {
                            std::fs::write(&init, body("beta")).unwrap();
                            let _ = h.tx.send(HostCmd::Reload);
                        }
                    }
                    evs.push(ev);
                }
                Ok(None) => break,
                Err(_) if gens >= 2 => {
                    let _ = h.tx.send(HostCmd::PaneClosed { id: "pop".into() });
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    break;
                }
                Err(_) => {}
            }
        }
        let _ = h.tx.send(HostCmd::Shutdown);
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), h.rx.recv()).await
        {
            evs.push(ev);
        }
        let _ = h.thread.join();
        evs
    });
    let o = Outcome {
        events: evs,
        dir: dir.clone(),
    };
    o.assert_ok();
    // after the reload the new layout and pane replace the old ones
    let (mut app, screen) = v011_front(&o, 50, 16);
    assert!(
        screen.contains("beta body") && !screen.contains("alpha"),
        "{screen}"
    );
    assert!(app.pane_defs.iter().all(|d| d.id != "pop"), "float closed");
    assert_eq!(o.json("state/closed.json"), true);
    // a float drawn over the layout, focused when opened
    app.on_ui(UiOp::Panes {
        items: o
            .ui_ops()
            .into_iter()
            .rev()
            .find_map(|op| match op {
                UiOp::Panes { items } if items.iter().any(|d| d.id == "pop") => Some(items),
                _ => None,
            })
            .unwrap(),
    });
    app.on_ui(UiOp::PaneContent {
        id: "pop".into(),
        blocks: vec![crate::harness::front::PBlock::Line {
            spans: vec![crate::harness::front::PSpan {
                text: "popped".into(),
                ..Default::default()
            }],
        }],
        error: None,
    });
    let screen = v011_draw(&mut app, 50, 16);
    assert!(
        screen.contains("╭ Pop") && screen.contains("popped"),
        "{screen}"
    );
}

#[test]
fn v011_layout_example_loads_and_draws() {
    use crate::harness::host::Mode;
    let o = run(
        include_str!("../../examples/layout.lua"),
        Script {
            mode: Mode::Tui,
            inputs: vec![
                "\u{0}pane:size:schedules:28:6:1".into(),
                "/notes".into(),
                "\u{0}pane:key:notes:h".into(),
                "\u{0}pane:key:notes:i".into(),
            ],
            linger: std::time::Duration::from_millis(200),
            ..Default::default()
        },
    );
    o.assert_ok();
    let sched = v011_text(v011_contents(&o, "schedules").last().unwrap());
    assert!(sched.contains("no reminders"), "{sched}");
    let tools = v011_text(v011_contents(&o, "tools").last().unwrap());
    assert!(tools.starts_with("table"), "{tools}");
    let ctx = v011_text(v011_contents(&o, "context").last().unwrap());
    assert!(
        ctx.contains("no conversation") || ctx.contains("gauge"),
        "{ctx}"
    );
    let notes = v011_text(v011_contents(&o, "notes").last().unwrap());
    assert_eq!(notes, "hi_");
    assert_eq!(o.json("state/example.notes.json"), "hi");
    let (app, screen) = v011_front(&o, 100, 30);
    // ASCII borders and glyphs everywhere
    assert!(screen.is_ascii(), "{screen}");
    assert!(
        screen.contains("+ Schedules ") && screen.contains("+ Notes (Esc closes) "),
        "{screen}"
    );
    assert_eq!(app.pane_focus.as_deref(), Some("notes"));
    assert!(screen.contains(" NOTES "), "{screen}");
}

#[test]
fn v011_transcript_pane_embeds_a_run() {
    use crate::harness::front::UiOp;
    use crate::harness::host::Mode;
    let o = run(
        r#"
        local r = h.api.loop.start(function(run)
            run:user("embedded hello")
            h.api.time.sleep(0.1)
            run:user("live line")
            run:receive()
        end, { name = "side chat" })
        h.api.time.sleep(0.03)
        local ui = h.api.ui
        ui.layout{ "row", { pane = "chats" }, { pane = "log", size = 30 } }
        ui.pane{ id = "log", run = r }
        assert(ui.panes()[#ui.panes()].kind == "transcript")
        h.api.time.sleep(0.2)
        "#,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    assert!(o.ui_ops().iter().any(
        |op| matches!(op, UiOp::Embed { id, name, .. } if id == "log" && name == "side chat")
    ));
    let (app, screen) = v011_front(&o, 70, 12);
    assert!(screen.contains("╭ side chat"), "{screen}");
    assert!(screen.contains("embedded hello"), "{screen}");
    // events after the history arrive live
    assert!(screen.contains("live line"), "{screen}");
    assert!(app.embeds.contains_key("log"));
}

// ---- v0.11.1: bugs found while writing the manual -----------------------------

#[test]
fn v0111_reload_hook_fires_with_generations() {
    use crate::harness::front::{FrontEvent, HostCmd};
    use crate::harness::host::{ConfigSource, spawn};
    let dir = temp_dir("reloadhook");
    let cfg_dir = dir.join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let init = cfg_dir.join("init.lua");
    std::fs::write(
        &init,
        "h.api.hook.on('reload', function(i) h.api.log.info('RELOAD ' .. i.generation .. ' ' .. tostring(i.previous)) end)",
    )
    .unwrap();
    let mut o = opts(&dir, "", &Script::default());
    o.config = ConfigSource::File(init.clone());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let seen = rt.block_on(async move {
        let mut h = spawn(o);
        let mut readies = 0;
        let mut seen = None;
        while let Ok(Some(ev)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), h.rx.recv()).await
        {
            if matches!(ev, FrontEvent::Ready { .. }) {
                readies += 1;
                if readies == 1 {
                    let _ = h.tx.send(HostCmd::Reload);
                }
            }
            if let FrontEvent::Notify { text, .. } = &ev {
                if text.starts_with("RELOAD ") {
                    seen = Some(text.clone());
                    break;
                }
            }
        }
        let _ = h.tx.send(HostCmd::Shutdown);
        let _ = h.thread.join();
        seen
    });
    let seen = seen.expect("reload hook fired");
    let parts: Vec<&str> = seen.split(' ').collect();
    let (g, p): (u64, u64) = (parts[1].parse().unwrap(), parts[2].parse().unwrap());
    assert!(g > p, "{seen}");
}

#[test]
fn v0111_default_attachment_keys_are_actions_not_typed_text() {
    use crate::harness::host::Mode;
    let o = run(
        r#"
        require("clanker.defaults").setup{ text = { attachment = "{n}: {name}" } }
        local found = {}
        for _, k in h.api.keymap.list() do
          if k.lhs == "<A-v>" or k.lhs == "<A-x>" or k.lhs == "go" or (k.mode == "n" and k.lhs == "<Space>x") then
            assert(k.action, k.mode .. " " .. k.lhs .. " is not an action: " .. tostring(k.keys))
            found[k.action] = true
          end
        end
        assert(found.preview_attachment and found.remove_attachment and found.open_attachment)
        h.api.ui.action("clear_attachments")
        assert(h.api.ui.get_option("text.attachment") == "{n}: {name}")
        h.api.state.set("ok", true)
        "#,
        Script {
            mode: Mode::Tui,
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.json("state/ok.json"), serde_json::json!(true));
}

#[test]
fn v0111_provider_key_from_secrets_toml() {
    // A key only in <config dir>/secrets.toml (not the environment) is used
    // for requests, and providers report has_key.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_text(&["ok"]))]));
    let o = run(
        crate::harness::vm::DEFAULT_INIT,
        Script {
            env: vec![("OPENAI_BASE_URL".into(), format!("{url}/v1"))],
            files: vec![(
                "secrets.toml".into(),
                "OPENAI_API_KEY = \"sk-from-file\"\n".into(),
            )],
            inputs: vec!["hi".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    let reqs = rt.block_on(reqs).unwrap();
    assert!(
        reqs[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer sk-from-file"),
        "{}",
        reqs[0]
    );
}

// ---- v0.12: storage migration, event recording, scoping -------------------

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        let t = to.join(e.file_name());
        if p.is_dir() {
            copy_tree(&p, &t);
        } else {
            std::fs::copy(&p, &t).unwrap();
        }
    }
}

/// A v0.11 data directory (schedules as files, default state under
/// `state/global/`, event lines without `run_id`) is migrated once on start,
/// and everything in it still reads, fires and replays.
#[test]
fn v012_migrates_a_v011_data_dir_once() {
    let dir = temp_dir("migrate");
    let fixture =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/data-v0.11");
    copy_tree(&fixture, &dir.join("data"));
    let rid = "20261201-101010-ab12";
    let conv = dir.join("data/runs").join(rid).join("conversation.jsonl");
    let old_lines = std::fs::read_to_string(&conv).unwrap();
    let code = r#"
        h.api.handler.register("tick", function(args, schedule)
            h.api.state.set("ticked", { n = args.n, run = schedule.run, id = schedule.id })
        end)
        assert(h.api.state.get("counter") == 5, "default-namespace state migrated")
        assert(h.api.state.get("theme") == "dark")
        assert(h.api.state.ns("model").get("note").a == 1, "other namespaces untouched")
        local r = h.api.run.open("old chat")
        assert(r:state().get("progress") == 3)
        h.api.state.set("old_msgs", #r:messages())
        local later = h.api.schedule.get("s-old-later")
        assert(later and later.every == 86400 and later.fired == 2 and later.source == "model")
        h.api.state.set("old_replay", h.api.replay("old chat").stats)
    "#;
    let o = run_in(
        &dir,
        code,
        Script {
            linger: std::time::Duration::from_millis(500),
            ..Default::default()
        },
    );
    o.assert_ok();
    let data = dir.join("data");
    let sch = o.json("schedules.json");
    let ids: Vec<&str> = sch["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["s-old-later"], "the due one-shot fired and is gone");
    assert!(!data.join("schedules").exists());
    assert_eq!(
        std::fs::read_dir(data.join("schedules.v011-migrated"))
            .unwrap()
            .count(),
        2,
        "old files kept aside"
    );
    assert!(!data.join("state/global").exists());
    assert_eq!(o.json("state/counter.json"), 5);
    assert_eq!(
        o.json("state/ticked.json"),
        serde_json::json!({"n": 7, "run": rid, "id": "s-old-due"})
    );
    assert!(o.json("state/old_msgs.json").as_u64().unwrap() >= 2);
    assert_eq!(o.json("state/old_replay.json")["tool_interrupted"], 1);
    // The old lines are untouched; new ones carry the run id.
    let now = std::fs::read_to_string(&conv).unwrap();
    assert!(now.starts_with(&old_lines));
    let evs = o.run_events(rid);
    assert_eq!(evs[0].run_id, "");
    assert!(evs.iter().skip(7).all(|e| e.run_id == rid));
    assert!(
        evs.iter()
            .any(|e| matches!(&e.body, EventBody::ScheduleFired { schedule_id, .. } if schedule_id == "s-old-due"))
    );
    let log = std::fs::read_to_string(data.join("logs/harness.log")).unwrap();
    assert!(
        log.contains("migrated 2 schedule(s) to schedules.json"),
        "{log}"
    );
    assert!(
        log.contains("migrated 2 state key(s) from state/global/"),
        "{log}"
    );
    // A second start finds nothing to migrate.
    let o2 = run_in(&dir, "h.api.state.set('again', true)", Script::default());
    o2.assert_ok();
    let log = std::fs::read_to_string(data.join("logs/harness.log")).unwrap();
    assert_eq!(log.matches("migrated 2 schedule(s)").count(), 1);
    assert!(!data.join("schedules.v011-migrated.2").exists());
}

/// Cooperative tool cancellation (grace period + `cancel.report`), the
/// interruption record, and `on_interrupt` transforming / suppressing what
/// the next turn sees.
#[test]
fn v012_cooperative_cancel_report_and_on_interrupt() {
    use crate::testutil::oa_tools;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&oa_tools(&[("c1", "coop", r#"{"n":1}"#)])),
        sse(&oa_tools(&[("c2", "stubborn", r#"{}"#)])),
        sse(&oa_text(&["ok"])),
    ]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }},
                          cancel = {{ grace_ms = 400 }} }}
        h.api.tool.define{{ name = "coop", input_schema = {{ n = "integer" }}, handler = function(a)
            local done = 0
            for i = 1, 200 do
                if h.api.cancel.requested() then
                    h.api.cancel.report{{ outcome = "partial", done = done }}
                    return "stopped after " .. done .. " steps"
                end
                pcall(h.api.time.sleep, 0.02)  -- the pending sleep raises on cancel
                done = i
            end
            return "all done"
        end }}
        h.api.tool.define{{ name = "stubborn", handler = function()
            while true do pcall(h.api.time.sleep, 0.05) end
        end }}
        h.api.hook.on("on_interrupt", function(info)
            h.api.state.set("info_" .. info.tool, {{ outcome = info.outcome, args = info.args,
                result = info.result, content = info.content, kind = info.kind }})
            if info.tool == "coop" then return {{ content = "REWRITTEN: " .. info.content }} end
            if info.tool == "stubborn" then return false end
        end)
        local chat = h.api.loop.start(function(run)
            while true do
                local m = run:receive(); if not m then return end
                run:user(m)
                local r = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
                for _, c in r.tool_calls do
                    h.api.spawn(function() h.api.time.sleep(0.15) run:cancel() end)
                    local t0 = h.api.time.now()
                    local out = h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id, source = "model" }})
                    h.api.state.set("out_" .. c.name, {{ content = out.content, cancelled = out.cancelled,
                        took = h.api.time.now() - t0 }})
                end
            end
        end, {{ name = "coop" }})
        h.api.hook.on("input", function(t) chat:send(t) end)
    "#
    );
    let o = run(
        &code,
        Script {
            inputs: vec!["one".into(), "two".into(), "three".into()],
            ..Default::default()
        },
    );
    o.assert_ok();
    // coop noticed the request within the grace period and reported.
    let coop = o.json("state/info_coop.json");
    assert_eq!(coop["outcome"], "partial");
    assert_eq!(coop["kind"], "tool");
    assert_eq!(coop["args"]["n"], 1);
    assert!(
        coop["result"]["content"]
            .as_str()
            .unwrap()
            .starts_with("stopped after"),
        "{coop}"
    );
    assert!(coop["result"]["reported"]["done"].as_u64().unwrap() >= 1);
    let out = o.json("state/out_coop.json");
    assert_eq!(out["cancelled"], true);
    assert!(out["content"].as_str().unwrap().starts_with("REWRITTEN: "));
    // stubborn ignored it: dropped after the grace period, outcome unknown.
    let st = o.json("state/info_stubborn.json");
    assert_eq!(st["outcome"], "unknown");
    let took = o.json("state/out_stubborn.json")["took"].as_f64().unwrap();
    assert!(
        (0.4..2.0).contains(&took),
        "dropped after the grace: {took}"
    );
    let id = &o.run_ids()[0];
    let ev = o.run_events(id);
    let ints: Vec<_> = ev
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::ToolCallInterrupted {
                name,
                outcome,
                args,
                result,
                ..
            } => Some((name.clone(), outcome.clone(), args.clone(), result.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(ints.len(), 2);
    assert_eq!(
        (ints[0].0.as_str(), ints[0].1.as_str()),
        ("coop", "partial")
    );
    assert_eq!(ints[0].2, serde_json::json!({"n": 1}));
    assert!(
        ints[0].3.as_ref().unwrap()["reported"]["done"]
            .as_u64()
            .is_some()
    );
    assert_eq!(
        (ints[1].0.as_str(), ints[1].1.as_str()),
        ("stubborn", "unknown")
    );
    assert_eq!(ints[1].3, None, "nothing returned");
    let fired: Vec<&str> = ev
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::HookFired { event, effect, .. } if event == "on_interrupt" => {
                Some(effect.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(fired, ["transformed", "cancelled"]);
    // What the next turn saw: the rewritten c1 result, and no trace of c2.
    let reqs = rt.block_on(reqs).unwrap();
    assert_eq!(reqs.len(), 3);
    assert!(
        reqs[2].contains("REWRITTEN: [tool call interrupted: outcome partial]"),
        "{}",
        reqs[2]
    );
    assert!(!reqs[2].contains("\"c2\""), "{}", reqs[2]);
    // And the replayed history is the same without re-running the hook.
    let msgs = crate::harness::api::run::events_to_messages(&ev, true);
    assert!(msgs.iter().any(|m| m.content.starts_with("REWRITTEN: ")));
    assert!(!msgs.iter().any(|m| m.tool_call_id.as_deref() == Some("c2")));
}

/// `run:stop()` is graceful: the running tool finishes, no new model
/// request starts, and the loop ends; `run:cancel()` stays immediate.
#[test]
fn v012_stop_is_graceful() {
    use crate::testutil::oa_tools;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&oa_tools(&[("c1", "work", r#"{}"#)]))]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }} }}
        h.api.tool.define{{ name = "work", handler = function()
            h.api.time.sleep(0.3)
            return "worked"
        end }}
        local chat = h.api.loop.start(function(run)
            while true do
                local m = run:receive(); if not m then h.api.state.set("receive_nil", true) return end
                run:user(m)
                for _ = 1, 3 do
                    local r = h.api.model.request{{ run = run, messages = run:messages(), tools = true }}
                    if r.stopped then h.api.state.set("refused", r.error) break end
                    for _, c in r.tool_calls do
                        h.api.spawn(function() h.api.time.sleep(0.1) run:stop() end)
                        local out = h.api.tool.call(c.name, c.arguments, {{ run = run, call_id = c.id, source = "model" }})
                        h.api.state.set("out", {{ content = out.content, cancelled = out.cancelled or false }})
                    end
                end
            end
        end, {{ name = "stopper" }})
        h.api.hook.on("input", function(t) chat:send(t) end)
    "#
    );
    let o = run(
        &code,
        Script {
            inputs: vec!["go".into()],
            linger: std::time::Duration::from_millis(300),
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(
        o.json("state/out.json"),
        serde_json::json!({"content": "worked", "cancelled": false}),
        "the tool call finished"
    );
    assert_eq!(o.json("state/refused.json"), "run stopped");
    assert_eq!(o.json("state/receive_nil.json"), true);
    let reqs = rt.block_on(reqs).unwrap();
    assert_eq!(reqs.len(), 1, "no new model request after stop");
    let ev = o.run_events(&o.run_ids()[0]);
    let types: Vec<String> = ev.iter().map(|e| e.body.type_name()).collect();
    assert_eq!(
        types,
        [
            "run.created",
            "user.message",
            "model.request",
            "model.response",
            "tool.call",
            "tool.result",
            "run.stopped"
        ]
    );
    assert!(matches!(&ev[6].body, EventBody::RunStopped { reason } if reason == "stopped"));
}

/// Context assembly hooks around the defaults' trimming strategy.
#[test]
fn v012_context_assembly_hooks_with_trimming() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![
        sse(&oa_text(&["one"])),
        sse(&oa_text(&["two"])),
        sse(&oa_text(&["three"])),
    ]));
    let code = format!(
        "{}\n{}",
        crate::harness::vm::DEFAULT_INIT,
        r#"
        local d = require("clanker.defaults")
        d.setup{ context = function(messages, info)
          info.limit, info.reserve = 400, 50
          return d.fit_context(messages, info)
        end }
        h.api.hook.on("pre_context_assembly", function(info)
          assert(info.run and info.tools ~= nil and info.system)
          h.api.state.update("pre", function(n) return (n or 0) + 1 end)
        end)
        h.api.hook.on("post_context_assembly", function(messages, info)
          h.api.state.set("post_saw", #messages)
          local out = { { role = "user", content = "[POST HOOK NOTE]" } }
          for _, m in messages do table.insert(out, m) end
          return out
        end)
        "#
    );
    let msg = |c: char| std::iter::repeat_n(c, 600).collect::<String>();
    let o = run(
        &code,
        Script {
            env: mock_env(&url),
            inputs: vec![msg('a'), msg('b'), msg('c')],
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.json("state/pre.json"), 3);
    // post_context_assembly sees the trimmed list (1 kept + the last user)
    assert!(o.json("state/post_saw.json").as_u64().unwrap() <= 2);
    let reqs = rt.block_on(reqs).unwrap();
    for r in &reqs {
        assert!(r.contains("[POST HOOK NOTE]"));
    }
    assert!(!reqs[2].contains(&msg('a')) && reqs[2].contains(&msg('c')));
    assert!(reqs[2].contains("earlier messages omitted"), "{}", reqs[2]);
    let evs = o.run_events(&o.run_ids()[0]);
    let fired: Vec<(String, String)> = evs
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::HookFired { event, effect, .. } => Some((event.clone(), effect.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(fired.len(), 6);
    assert_eq!(fired[0], ("pre_context_assembly".into(), "no-op".into()));
    assert_eq!(
        fired[1],
        ("post_context_assembly".into(), "transformed".into())
    );
}

/// Hook errors are logged, recorded and skipped; `on_error` sees every
/// recorded error; only a `fatal` hook aborts (and stops) the run.
#[test]
fn v012_hook_errors_on_error_and_fatal() {
    let o = run(
        r#"
        local errs = {}
        h.api.hook.on("on_error", function(e)
            table.insert(errs, { source = e.source, fatal = e.fatal, run = e.run ~= nil })
            h.api.state.set("errs", errs)
        end)
        h.api.hook.on("on_error", function() error("on_error itself broke") end, { priority = -1 })
        h.api.hook.on("run_start", function() error("observer broke") end)
        h.api.hook.on("post_tool_call", function() error("post broke") end)
        h.api.tool.define{ name = "t", handler = function() return "fine" end }
        h.api.tool.define{ name = "bad", handler = function() error("tool failed") end }
        h.api.loop.start(function(run)
            h.api.state.set("a", h.api.tool.call("t", {}, { run = run }).content)
            h.api.state.set("b", h.api.tool.call("bad", {}, { run = run }).is_error)
            h.api.hook.on("pre_tool_call", function() error("fatal one") end, { fatal = true })
            local ok, err = pcall(h.api.tool.call, "t", {}, { run = run })
            h.api.state.set("fatal", { ok = ok, err = tostring(err) })
            h.api.state.set("receive", run:receive() == nil)
        end, { name = "errs" })
    "#,
        Script {
            linger: std::time::Duration::from_millis(300),
            ..Default::default()
        },
    );
    assert_eq!(
        o.json("state/a.json"),
        "fine",
        "non-fatal post hook skipped"
    );
    assert_eq!(o.json("state/b.json"), true);
    let f = o.json("state/fatal.json");
    assert_eq!(f["ok"], false);
    assert!(f["err"].as_str().unwrap().contains("fatal one"));
    assert_eq!(o.json("state/receive.json"), true, "fatal stopped the run");
    let errs = o.json("state/errs.json");
    let sources: Vec<&str> = errs
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["source"].as_str().unwrap())
        .collect();
    for s in [
        "hook:run_start",
        "hook:post_tool_call",
        "tool:bad",
        "hook:pre_tool_call",
    ] {
        assert!(sources.contains(&s), "{sources:?}");
    }
    assert!(!sources.contains(&"hook:on_error"), "no recursion");
    assert!(
        errs.as_array()
            .unwrap()
            .iter()
            .any(|e| e["source"] == "hook:pre_tool_call" && e["fatal"] == true)
    );
    let id = &o.run_ids()[0];
    let ev = o.run_events(id);
    let recorded: Vec<(String, bool)> = ev
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Error { source, fatal, .. } => Some((source.clone(), *fatal)),
            _ => None,
        })
        .collect();
    assert!(
        recorded.contains(&("hook:run_start".into(), false)),
        "{recorded:?}"
    );
    assert!(recorded.contains(&("tool:bad".into(), false)));
    assert!(recorded.contains(&("hook:pre_tool_call".into(), true)));
    assert!(
        ev.iter()
            .any(|e| matches!(&e.body, EventBody::RunStopped { reason } if reason == "stopped")),
        "{:#?}",
        ev.iter().rev().take(4).collect::<Vec<_>>()
    );
    // Hook errors are logged as errors (the tool error is a result, not a
    // harness error).
    let e = o.errors();
    assert!(e.iter().any(|x| x.contains("observer broke")), "{e:#?}");
    assert!(!e.iter().any(|x| x.contains("tool failed")), "{e:#?}");
}

/// `run_id` on every line, `meta.json` fields, `model.delta` off, schedule
/// lifecycle events (`harness.jsonl` without a run), `schedule.add{["in"]}`.
#[test]
fn v012_meta_deltas_off_schedule_events_and_in() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, _reqs) = rt.block_on(serve(vec![sse(&oa_text(&["Hello ", "there"]))]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }},
                          record = {{ deltas = false }} }}
        assert(h.api.config.get("record.deltas") == false and h.api.config.get("record.delta_ms") == 250)
        assert(h.api.config.get("cancel.grace_ms") == 2000)
        h.api.handler.register("noop", function() end)
        local id = h.api.schedule.add{{ handler = "noop", ["in"] = 3600 }}
        local s = h.api.schedule.get(id)
        assert(s.due > h.api.time.now() + 3500 and s.due < h.api.time.now() + 3700)
        assert(not pcall(h.api.schedule.add, {{ handler = "noop", delay = 1, ["in"] = 1 }}))
        h.api.schedule.cancel(id)
        h.api.loop.start(function(parent)
            parent:user("hi")
            h.api.model.request{{ run = parent, messages = parent:messages() }}
            local child = h.api.loop.start(function(c) c:user("child") end, {{ name = "child" }})
            local orphan = h.api.loop.start(function(c) end, {{ name = "orphan", parent = false }})
            local sid = h.api.schedule.add{{ handler = "noop", ["in"] = 60, run = child }}
            h.api.schedule.cancel(sid)
            h.api.state.set("meta", {{ parent = parent:meta(), child = child:meta(), orphan = orphan:meta() }})
        end, {{ name = "parent" }})
    "#
    );
    let o = run(
        &code,
        Script {
            linger: std::time::Duration::from_millis(300),
            ..Default::default()
        },
    );
    o.assert_ok();
    let m = o.json("state/meta.json");
    let pid = m["parent"]["id"].as_str().unwrap();
    let hash = m["parent"]["config_hash"].as_str().unwrap();
    assert_eq!(hash.len(), 16);
    assert_eq!(m["child"]["config_hash"], hash);
    assert_eq!(m["parent"]["model_used"], "mock/m");
    assert_eq!(m["child"]["parent"], pid);
    assert!(m["orphan"]["parent"].is_null());
    assert!(m["parent"]["parent"].is_null());
    let disk: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(o.data().join("runs").join(pid).join("meta.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(disk["config_hash"], hash);
    assert_eq!(disk["model"], "mock/m");
    // deltas off: none recorded; every line has the run id
    let all = o.run_events_all(pid);
    assert!(all.iter().all(|e| e.body.type_name() != "model.delta"));
    assert!(all.iter().all(|e| e.run_id == pid));
    // a run's schedule lifecycle goes to its file …
    let cid = m["child"]["id"].as_str().unwrap();
    let ct: Vec<String> = o
        .run_events(cid)
        .iter()
        .map(|e| e.body.type_name())
        .collect();
    assert!(
        ct.contains(&"schedule.registered".to_string())
            && ct.contains(&"schedule.cancelled".to_string()),
        "{ct:?}"
    );
    // … one without a run to <data>/harness.jsonl
    let h = crate::harness::events::read_events(&o.data().join("harness.jsonl")).unwrap();
    let ht: Vec<(String, String)> = h
        .iter()
        .map(|e| (e.body.type_name(), e.run_id.clone()))
        .collect();
    assert_eq!(
        ht,
        [
            ("schedule.registered".to_string(), "harness".to_string()),
            ("schedule.cancelled".to_string(), "harness".to_string())
        ]
    );
    assert!(matches!(&h[1].body, EventBody::ScheduleCancelled { by, .. } if by == "config"));
}

/// Deltas on (the default): batches concatenate to the response text.
#[test]
fn v012_model_deltas_recorded_by_default() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let parts: Vec<String> = (0..30).map(|i| format!("p{i} ")).collect();
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    let (url, _reqs) = rt.block_on(serve(vec![crate::testutil::slow_sse(&oa_text(&refs), 20)]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ mock = {{ kind = "openai", base_url = "{url}/v1", api_key = "k", models = {{ "m" }} }} }},
                          record = {{ delta_ms = 100 }} }}
        h.api.loop.start(function(run)
            run:user("hi")
            h.api.model.request{{ run = run, messages = run:messages() }}
        end, {{ name = "d" }})
    "#
    );
    let o = run(
        &code,
        Script {
            linger: std::time::Duration::from_millis(900),
            ..Default::default()
        },
    );
    o.assert_ok();
    let all = o.run_events_all(&o.run_ids()[0]);
    let deltas: Vec<&str> = all
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::ModelDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        deltas.len() >= 2,
        "batched, not one per token or one in total: {}",
        deltas.len()
    );
    assert!(deltas.len() < 30);
    let resp = all
        .iter()
        .find_map(|e| match &e.body {
            EventBody::ModelResponse { text, .. } => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(deltas.concat(), resp);
    // Replay and the message rebuild ignore them.
    assert_eq!(
        crate::harness::api::run::events_to_messages(&all, true).len(),
        2
    );
    assert_eq!(
        crate::harness::replay::transcript(&all)
            .matches("p0 p1")
            .count(),
        1
    );
}

/// `h.api.config.reload()` and the tool-registry diff of a hot reload.
#[test]
fn v012_config_reload_and_registry_diff() {
    let o = run(
        r#"
        local gen = h.api.config.generation()
        if gen == 1 then
            h.api.tool.define{ name = "alpha", handler = function() return "a" end }
            h.api.tool.define{ name = "keep", description = "v1", handler = function() return "k" end }
            assert(h.api.config.reload_diff() == nil)
            h.api.hook.on("ready", function()
                h.api.config.reload()
                h.api.state.set("second", (pcall(h.api.config.reload)))
            end)
        else
            h.api.tool.define{ name = "beta", handler = function() return "b" end }
            h.api.tool.define{ name = "keep", description = "v2", handler = function() return "k" end }
            h.api.hook.on("reload", function(info)
                h.api.state.set("reload", { gen = info.generation, prev = info.previous, tools = info.tools,
                    diff = h.api.config.reload_diff() })
            end)
        end
    "#,
        Script {
            linger: std::time::Duration::from_millis(500),
            ..Default::default()
        },
    );
    o.assert_ok();
    assert_eq!(o.json("state/second.json"), false, "one reload at a time");
    let r = o.json("state/reload.json");
    assert_eq!((r["gen"].as_u64(), r["prev"].as_u64()), (Some(2), Some(1)));
    let want = serde_json::json!({"added": ["beta"], "removed": ["alpha"], "changed": ["keep"]});
    assert_eq!(r["tools"], want);
    assert_eq!(r["diff"], want);
    let log = std::fs::read_to_string(o.data().join("logs/harness.log")).unwrap();
    assert!(
        log.contains("tools after reload: +beta -alpha ~keep"),
        "{log}"
    );
}

/// `tool.call` is recorded after `pre_tool_call` with the arguments that
/// actually ran (the proposed ones in `original`); a cancelled call is
/// recorded with an error result.
#[test]
fn v012_tool_call_records_hook_rewritten_args() {
    let o = run_ok(
        r#"
        h.api.tool.define{ name = "echo", input_schema = { text = "string" }, handler = function(a) return a.text end }
        h.api.hook.on("pre_tool_call", function(call)
            if call.args.text == "deny" then return { cancel = "no" } end
            call.args.text = call.args.text .. "!"
            return call
        end)
        h.api.loop.start(function(run)
            h.api.state.set("r", h.api.tool.call("echo", { text = "hi" }, { run = run, call_id = "k1" }).content)
            h.api.tool.call("echo", { text = "deny" }, { run = run, call_id = "k2" })
        end, { name = "args" })
    "#,
    );
    assert_eq!(o.json("state/r.json"), "hi!");
    let ev = o.run_events(&o.run_ids()[0]);
    let calls: Vec<(String, serde_json::Value, Option<serde_json::Value>)> = ev
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::ToolCall {
                call_id,
                args,
                original,
                ..
            } => Some((call_id.clone(), args.clone(), original.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(calls[0].0, "k1");
    assert_eq!(calls[0].1, serde_json::json!({"text": "hi!"}));
    // `original` is what was proposed (a hook may also rename the tool).
    assert_eq!(
        calls[0].2,
        Some(serde_json::json!({"name": "echo", "args": {"text": "hi"}}))
    );
    assert_eq!(calls[1].0, "k2");
    let types: Vec<String> = ev.iter().map(|e| e.body.type_name()).collect();
    let k1 = types.iter().position(|t| t == "tool.call").unwrap();
    assert_eq!(
        types[k1 - 1],
        "hook.fired",
        "the hook ran before the call was recorded"
    );
    assert!(ev.iter().any(|e| matches!(&e.body,
        EventBody::ToolResult { call_id, is_error: true, .. } if call_id == "k2")));
    assert!(ev.iter().any(|e| matches!(&e.body,
        EventBody::HookFired { effect, after, .. } if effect == "cancelled" && after["reason"] == "no")));
}

/// OAuth secret isolation: Lua h.api.auth never exposes tokens, h.api.secret
/// cannot read OAuth tokens, h.api.fs hard-blocks auth/ and secrets.toml (even
/// via symlinks or ..), and EventWriter redacts registered OAuth tokens.
#[test]
fn v013_oauth_secret_isolation_lua_fs_and_redaction() {
    let dir = std::env::temp_dir().join(format!(
        "clanker-iso-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg_dir = dir.join("cfg");
    let data_dir = dir.join("data");
    std::fs::create_dir_all(data_dir.join("auth")).unwrap();
    std::fs::create_dir_all(data_dir.join("sub")).unwrap();
    std::fs::create_dir_all(&cfg_dir).unwrap();

    // Seed secrets.toml and auth/chatgpt.json
    std::fs::write(
        cfg_dir.join("secrets.toml"),
        "OPENAI_API_KEY = \"sk-file-secret-1111\"\n",
    )
    .unwrap();
    let creds = serde_json::json!({
        "provider": "chatgpt",
        "account_email": "alice@example.com",
        "subject": "sub-1",
        "issuer": "https://auth.openai.com",
        "client_id": "oaiapp_abc",
        "ext_agent_host_id": "urn:uuid:11111111-1111-4111-8111-111111111111",
        "id_token": "jwt-id-secret-7777",
        "access_token": "tok-access-secret-9999",
        "refresh_token": "tok-refresh-secret-8888",
        "token_type": "Bearer",
        "expires_at": 4102444800_i64,
        "scopes": ["openid", "chatgpt.tokens.use.direct"],
        "saved_at": "2026-12-21T00:00:00Z",
        "unofficial": false
    });
    std::fs::write(
        data_dir.join("auth/chatgpt.json"),
        serde_json::to_string(&creds).unwrap(),
    )
    .unwrap();
    std::fs::write(data_dir.join("public.txt"), "safe content").unwrap();

    #[cfg(unix)]
    {
        let _ = std::os::unix::fs::symlink(
            data_dir.join("auth/chatgpt.json"),
            data_dir.join("sneaky-link.json"),
        );
    }

    let lua_code = format!(
        r#"
        local st = h.api.auth.status("chatgpt")
        assert(st.signed_in == true, "expected signed_in")
        assert(st.account_email == "alice@example.com")
        assert(st.has_refresh_token == true)
        assert(st.unofficial == false)
        local encoded = h.api.json.encode(st) .. h.api.json.encode(h.api.auth.list())
        assert(not encoded:find("tok-access-secret", 1, true), "access token leaked to Lua")
        assert(not encoded:find("tok-refresh-secret", 1, true), "refresh token leaked to Lua")
        assert(not encoded:find("jwt-id-secret", 1, true), "id token leaked to Lua")

        -- h.api.secret cannot read OAuth tokens
        assert(h.api.secret.get("chatgpt") == nil)
        assert(h.api.secret.get("CHATGPT_ACCESS_TOKEN") == nil)

        -- Allow BOTH config_dir and data_dir as fs roots; secrets must STILL be blocked!
        h.api.fs.allow{{ roots = {{ {cfg:?}, {data:?} }}, write = false }}
        assert(h.api.fs.read({pub:?}) == "safe content")

        local ok1, e1 = pcall(h.api.fs.read, {sec:?})
        assert(not ok1 and tostring(e1):find("protected secret", 1, true), "secrets.toml must be blocked: " .. tostring(e1))

        local ok2, e2 = pcall(h.api.fs.read, {cg:?})
        assert(not ok2 and tostring(e2):find("protected secret", 1, true), "auth/chatgpt.json must be blocked: " .. tostring(e2))

        local ok3, e3 = pcall(h.api.fs.read, {dotdot:?})
        assert(not ok3 and tostring(e3):find("protected secret", 1, true), ".. traversal into auth must be blocked: " .. tostring(e3))

        local ok4 = pcall(h.api.fs.read, {sym:?})
        assert(not ok4, "symlink to auth/chatgpt.json must be blocked")

        -- list, glob, and search must hide secrets.toml and auth/
        for _, e in ipairs(h.api.fs.list({data:?})) do
            assert(e.name ~= "auth", "auth dir must be hidden from fs.list")
        end
        for _, e in ipairs(h.api.fs.list({cfg:?})) do
            assert(e.name ~= "secrets.toml", "secrets.toml must be hidden from fs.list")
        end
        for _, p in ipairs(h.api.fs.glob("**/*", {{ path = {data:?} }})) do
            assert(not p:find("chatgpt.json", 1, true), "auth file leaked in fs.glob")
        end
        local hits = h.api.fs.search("tok-access-secret", {{ path = {data:?} }})
        assert(#hits == 0, "auth file leaked in fs.search")

        -- Event log redaction: even if a string contains a token, EventWriter scrubs it
        local r = h.api.loop.start(function(run)
            run:note("leaked? tok-access-secret-9999 and tok-refresh-secret-8888")
        end, {{ name = "iso" }})
        h.api.state.set("ok", true)
        "#,
        cfg = cfg_dir.display().to_string(),
        data = data_dir.display().to_string(),
        pub = data_dir.join("public.txt").display().to_string(),
        sec = cfg_dir.join("secrets.toml").display().to_string(),
        cg = data_dir.join("auth/chatgpt.json").display().to_string(),
        dotdot = data_dir.join("sub/../auth/chatgpt.json").display().to_string(),
        sym = data_dir.join("sneaky-link.json").display().to_string(),
    );

    let init_path = cfg_dir.join("init.lua");
    std::fs::write(&init_path, &lua_code).unwrap();
    let handle = crate::harness::host::spawn(crate::harness::host::HostOptions {
        config: crate::harness::host::ConfigSource::File(init_path),
        config_dir: cfg_dir.clone(),
        data_dir: data_dir.clone(),
        mode: crate::harness::host::Mode::Headless,
        watch: false,
        fallback: false,
        env: std::sync::Arc::new(|_| None),
        cli: serde_json::json!({}),
    });
    let rt = tokio::runtime::Runtime::new().unwrap();
    let code = rt.block_on(crate::headless::run(
        handle,
        crate::headless::HeadlessOpts {
            json: false,
            prompts: vec![],
            read_stdin: false,
            linger: Some(std::time::Duration::from_millis(200)),
            quiet: true,
        },
    ));
    assert_eq!(code, 0);
    let ok_val: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(data_dir.join("state/ok.json")).unwrap())
            .unwrap();
    assert_eq!(ok_val, true);

    // Check run JSONL file was scrubbed of OAuth tokens
    for entry in std::fs::read_dir(data_dir.join("runs")).unwrap().flatten() {
        let ev_file = entry.path().join("conversation.jsonl");
        if ev_file.is_file() {
            let content = std::fs::read_to_string(&ev_file).unwrap();
            assert!(
                !content.contains("tok-access-secret-9999"),
                "access token leaked in events.jsonl"
            );
            assert!(
                !content.contains("tok-refresh-secret-8888"),
                "refresh token leaked in events.jsonl"
            );
        }
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn server_tool_calls_are_recorded_for_display_and_never_sent_back() {
    let sse_body = |events: &[&str]| -> String {
        events
            .iter()
            .map(|e| format!("data: {e}\n\n"))
            .collect::<Vec<_>>()
            .concat()
    };
    let first = sse_body(&[
        r#"{"type":"response.output_item.added","output_index":0,"item":{"id":"ws_1","type":"web_search_call","status":"in_progress"}}"#,
        r#"{"type":"response.output_item.done","output_index":0,"item":{"id":"ws_1","type":"web_search_call","status":"completed","action":{"type":"search","query":"rust news"}}}"#,
        r#"{"type":"response.output_item.added","output_index":1,"item":{"id":"ctc_1","type":"custom_tool_call","name":"x_keyword_search","input":""}}"#,
        r#"{"type":"response.custom_tool_call_input.done","output_index":1,"item_id":"ctc_1","input":"{\"query\":\"rust\"}"}"#,
        r#"{"type":"response.output_item.done","output_index":1,"item":{"id":"ctc_1","type":"custom_tool_call","name":"x_keyword_search","input":"{\"query\":\"rust\"}"}}"#,
        r#"{"type":"response.output_text.delta","delta":"Answer."}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":3,"output_tokens":2}}}"#,
    ]);
    let second = sse_body(&[
        r#"{"type":"response.output_text.delta","delta":"More."}"#,
        r#"{"type":"response.completed","response":{}}"#,
    ]);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (url, reqs) = rt.block_on(serve(vec![sse(&first), sse(&second)]));
    let code = format!(
        r#"
        h.api.config.set{{ providers = {{ resp = {{ kind = "openai-responses", base_url = "{url}/v1", api_key_env = "RESP_KEY", models = {{ "m" }} }} }}, default_model="resp/m" }} 
        local seen = {{}}
        h.api.hook.on("server_tool_call", function(ev)
          table.insert(seen, ev.phase .. ":" .. ev.name .. ":" .. ev.status)
          if ev.name == "x_keyword_search" and ev.phase == "done" then return {{ display = "X looked up " .. ev.summary }} end
        end)
        local run
        h.api.loop.start(function(r) run = r end, {{ name = "st" }})
        while not run do h.api.time.sleep(0.01) end
        run:user("hi")
        local resp = h.api.model.request{{ run = run, messages = {{ {{ role = "user", content = "hi" }} }} }}
        assert(#resp.tool_calls == 0, "hosted calls must not be local tool calls")
        assert(#resp.server_tool_calls == 2, "server_tool_calls: " .. #resp.server_tool_calls)
        assert(resp.server_tool_calls[1].name == "web_search" and resp.server_tool_calls[1].summary == "rust news")
        assert(resp.server_tool_calls[2].name == "x_keyword_search")
        run:user("again")
        local msgs = run:messages()
        for _, m in msgs do
          assert(not (m.tool_calls and #m.tool_calls > 0), "no tool calls in history")
          assert(m.role ~= "tool", "no tool results in history")
        end
        h.api.model.request{{ run = run, messages = msgs }}
        h.api.log.info("SEEN " .. table.concat(seen, ","))
        "#
    );
    let o = run(
        &code,
        Script {
            env: vec![("RESP_KEY".into(), "k".into())],
            ..Default::default()
        },
    );
    o.assert_ok();
    let ids = o.run_ids();
    let evs = o.run_events(&ids[0]);
    let _st: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::ServerToolCall {
                name,
                phase,
                summary,
                display,
                ..
            } => Some((
                name.clone(),
                phase.clone(),
                summary.clone(),
                display.clone(),
            )),
            _ => None,
        })
        .collect();
    assert!(
        !evs.iter()
            .any(|e| matches!(e.body, EventBody::ToolCall { .. }))
    );
    let reqs = rt.block_on(reqs).unwrap();
    assert_eq!(reqs.len(), 2);
    let body = reqs[1].split("\r\n\r\n").nth(1).unwrap_or("");
    assert!(!body.contains("function_call"), "{body}");
    assert!(!body.contains("web_search_call"), "{body}");
    assert!(!body.contains("x_keyword_search"), "{body}");
}

#[test]
fn server_tool_display_options_validate() {
    run_ok(
        r##"
        local ui = h.api.ui
        assert(ui.get_option("text.server_tool") == "◆ {label} · {name}{args} · {status}")
        assert(ui.get_option("text.server_tool_label") == "server")
        ui.set_option("text.server_tool", "[{label}] {name} {status}")
        ui.set_option("text.server_tool_label", "hosted")
        assert(ui.get_option("text.server_tool_label") == "hosted")
        ui.set_option("text.server_tool", false)
        assert(ui.get_option("text.server_tool") == false)
        assert(not pcall(ui.set_option, "text.server_tool", 3))
        assert(not pcall(ui.set_option, "text.server_tool_label", false))
        ui.theme("mine", { server_tool = "#ff9e64" })
        "##,
    );
}
