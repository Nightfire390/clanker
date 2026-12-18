//! Stress measurements (`cargo test --release bench -- --ignored --nocapture`).
//! Bounds are generous: they catch pathological slowdowns, not jitter.
#![cfg(test)]

use crate::harness::events::{Event, EventBody};
use crate::harness::front::FrontEvent;
use crate::tui_app::App;
use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent};
use ratatui::{Terminal, backend::TestBackend};
use std::time::{Duration, Instant};

fn body(i: usize) -> EventBody {
    if i % 2 == 0 {
        EventBody::UserMessage {
            text: format!(
                "Question {i}: how does the borrow checker treat this? {}",
                "word ".repeat(60)
            ),
            source: String::new(),
            attachments: vec![],
        }
    } else {
        EventBody::ModelResponse {
            original: None,
            provider: "mock".into(),
            model: "m".into(),
            text: format!(
                "## Answer {i}\n\nSome **markdown** with `code` and a list:\n\n- one\n- two\n\n```rust\nfn main() {{\n    println!(\"{i}\");\n}}\n```\n\n{}",
                "This is a longer paragraph that wraps across several lines in the terminal. "
                    .repeat(20)
            ),
            tool_calls: vec![],
            usage: Default::default(),
        }
    }
}

fn app_with(n: usize) -> (App, Terminal<TestBackend>) {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(tx);
    app.ready = true;
    let events: Vec<Event> = (0..n)
        .map(|i| Event {
            run_id: String::new(),
            seq: i as u64 + 1,
            ts: 0,
            body: body(i),
        })
        .collect();
    app.load_pane_for_test("r1", "bench", events);
    (app, Terminal::new(TestBackend::new(120, 40)).unwrap())
}

fn time<R>(f: impl FnOnce() -> R) -> (R, Duration) {
    let t = Instant::now();
    let r = f();
    (r, t.elapsed())
}

