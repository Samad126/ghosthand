//! Human-readable event output.

use ghostwright_core::event::{Event, SessionState};
use std::io::Write;

/// Print one event; returns true when it is the terminal one.
pub fn print_event(ev: &Event, streaming_text: &mut bool) -> bool {
    let out = &mut std::io::stdout();
    let end_text = |streaming: &mut bool, out: &mut std::io::Stdout| {
        if *streaming {
            let _ = writeln!(out);
            *streaming = false;
        }
    };
    match ev {
        Event::Thinking { text } => {
            *streaming_text = true;
            let _ = write!(out, "{text}");
            let _ = out.flush();
        }
        Event::UserMessage { text } => {
            end_text(streaming_text, out);
            let _ = writeln!(out, "you: {text}");
        }
        Event::ActionStarted { action, .. } => {
            end_text(streaming_text, out);
            let json = serde_json::to_value(action).unwrap_or_default();
            let mut args = json.as_object().cloned().unwrap_or_default();
            args.remove("type");
            let args = if args.is_empty() {
                String::new()
            } else {
                format!(" {}", serde_json::Value::Object(args))
            };
            let _ = writeln!(out, "→ {}{args}", action.name());
        }
        Event::ActionFinished { outcome, .. } => {
            if !outcome.ok {
                let _ = writeln!(
                    out,
                    "  ✗ {}",
                    outcome.message.as_deref().unwrap_or("failed")
                );
            } else if let Some(m) = outcome
                .message
                .as_deref()
                .filter(|m| m.starts_with("dry-run"))
            {
                // A dry run does nothing, so say what would have happened.
                let _ = writeln!(out, "  · {m}");
            }
        }
        Event::Finished { summary } => {
            end_text(streaming_text, out);
            let _ = writeln!(out, "✓ {summary}");
        }
        Event::Stopped { reason } => {
            end_text(streaming_text, out);
            let _ = writeln!(out, "■ {reason}");
        }
        Event::Error { message } => {
            end_text(streaming_text, out);
            let _ = writeln!(out, "✗ error: {message}");
        }
        Event::State { state } => {
            return matches!(
                state,
                SessionState::Finished | SessionState::Stopped | SessionState::Failed
            );
        }
        Event::Frame { .. } => {}
    }
    false
}
