//! Turns the agent's event stream into the rows shown in the activity list.

use ghostwright_core::action::Action;
use ghostwright_core::event::Event;
use ghostwright_core::geometry::Point;

#[derive(Debug, Clone, PartialEq)]
pub enum ActionStatus {
    Running,
    Done,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// Streamed model text, coalesced.
    Thought(String),
    Action {
        index: u64,
        name: &'static str,
        args: String,
        status: ActionStatus,
        at_ms: u64,
        /// Where on the real screen this action points (for the preview marker).
        point: Option<Point>,
    },
    User(String),
    Finished(String),
    Stopped(String),
    Error(String),
}

#[derive(Debug, Default, Clone)]
pub struct Timeline {
    pub rows: Vec<Row>,
    /// Last on-screen point an action touched.
    pub last_point: Option<Point>,
    pub action_count: u64,
}

fn args_of(a: &Action) -> String {
    match a {
        Action::Click {
            x,
            y,
            button,
            count,
        } => {
            let b = match button {
                ghostwright_core::MouseButton::Left => "",
                ghostwright_core::MouseButton::Right => " right",
                ghostwright_core::MouseButton::Middle => " middle",
            };
            let c = if *count > 1 {
                format!(" ×{count}")
            } else {
                String::new()
            };
            format!("{x}, {y}{b}{c}")
        }
        Action::MouseMove { x, y } => format!("{x}, {y}"),
        Action::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
        } => format!("{from_x}, {from_y} → {to_x}, {to_y}"),
        Action::Scroll { x, y, dx, dy } => format!(
            "{x}, {y}  dy {dy}{}",
            if *dx != 0 {
                format!(" dx {dx}")
            } else {
                String::new()
            }
        ),
        Action::Type { text } => format!("“{}”", clip(text, 60)),
        Action::Key { keys } => keys.clone(),
        Action::Wait { ms } => format!("{ms} ms"),
        Action::Screenshot { region } => region
            .map(|r| format!("{}×{} at {}, {}", r.width, r.height, r.x, r.y))
            .unwrap_or_default(),
        Action::FocusWindow { id } => format!("{id}"),
        Action::Workspace { to } => to.clone(),
        Action::Window { title, .. } => title.clone().unwrap_or_default(),
        Action::ClipboardSet { text } => format!("“{}”", clip(text, 40)),
        Action::OpenUrl { url } => clip(url, 60),
        _ => String::new(),
    }
}

fn clip(s: &str, n: usize) -> String {
    let one: String = s.chars().map(|c| if c == '\n' { ' ' } else { c }).collect();
    if one.chars().count() > n {
        format!("{}…", one.chars().take(n).collect::<String>())
    } else {
        one
    }
}

fn point_of(a: &Action) -> Option<Point> {
    match a {
        Action::Click { x, y, .. } | Action::MouseMove { x, y } | Action::Scroll { x, y, .. } => {
            Some(Point::new(*x, *y))
        }
        Action::Drag { to_x, to_y, .. } => Some(Point::new(*to_x, *to_y)),
        _ => None,
    }
}