#[test]
#[ignore = "manual release-mode benchmark with wall-clock limits"]
fn bench_long_conversation_and_huge_paste() {
    let n = 2000;
    let (mut app, mut term) = app_with(n);
    let bytes: usize = app.panes[0]
        .events
        .iter()
        .map(|e| serde_json::to_string(&e.to_value()).unwrap().len())
        .sum();
    let (_, first) = time(|| term.draw(|f| crate::view::draw(f, &mut app)).unwrap());
    let (_, steady) = time(|| {
        for _ in 0..10 {
            term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        }
    });
    // A new event arrives (a finished reply): the history must not be re-laid out.
    let (_, append) = time(|| {
        for k in 0..10 {
            app.on_front(FrontEvent::Event {
                run: "r1".into(),
                event: Event {
                    run_id: String::new(),
                    seq: (n + k + 1) as u64,
                    ts: 0,
                    body: body(k + 1),
                },
            });
            term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        }
    });
    // A 5 MB, 100k-line paste into the standard editor (attachments off).
    let mut paste = String::new();
    for i in 0..100_000 {
        paste.push_str(&format!(
            "line {i:06} of a very large paste, some filler text here\n"
        ));
    }
    let (mut app2, mut term2) = app_with(0);
    app2.options = serde_json::json!({ "attach.paste_threshold": 0, "attach.paste_lines": 0 });
    let (_, paste_t) = time(|| app2.on_term(TermEvent::Paste(paste.clone())));
    let (_, paste_draw) = time(|| term2.draw(|f| crate::view::draw(f, &mut app2)).unwrap());
    let (_, keys) = time(|| {
        for _ in 0..20 {
            app2.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char('x'))));
        }
    });
    // The same draft in the Vim editor: normal-mode edits and motions.
    app2.on_ui(crate::harness::front::UiOp::Options {
        values: serde_json::json!({ "editor.mode": "vim", "attach.paste_threshold": 0, "attach.paste_lines": 0 }),
    });
    let mut per = String::new();
    let (_, vkeys) = time(|| {
        for c in "ggxjjxGkx".chars() {
            let tk = Instant::now();
            app2.on_term(TermEvent::Key(KeyEvent::from(KeyCode::Char(c))));
            per.push_str(&format!(" {c}={:.1}ms", tk.elapsed().as_secs_f64() * 1e3));
        }
    });
    println!("BENCH vim per key:{per}");
    let (_, vdraw) = time(|| term2.draw(|f| crate::view::draw(f, &mut app2)).unwrap());
    // ...and as an attachment (the default).
    let (mut app3, mut term3) = app_with(0);
    let (_, att) = time(|| {
        app3.on_term(TermEvent::Paste(paste.clone()));
        term3.draw(|f| crate::view::draw(f, &mut app3)).unwrap();
    });
    println!(
        "BENCH {n} events ({:.1} MB): first frame {:?}, steady frame {:?}, append+frame {:?}; \
         paste {:.1} MB into editor {:?}, frame {:?}, 20 keys {:?}; paste as attachment+frame {:?}; vim 9 keys {:?}, vim frame {:?}",
        bytes as f64 / 1e6,
        first,
        steady / 10,
        append / 10,
        paste.len() as f64 / 1e6,
        paste_t,
        paste_draw,
        keys,
        att,
        vkeys,
        vdraw
    );
    // The same conversation in a custom layout: a sidebar of three Lua panes
    // (200 lines, a list, a gauge), a float on top and ASCII glyphs.
    use crate::harness::front::{PBlock, PSpan, UiOp, UiPane};
    use crate::layout::{Dir, LayoutNode, SizeSpec};
    let fixed = |c| SizeSpec {
        cells: Some(c),
        ..SizeSpec::default()
    };
    app.on_ui(UiOp::Layout {
        tree: Some(LayoutNode::split(
            Dir::Col,
            vec![
                LayoutNode::leaf("header", fixed(1)),
                LayoutNode::split(
                    Dir::Row,
                    vec![
                        LayoutNode::leaf("chats", SizeSpec::default()),
                        LayoutNode::split(
                            Dir::Col,
                            vec![
                                LayoutNode::leaf("a", SizeSpec::default()),
                                LayoutNode::leaf("b", SizeSpec::default()),
                                LayoutNode::leaf("c", fixed(3)),
                            ],
                            fixed(30),
                        ),
                    ],
                    SizeSpec::default(),
                ),
                LayoutNode::leaf(
                    "input",
                    SizeSpec {
                        auto: true,
                        ..SizeSpec::default()
                    },
                ),
                LayoutNode::leaf("footer", fixed(1)),
            ],
            SizeSpec::default(),
        )),
    });
    let pane = |id: &str| UiPane {
        id: id.into(),
        title: id.into(),
        kind: "lua".into(),
        focusable: true,
        mode: id.into(),
        ..UiPane::default()
    };
    let mut fl = pane("f");
    fl.float = Some(crate::harness::front::FloatSpec {
        width: crate::harness::front::Dim {
            value: 40,
            percent: true,
        },
        height: crate::harness::front::Dim {
            value: 30,
            percent: true,
        },
        anchor: "center".into(),
        ..Default::default()
    });
    app.on_ui(UiOp::Panes {
        items: vec![pane("a"), pane("b"), pane("c"), fl],
    });
    let line = |t: String| PBlock::Line {
        spans: vec![PSpan {
            text: t,
            style: "accent".into(),
            ..PSpan::default()
        }],
    };
    app.on_ui(UiOp::PaneContent {
        id: "a".into(),
        blocks: (0..200).map(|i| line(format!("line {i}"))).collect(),
        error: None,
    });
    app.on_ui(UiOp::PaneContent {
        id: "b".into(),
        blocks: vec![PBlock::List {
            items: (0..100)
                .map(|i| {
                    vec![PSpan {
                        text: format!("item {i}"),
                        ..PSpan::default()
                    }]
                })
                .collect(),
            selected: Some(50),
        }],
        error: None,
    });
    app.on_ui(UiOp::PaneContent {
        id: "c".into(),
        blocks: vec![PBlock::Gauge {
            ratio: 0.4,
            label: "ctx".into(),
            style: String::new(),
        }],
        error: None,
    });
    app.on_ui(UiOp::PaneContent {
        id: "f".into(),
        blocks: (0..20).map(|i| line(format!("float {i}"))).collect(),
        error: None,
    });
    app.on_ui(UiOp::Options {
        values: serde_json::json!({ "glyphs": "ascii", "border": "ascii" }),
    });
    term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
    let (_, custom) = time(|| {
        for _ in 0..10 {
            term.draw(|f| crate::view::draw(f, &mut app)).unwrap();
        }
    });
    println!(
        "BENCH custom layout (3 panes + float + ascii) steady frame {:?}",
        custom / 10
    );
    assert!(steady / 10 < Duration::from_millis(200));
    assert!(append / 10 < Duration::from_millis(500));
}
