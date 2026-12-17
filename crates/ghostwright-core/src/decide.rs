//! A fast "decision" step for bounded questions that should not need the big planning model.
//!
//! The one question with a real consumer today is **is this overheard speech addressed to the
//! assistant?** (`voice.ignore_unaddressed`). Two deciders answer it:
//!
//! * [`HeuristicDecider`]: offline, instant, rule based. Always available.
//! * [`ModelDecider`]: asks any [`ModelProvider`] (ideally a small, fast model) to call an
//!   `answer` tool, under a hard timeout, and falls back to the heuristic on a timeout, an error
//!   or an answer it cannot read. It can only ever make the heuristic better informed; it never
//!   blocks the voice loop for longer than its timeout.

use crate::audio::parse_command;
use crate::geometry::Point;
use crate::grammar::{parse_instant, InstantMemory};
use crate::model::{ContentBlock, Message, ModelProvider, ModelRequest, ToolSpec};
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// Cannot tell. Callers treat this as "yes": ignoring someone who did mean it is worse than
    /// acting on a stray remark.
    Unsure,
}

impl Answer {
    /// Should the utterance be acted on?
    pub fn is_addressed(self) -> bool {
        self != Answer::No
    }
}

#[async_trait]
pub trait Decider: Send + Sync {
    fn name(&self) -> &str;
    /// Was `text`, just heard by the microphone, meant for the assistant?
    async fn addressed_to_me(&self, text: &str) -> Answer;
}

const REQUEST_OPENERS: &[&str] = &[
    "please",
    "can you",
    "could you",
    "would you",
    "will you",
    "i want you to",
    "i need you to",
    "i would like you to",
    "i'd like you to",
    "let's",
    "lets",
    "go ahead",
];

const IMPERATIVES: &[&str] = &[
    "open",
    "close",
    "click",
    "double",
    "right",
    "type",
    "write",
    "press",
    "hit",
    "scroll",
    "search",
    "find",
    "go",
    "navigate",
    "show",
    "take",
    "switch",
    "select",
    "copy",
    "paste",
    "delete",
    "remove",
    "send",
    "reply",
    "forward",
    "create",
    "make",
    "add",
    "start",
    "stop",
    "run",
    "launch",
    "play",
    "pause",
    "download",
    "save",
    "rename",
    "move",
    "drag",
    "fill",
    "log",
    "sign",
    "check",
    "read",
    "look",
    "zoom",
    "refresh",
    "reload",
    "tell",
    "give",
    "set",
    "turn",
    "enable",
    "disable",
    "install",
    "update",
    "compose",
    "schedule",
    "book",
    "order",
    "increase",
    "decrease",
    "mute",
    "unmute",
    "maximize",
    "minimize",
    "undo",
    "redo",
    "bring",
    "put",
    "pull",
    "fetch",
    "get",
    "list",
    "summarize",
    "translate",
    "calculate",
    "compute",
];

const CONVERSATION: &[&str] = &[
    "yeah", "yes", "yep", "nope", "no", "okay", "ok", "hmm", "uh", "um", "so", "well", "anyway",
    "right", "sure", "thanks", "thank", "lol", "haha", "oh", "ah", "wow", "i think", "i told",
    "i was", "i said", "he", "she", "they", "we", "you know", "that's", "it's", "what a", "nice",
    "great", "cool", "really",
];

/// Rule-based judge of whether speech is addressed to the assistant.
#[derive(Debug, Clone)]
pub struct HeuristicDecider {
    wake_words: Vec<String>,
}

impl HeuristicDecider {
    pub fn new(wake_words: Vec<String>) -> Self {
        Self {
            wake_words: wake_words.into_iter().map(|w| w.to_lowercase()).collect(),
        }
    }

    pub fn judge(&self, text: &str) -> Answer {
        let lower = text.to_lowercase();
        let words: Vec<String> = lower
            .split(|c: char| !(c.is_alphanumeric() || c == '\''))
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        if words.is_empty() {
            return Answer::No;
        }
        let joined = words.join(" ");
        // Called by name. Speech recognizers split a made-up name ("ghost wright"), so two
        // neighbouring words that spell it together count as well.
        if self.wake_words.iter().any(|w| {
            words.iter().any(|x| x == w)
                || words.windows(2).any(|p| format!("{}{}", p[0], p[1]) == *w)
        }) {
            return Answer::Yes;
        }
        // A command the grammar understands, or a stop/pause/resume word.
        if parse_command(text).is_some()
            || parse_instant(
                text,
                Point::new(0, 0),
                &mut InstantMemory::new(),
                Instant::now(),
            )
            .is_some()
        {
            return Answer::Yes;
        }
        if REQUEST_OPENERS
            .iter()
            .any(|o| joined == *o || joined.starts_with(&format!("{o} ")))
        {
            return Answer::Yes;
        }
        if words.len() >= 2 && IMPERATIVES.contains(&words[0].as_str()) {
            return Answer::Yes;
        }
        if CONVERSATION
            .iter()
            .any(|c| joined == *c || joined.starts_with(&format!("{c} ")))
        {
            return Answer::No;
        }
        Answer::Unsure
    }
}

