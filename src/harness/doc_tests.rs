//! The manual is tested: every Lua block compiles, the blocks marked
//! `-- tested` run, every public name appears in the manual, and every
//! internal link and anchor resolves.

use crate::harness::host::Mode;
use crate::harness::testkit::{Script, run};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// docs/MANUAL.md and docs/manual/*.md, in order.
fn manual_files() -> Vec<(PathBuf, String)> {
    let mut v = vec![root().join("docs/MANUAL.md")];
    let mut ch: Vec<PathBuf> = std::fs::read_dir(root().join("docs/manual"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    ch.sort();
    v.extend(ch);
    v.into_iter()
        .map(|p| {
            let s = std::fs::read_to_string(&p).unwrap();
            (p, s)
        })
        .collect()
}

/// Fenced blocks of one language: (1-based line of the fence, body).
fn blocks(text: &str, lang: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut cur: Option<(usize, String)> = None;
    for (i, line) in text.lines().enumerate() {
        match &mut cur {
            None if line.trim_end() == format!("```{lang}") => cur = Some((i + 1, String::new())),
            Some(_) if line.trim_end() == "```" => out.push(cur.take().unwrap()),
            Some((_, b)) => {
                b.push_str(line);
                b.push('\n');
            }
            None => {}
        }
    }
    out
}

/// Directives in the leading comment lines of a `-- tested` block.
struct Directives {
    defaults: bool,
    headless: bool,
    inputs: Vec<String>,
    mock: Vec<String>,
}

fn directives(code: &str) -> Option<Directives> {
    let first = code.lines().next()?.trim();
    if !first.starts_with("-- tested") {
        return None;
    }
    let mut d = Directives {
        defaults: first.contains("with defaults"),
        headless: first.contains("headless"),
        inputs: vec![],
        mock: vec![],
    };
    for l in code.lines().skip(1) {
        let l = l.trim();
        if let Some(x) = l.strip_prefix("-- inputs:") {
            d.inputs = x.split(" | ").map(|s| s.trim().to_string()).collect();
        } else if let Some(x) = l.strip_prefix("-- mock:") {
            d.mock = x.split(" | ").map(|s| s.trim().to_string()).collect();
        } else if !l.starts_with("--") {
            break;
        }
    }
    Some(d)
}

/// A mock OpenAI endpoint replying with `replies` in turn (the last one
/// repeats). `tool NAME ARGS` replies with a tool call.
fn mock_model(rt: &tokio::runtime::Runtime, replies: Vec<String>) -> String {
    use crate::testutil::{oa_text, oa_tools, serve_fn, sse};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let n = AtomicUsize::new(0);
    let (url, _reqs) = rt.block_on(serve_fn(move |_req| {
        let i = n.fetch_add(1, Ordering::SeqCst).min(replies.len() - 1);
        let r = &replies[i];
        if let Some(rest) = r.strip_prefix("tool ") {
            let (name, args) = rest.split_once(' ').unwrap_or((rest, "{}"));
            sse(&oa_tools(&[(&format!("call{i}"), name, args)]))
        } else {
            sse(&oa_text(&[r]))
        }
    }));
    url
}

/// Compile one Lua block and, if it is marked `-- tested`, run it in a
/// fresh harness. Returns whether it ran.
fn check_block(rt: &tokio::runtime::Runtime, name: &str, line: usize, code: &str) -> bool {
    let lua = mlua::Lua::new();
    if let Err(e) = lua
        .load(code)
        .set_name(format!("{name}:{line}"))
        .into_function()
    {
        panic!("{name}:{line}: does not compile: {e}");
    }
    let Some(d) = directives(code) else {
        return false;
    };
    let mut env = vec![(
        "HOME".to_string(),
        std::env::temp_dir().display().to_string(),
    )];
    if !d.mock.is_empty() {
        let url = mock_model(rt, d.mock.clone());
        env.push(("OPENAI_BASE_URL".into(), format!("{url}/v1")));
        env.push(("OPENAI_API_KEY".into(), "k".into()));
    }
    let mut full = String::new();
    if d.defaults {
        full.push_str("require(\"clanker.defaults\").setup()\n");
    }
    full.push_str(code);
    full.push_str("\nh.api.state.set(\"doc_snippet_done\", true)\n");
    let o = run(
        &full,
        Script {
            mode: if d.headless {
                Mode::Headless
            } else {
                Mode::Tui
            },
            env,
            inputs: d.inputs.clone(),
            // what `clanker` passes with no flags
            cli: serde_json::json!({ "no_tools": false, "exec": false }),
            ..Default::default()
        },
    );
    let errs = o.errors();
    assert!(errs.is_empty(), "{name}:{line}: {errs:?}\n{code}");
    assert_eq!(
        o.json("state/doc_snippet_done.json"),
        serde_json::json!(true),
        "{name}:{line}: did not run to the end"
    );
    true
}

#[test]
fn manual_lua_snippets_compile_and_tested_ones_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut tested = 0;
    let mut total = 0;
    for (path, text) in manual_files() {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        for (line, code) in blocks(&text, "lua") {
            total += 1;
            if check_block(&rt, &name, line, &code) {
                tested += 1;
            }
        }
    }
    assert!(total >= 40, "only {total} lua blocks in the manual");
    assert!(
        tested >= 30,
        "only {tested} tested lua blocks in the manual"
    );
}

/// The per-section examples in docs/API.md all run.
#[test]
fn api_reference_examples_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let md = crate::harness::apidoc::markdown();
    let mut tested = 0;
    for (line, code) in blocks(&md, "lua") {
        assert!(
            check_block(&rt, "API.md", line, &code),
            "API.md:{line}: example not marked -- tested"
        );
        tested += 1;
    }
    assert_eq!(tested, crate::harness::apidoc::EXAMPLES.len());
    for (title, _) in crate::harness::apidoc::EXAMPLES {
        assert!(
            crate::harness::apidoc::SECTIONS
                .iter()
                .any(|s| s.title == *title),
            "example for unknown section {title}"
        );
    }
}