impl Timeline {
    pub fn reduce(&mut self, ev: &Event, at_ms: u64) {
        match ev {
            Event::Thinking { text } => match self.rows.last_mut() {
                Some(Row::Thought(t)) => t.push_str(text),
                _ => self.rows.push(Row::Thought(text.clone())),
            },
            Event::UserMessage { text } => self.rows.push(Row::User(text.clone())),
            Event::ActionStarted { index, action } => {
                self.action_count += 1;
                let point = point_of(action);
                if point.is_some() {
                    self.last_point = point;
                }
                self.rows.push(Row::Action {
                    index: *index,
                    name: action.name(),
                    args: args_of(action),
                    status: ActionStatus::Running,
                    at_ms,
                    point,
                });
            }
            Event::ActionFinished { index, outcome, .. } => {
                for r in self.rows.iter_mut().rev() {
                    if let Row::Action {
                        index: i, status, ..
                    } = r
                    {
                        if i == index {
                            *status = if outcome.ok {
                                ActionStatus::Done
                            } else {
                                ActionStatus::Failed(
                                    outcome.message.clone().unwrap_or_else(|| "failed".into()),
                                )
                            };
                            break;
                        }
                    }
                }
            }
            Event::Finished { summary } => self.rows.push(Row::Finished(summary.clone())),
            Event::Stopped { reason } => self.rows.push(Row::Stopped(reason.clone())),
            Event::Error { message } => self.rows.push(Row::Error(message.clone())),
            Event::State { .. } | Event::Frame { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostwright_core::action::{ActionOutcome, MouseButton};

    fn click(i: u64, x: i32, y: i32) -> Event {
        Event::ActionStarted {
            index: i,
            action: Action::Click {
                x,
                y,
                button: MouseButton::Left,
                count: 1,
            },
        }
    }

    #[test]
    fn coalesces_thinking_and_pairs_actions() {
        let mut t = Timeline::default();
        t.reduce(
            &Event::Thinking {
                text: "Clic".into(),
            },
            0,
        );
        t.reduce(
            &Event::Thinking {
                text: "king".into(),
            },
            5,
        );
        assert_eq!(t.rows, vec![Row::Thought("Clicking".into())]);
        t.reduce(&click(1, 10, 20), 100);
        t.reduce(
            &Event::ActionFinished {
                index: 1,
                action: Action::Wait { ms: 0 },
                outcome: ActionOutcome::ok(),
                timings: None,
            },
            120,
        );
        match &t.rows[1] {
            Row::Action {
                status,
                args,
                name,
                at_ms,
                ..
            } => {
                assert_eq!((*status).clone(), ActionStatus::Done);
                assert_eq!((args.as_str(), *name, *at_ms), ("10, 20", "click", 100));
            }
            r => panic!("{r:?}"),
        }
        assert_eq!(t.last_point, Some(Point::new(10, 20)));
        assert_eq!(t.action_count, 1);
    }

    #[test]
    fn failures_carry_their_message_and_text_restarts_after_actions() {
        let mut t = Timeline::default();
        t.reduce(&click(1, 1, 1), 0);
        t.reduce(
            &Event::ActionFinished {
                index: 1,
                action: Action::Wait { ms: 0 },
                outcome: ActionOutcome::err("blocked"),
                timings: None,
            },
            1,
        );
        t.reduce(
            &Event::Thinking {
                text: "again".into(),
            },
            2,
        );
        assert!(
            matches!(&t.rows[0], Row::Action { status: ActionStatus::Failed(m), .. } if m == "blocked")
        );
        assert_eq!(t.rows[1], Row::Thought("again".into()));
    }

    #[test]
    fn arg_formatting() {
        assert_eq!(
            args_of(&Action::Type {
                text: "a\nb".into()
            }),
            "“a b”"
        );
        assert_eq!(
            args_of(&Action::Drag {
                from_x: 1,
                from_y: 2,
                to_x: 3,
                to_y: 4
            }),
            "1, 2 → 3, 4"
        );
        assert_eq!(
            args_of(&Action::Click {
                x: 1,
                y: 2,
                button: MouseButton::Right,
                count: 2
            }),
            "1, 2 right ×2"
        );
        assert!(
            args_of(&Action::Type {
                text: "x".repeat(200)
            })
            .ends_with("…”")
                || args_of(&Action::Type {
                    text: "x".repeat(200)
                })
                .contains('…')
        );
    }

    #[test]
    fn terminal_rows() {
        let mut t = Timeline::default();
        t.reduce(
            &Event::Finished {
                summary: "ok".into(),
            },
            0,
        );
        t.reduce(
            &Event::Error {
                message: "bad".into(),
            },
            0,
        );
        t.reduce(
            &Event::State {
                state: ghostwright_core::event::SessionState::Finished,
            },
            0,
        );
        assert_eq!(t.rows.len(), 2);
    }
}
