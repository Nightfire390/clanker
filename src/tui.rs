//! Terminal setup/teardown. Restores the terminal on normal exit, on error,
//! and on panic (via a panic hook).

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{self, Stdout};
use std::sync::atomic::{AtomicBool, Ordering};

pub type Tui = Terminal<CrosstermBackend<Stdout>>;

static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn init(mouse: bool) -> io::Result<Tui> {
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    let mut out = io::stdout();
    execute!(out, EnterAlternateScreen, EnableBracketedPaste)?;
    if mouse {
        execute!(out, EnableMouseCapture)?;
    }
    // Lets terminals that support it (kitty, foot, WezTerm, ...) report Shift+Enter.
    if matches!(supports_keyboard_enhancement(), Ok(true))
        && execute!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok()
    {
        KEYBOARD_ENHANCED.store(true, Ordering::SeqCst);
    }
    let mut t = Terminal::new(CrosstermBackend::new(out))?;
    t.clear()?;
    Ok(t)
}

/// Cursor shape for the editor mode: `Some(true)` block (Vim normal/visual),
/// `Some(false)` bar (Vim insert), `None` the terminal's default. Only writes
/// when the shape changes.
pub fn cursor_shape(block: Option<bool>) {
    use crossterm::cursor::SetCursorStyle;
    use std::sync::atomic::AtomicU8;
    static LAST: AtomicU8 = AtomicU8::new(0);
    let code = match block {
        None => 0,
        Some(true) => 1,
        Some(false) => 2,
    };
    if LAST.swap(code, Ordering::SeqCst) == code {
        return;
    }
    let style = match block {
        None => SetCursorStyle::DefaultUserShape,
        Some(true) => SetCursorStyle::SteadyBlock,
        Some(false) => SetCursorStyle::SteadyBar,
    };
    let _ = execute!(io::stdout(), style);
}

/// Write raw escape sequences (OSC 52 clipboard) to the terminal.
pub fn write_raw(s: &str) {
    use std::io::Write;
    let mut out = io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// Idempotent: safe to call from the panic hook and again on normal exit.
pub fn restore() -> io::Result<()> {
    if !ACTIVE.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let mut out = io::stdout();
    if KEYBOARD_ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::SetCursorStyle::DefaultUserShape,
        crossterm::cursor::Show
    );
    disable_raw_mode()
}

pub fn install_panic_hook() {
    let original = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore();
        eprintln!("clanker crashed (terminal restored). Your last saved session is safe.");
        original(info);
    }));
}