// ---- links and anchors -------------------------------------------------------

/// GitHub's heading anchor: lowercase, punctuation dropped (except - and _),
/// spaces to dashes; duplicates get -1, -2, ...
fn anchors(text: &str) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = Default::default();
    let mut out = vec![];
    let mut fence = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence || !line.starts_with('#') {
            continue;
        }
        let h = line.trim_start_matches('#').trim();
        let mut a = String::new();
        for c in h.chars() {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                a.extend(c.to_lowercase());
            } else if c == ' ' {
                a.push('-');
            }
        }
        let n = seen.entry(a.clone()).or_insert(0);
        out.push(if *n == 0 {
            a.clone()
        } else {
            format!("{a}-{n}")
        });
        *n += 1;
    }
    out
}

/// `[text](target)` links outside code.
fn links(text: &str) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut fence = false;
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        // drop inline code spans
        let mut clean = String::new();
        let mut code = false;
        for c in line.chars() {
            if c == '`' {
                code = !code;
            } else if !code {
                clean.push(c);
            }
        }
        let mut rest = clean.as_str();
        while let Some(p) = rest.find("](") {
            let after = &rest[p + 2..];
            if let Some(e) = after.find(')') {
                out.push((i + 1, after[..e].to_string()));
                rest = &after[e..];
            } else {
                break;
            }
        }
    }
    out
}

fn checked_docs() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = manual_files().into_iter().map(|(p, _)| p).collect();
    for f in ["README.md", "docs/CONFIG.md", "docs/MCP.md", "docs/API.md"] {
        v.push(root().join(f));
    }
    v
}