#[async_trait]
impl Decider for HeuristicDecider {
    fn name(&self) -> &str {
        "heuristic"
    }
    async fn addressed_to_me(&self, text: &str) -> Answer {
        self.judge(text)
    }
}

const SYSTEM: &str = "You are a gatekeeper for a voice assistant that controls the user's computer. You are given one piece of speech picked up by the microphone. Decide whether the user said it to the assistant as a request, command or question about the computer (yes), or whether it is background talk, a remark to someone else, or thinking aloud (no). Reply only by calling the `answer` tool.";

fn answer_tool() -> ToolSpec {
    ToolSpec {
        name: "answer".into(),
        description: "Your decision.".into(),
        input_schema: json!({
            "type": "object",
            "properties": {"addressed": {"type": "string", "enum": ["yes", "no"]}},
            "required": ["addressed"],
        }),
    }
}

/// Asks a model, with the heuristic as the safety net.
pub struct ModelDecider {
    model: Arc<dyn ModelProvider>,
    fallback: HeuristicDecider,
    timeout: Duration,
}

impl ModelDecider {
    pub fn new(
        model: Arc<dyn ModelProvider>,
        fallback: HeuristicDecider,
        timeout: Duration,
    ) -> Self {
        Self {
            model,
            fallback,
            timeout,
        }
    }

    fn parse(resp: &crate::model::ModelResponse) -> Option<Answer> {
        let word = |s: &str| match s
            .trim()
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_lowercase()
            .as_str()
        {
            "yes" | "true" => Some(Answer::Yes),
            "no" | "false" => Some(Answer::No),
            _ => None,
        };
        for (_, name, input) in resp.tool_calls() {
            if name == "answer" {
                if let Some(a) = input["addressed"].as_str().and_then(word) {
                    return Some(a);
                }
            }
        }
        // A model that ignored the tool and just said "Yes." / "No".
        resp.content.iter().find_map(|b| match b {
            ContentBlock::Text { text } => word(text.split_whitespace().next().unwrap_or("")),
            _ => None,
        })
    }
}

#[async_trait]
impl Decider for ModelDecider {
    fn name(&self) -> &str {
        "model"
    }
    async fn addressed_to_me(&self, text: &str) -> Answer {
        let req = ModelRequest {
            system: Some(SYSTEM.into()),
            messages: vec![Message::user_text(format!("Overheard speech: \"{text}\""))],
            tools: vec![answer_tool()],
            max_tokens: 32,
            temperature: Some(0.0),
        };
        match tokio::time::timeout(self.timeout, self.model.complete(req)).await {
            Ok(Ok(resp)) => Self::parse(&resp).unwrap_or_else(|| self.fallback.judge(text)),
            Ok(Err(e)) => {
                tracing::debug!("decision model failed ({e}); using the heuristic");
                self.fallback.judge(text)
            }
            Err(_) => {
                tracing::debug!("decision model timed out; using the heuristic");
                self.fallback.judge(text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h() -> HeuristicDecider {
        HeuristicDecider::new(vec!["ghostwright".into()])
    }

    #[test]
    fn requests_are_addressed_chatter_is_not() {
        for yes in [
            "open the browser and search for flights",
            "Ghostwright what is on my screen",
            "hey ghost wright are you there",
            "hey ghostwright",
            "hey ghost wright are you there",
            "please scroll down a bit",
            "can you close this window",
            "I need you to find the invoice",
            "scroll down",
            "next tab",
            "stop",
            "click",
            "type hello",
            "search for cheap flights to Lisbon",
            "Let's open the calendar",
        ] {
            assert_eq!(h().judge(yes), Answer::Yes, "{yes}");
        }
        for no in [
            "yeah I told him about it yesterday",
            "hmm okay",
            "so anyway she said that we should go",
            "that's really nice",
            "uh",
            "thanks",
            "",
            "...",
        ] {
            assert_eq!(h().judge(no), Answer::No, "{no:?}");
        }
        // Not clear either way: acted on (is_addressed), because ignoring a real request is worse.
        let a = h().judge("that dog looks hungry");
        assert_eq!(a, Answer::Unsure);
        assert!(a.is_addressed());
        assert!(!Answer::No.is_addressed());
    }

    #[test]
    fn a_single_ordinary_word_is_not_a_command() {
        assert_eq!(h().judge("open"), Answer::Unsure);
        assert_eq!(
            h().judge("copy"),
            Answer::Yes,
            "copy is an instant command on its own"
        );
    }
}
