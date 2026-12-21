//! Golden screens: the default layout must draw exactly what Clanker 0.10
//! drew. The files under tests/golden/ were captured from 0.10's renderer
//! (`CLANKER_WRITE_GOLDEN=1 cargo test golden` on that version).

use crate::harness::events::{Event, EventBody};
use crate::harness::front::{FrontEvent, RunStatus, Segment, UiAttachment, UiOp};
use crate::tui_app::App;

fn ev(seq: u64, user: bool, text: &str) -> Event {
    Event {
        run_id: String::new(),
        seq,
        ts: 0,
        body: if user {
            EventBody::UserMessage {
                text: text.into(),
                source: String::new(),
                attachments: vec![],
            }
        } else {
            EventBody::ModelResponse {
                original: None,
                provider: "p".into(),
                model: "m".into(),
                text: text.into(),
                tool_calls: vec![],
                usage: Default::default(),
            }
        },
    }
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let backend = ratatui::backend::TestBackend::new(w, h);
    let mut term = ratatui::Terminal::new(backend).unwrap();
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

fn status(app: &mut App) {
    app.on_ui(UiOp::Status {
        segments: vec![
            Segment {
                text: "openai/gpt".into(),
                style: "accent".into(),
                badge: false,
            },
            Segment {
                text: "chat".into(),
                style: String::new(),
                badge: true,
            },
        ],
    });
}

/// (name, screen) for each scenario.
pub fn scenarios() -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    // 1. the empty state
    let mut app = App::new(tx.clone());
    status(&mut app);
    out.push(("welcome", screen(&mut app, 80, 24)));
    // 2. one conversation
    let mut app = App::new(tx.clone());
    status(&mut app);
    app.load_pane_for_test(
        "r1",
        "first chat",
        vec![
            ev(1, true, "hello there"),
            ev(
                2,
                false,
                "Hi! **Bold** and `code`.\n\n```rust\nfn main() {}\n```\nDone.",
            ),
            ev(3, true, "thanks"),
        ],
    );
    app.input.set("a draft\nwith two lines");
    out.push(("one_pane", screen(&mut app, 80, 24)));
    // 3. two panes, chips, a busy run
    let mut app = App::new(tx.clone());
    status(&mut app);
    app.load_pane_for_test("r1", "left", vec![ev(1, true, "left question")]);
    app.load_pane_for_test(
        "r2",
        "right",
        vec![ev(1, true, "right question"), ev(2, false, "right answer")],
    );
    app.on_front(FrontEvent::RunStatus {
        run: "r2".into(),
        name: "right".into(),
        status: RunStatus::Idle,
        activity: String::new(),
    });
    app.on_ui(UiOp::Attachments {
        items: vec![UiAttachment {
            id: 1,
            kind: "paste".into(),
            name: "Pasted text".into(),
            size: 4812,
            lines: 120,
            content: "x".into(),
        }],
    });
    out.push(("two_panes", screen(&mut app, 100, 30)));
    // 4. vim mode, transcript focus
    let mut app = App::new(tx);
    app.on_ui(UiOp::Options {
        values: serde_json::json!({ "editor.mode": "vim" }),
    });
    app.load_pane_for_test(
        "r1",
        "vim chat",
        (1..=12)
            .map(|i| ev(i, i % 2 == 1, &format!("message number {i}")))
            .collect(),
    );
    app.focus_transcript();
    out.push(("vim_transcript", screen(&mut app, 60, 20)));
    out
}

#[test]
fn golden_default_layout_matches_v010() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let write = std::env::var_os("CLANKER_WRITE_GOLDEN").is_some();
    for (name, s) in scenarios() {
        // The welcome screen shows the version: compare as 0.10.0. The
        // replacement is padded (or, when the current version is shorter,
        // absorbs the spaces after it) so the line keeps its width.
        let cur = format!("v{}", env!("CARGO_PKG_VERSION"));
        let want = "v0.10.0";
        let s = if cur.len() < want.len() {
            let padded = format!("{cur}{}", " ".repeat(want.len() - cur.len()));
            s.replace(&padded, want)
        } else {
            s.replace(&cur, &format!("{want:<width$}", width = cur.len()))
        };
        let p = dir.join(format!("{name}.txt"));
        if write {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&p, &s).unwrap();
            continue;
        }
        let want = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        assert_eq!(s, want, "screen '{name}' differs from 0.10's:\n{s}");
    }
}