#[test]
fn docs_links_and_anchors_resolve() {
    let mut bad = vec![];
    let mut n = 0;
    for doc in checked_docs() {
        let text = std::fs::read_to_string(&doc).unwrap();
        for (line, target) in links(&text) {
            if target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("mailto:")
            {
                continue;
            }
            n += 1;
            let (file, anchor) = match target.split_once('#') {
                Some((f, a)) => (f, Some(a)),
                None => (target.as_str(), None),
            };
            let path: PathBuf = if file.is_empty() {
                doc.clone()
            } else {
                doc.parent().unwrap().join(file)
            };
            let here = doc.strip_prefix(root()).unwrap().display().to_string();
            if !path.exists() {
                bad.push(format!("{here}:{line}: {target}: no such file"));
                continue;
            }
            if let Some(a) = anchor {
                if path.extension().is_some_and(|x| x == "md") {
                    let t = std::fs::read_to_string(&path).unwrap();
                    if !anchors(&t).iter().any(|x| x == a) {
                        bad.push(format!("{here}:{line}: {target}: no such anchor"));
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "broken links:\n{}", bad.join("\n"));
    assert!(n > 50, "only {n} internal links checked");
}

#[test]
fn anchor_rules_match_github() {
    assert_eq!(
        anchors("# 3. Serving tools: clanker mcp-serve\n## `h.api.model.request`\n## A b\n## A b"),
        vec![
            "3-serving-tools-clanker-mcp-serve",
            "hapimodelrequest",
            "a-b",
            "a-b-1"
        ]
    );
    assert_eq!(
        links("see [x](a.md#b) and `[y](z)`"),
        vec![(1, "a.md#b".to_string())]
    );
}

// ---- completeness ------------------------------------------------------------

/// Every public name appears in the manual or the API reference.
#[test]
fn every_public_name_is_documented() {
    use clap::CommandFactory;
    let mut corpus: String = manual_files().into_iter().map(|(_, t)| t).collect();
    corpus.push_str(&crate::harness::apidoc::markdown());
    let code = r#"
require("clanker.defaults").setup()
local out = { commands = {}, actions = {}, modes = {}, options = {}, events = {}, system = {} }
for _, c in h.api.ui.commands() do table.insert(out.commands, c.name) end
for _, a in h.api.ui.actions() do table.insert(out.actions, a.name) end
for m in h.api.keymap.modes() do table.insert(out.modes, m) end
for _, o in h.api.ui.options() do table.insert(out.options, o.name) end
for _, e in h.api.hook.events do table.insert(out.events, e) end
for _, t in h.api.system_tools.list() do table.insert(out.system, t.name) end
h.api.state.set("names", out)
"#;
    let o = run(
        code,
        Script {
            mode: Mode::Tui,
            cli: serde_json::json!({ "no_tools": false, "exec": false }),
            ..Default::default()
        },
    );
    o.assert_ok();
    let names = o.json("state/names.json");
    let list = |k: &str| -> Vec<String> {
        names[k]
            .as_array()
            .unwrap_or_else(|| panic!("{k}"))
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let ticked = |n: &str| corpus.contains(&format!("`{n}`"));
    let mut missing = vec![];
    let mut count = 0;
    let mut check = |kind: &str, n: &str, ok: bool| {
        count += 1;
        if !ok {
            missing.push(format!("{kind} {n}"));
        }
    };
    let commands = list("commands");
    assert!(commands.len() > 10, "commands: {commands:?}");
    for n in &commands {
        check("command", n, corpus.contains(&format!("/{n}")));
    }
    for n in list("actions") {
        check("action", &n, ticked(&n));
    }
    for n in list("modes") {
        check("keymap mode", &n, ticked(&n));
    }
    for n in list("options") {
        check("option", &n, ticked(&n));
    }
    for n in list("events") {
        check("hook event", &n, ticked(&n));
    }
    for n in list("system") {
        check("system tool", &n, ticked(&n));
    }
    for n in crate::theme::ROLES {
        check("theme role", n, ticked(n));
    }
    for n in crate::harness::events::EventBody::TYPES {
        check("event type", n, ticked(n));
    }
    let cli = crate::Cli::command();
    for a in cli.get_arguments() {
        if let Some(l) = a.get_long() {
            check("CLI flag", l, corpus.contains(&format!("--{l}")));
        }
    }
    for sc in cli.get_subcommands() {
        let n = sc.get_name();
        check("subcommand", n, corpus.contains(&format!("clanker {n}")));
        for a in sc.get_arguments() {
            if let Some(l) = a.get_long() {
                check(&format!("{n} flag"), l, corpus.contains(&format!("--{l}")));
            }
        }
        for sub in sc.get_subcommands() {
            let sn = sub.get_name();
            check(
                "nested subcommand",
                &format!("{n} {sn}"),
                corpus.contains(&format!("clanker {n} {sn}")),
            );
            for a in sub.get_arguments() {
                if let Some(l) = a.get_long() {
                    check(
                        &format!("{n} {sn} flag"),
                        l,
                        corpus.contains(&format!("--{l}")),
                    );
                }
            }
        }
    }
    for f in crate::harness::apidoc::documented_functions() {
        check("function", &f, corpus.contains(&f));
    }
    assert!(count > 300, "only {count} names checked");
    assert!(
        missing.is_empty(),
        "undocumented ({} of {count}):\n{}",
        missing.len(),
        missing.join("\n")
    );
}
