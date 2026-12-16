//! Minimal Server-Sent Events parser over a byte stream.

use bytes::Bytes;
use futures::stream::{BoxStream, Stream, StreamExt};
use ghosthand_core::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental parser: feed bytes, get complete events.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(chunk);
        let mut out = vec![];
        // An event ends at a blank line (\n\n, \r\n\r\n or \r\r).
        while let Some((pos, len)) = find_boundary(&self.buf) {
            let block: Vec<u8> = self.buf.drain(..pos + len).collect();
            let text = String::from_utf8_lossy(&block[..pos]);
            if let Some(ev) = parse_block(&text) {
                out.push(ev);
            }
        }
        out
    }

    /// Flush a trailing event with no final blank line.
    pub fn finish(&mut self) -> Option<SseEvent> {
        let text = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
        parse_block(&text)
    }
}

fn find_boundary(b: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"\r\n\r\n") {
            return Some((i, 4));
        }
        if b[i..].starts_with(b"\n\n") || b[i..].starts_with(b"\r\r") {
            return Some((i, 2));
        }
        i += 1;
    }
    None
}

fn parse_block(text: &str) -> Option<SseEvent> {
    let mut ev = SseEvent::default();
    let mut has_data = false;
    for line in text.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => ev.event = Some(value.to_string()),
            "data" => {
                if has_data {
                    ev.data.push('\n');
                }
                ev.data.push_str(value);
                has_data = true;
            }
            _ => {}
        }
    }
    (has_data || ev.event.is_some()).then_some(ev)
}

/// Turn an HTTP byte stream into SSE events.
pub fn events<S>(bytes: S) -> BoxStream<'static, Result<SseEvent>>
where
    S: Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send + 'static,
{
    let state = (
        Box::pin(bytes),
        SseParser::default(),
        std::collections::VecDeque::<SseEvent>::new(),
        false,
    );
    futures::stream::unfold(
        state,
        |(mut src, mut parser, mut queue, mut done)| async move {
            loop {
                if let Some(ev) = queue.pop_front() {
                    return Some((Ok(ev), (src, parser, queue, done)));
                }
                if done {
                    return None;
                }
                match src.next().await {
                    Some(Ok(chunk)) => queue.extend(parser.feed(&chunk)),
                    Some(Err(e)) => {
                        done = true;
                        return Some((
                            Err(Error::model(format!("stream error: {e}"))),
                            (src, parser, queue, done),
                        ));
                    }
                    None => {
                        done = true;
                        if let Some(ev) = parser.finish() {
                            queue.push_back(ev);
                        }
                    }
                }
            }
        },
    )
    .boxed()
}

/// Provider-specific translation of SSE events into [`ghosthand_core::model::ModelChunk`]s.
pub trait Processor: Send + 'static {
    fn event(&mut self, ev: SseEvent) -> Result<Vec<ghosthand_core::model::ModelChunk>>;
    /// Called once when the stream ends; may emit trailing chunks (e.g. `Done`).
    fn finish(&mut self) -> Vec<ghosthand_core::model::ModelChunk>;
}

/// Drive a [`Processor`] over an SSE stream.
pub fn process<P: Processor>(
    sse: BoxStream<'static, Result<SseEvent>>,
    p: P,
) -> ghosthand_core::model::ChunkStream {
    use ghosthand_core::model::ModelChunk;
    let state = (
        sse,
        p,
        std::collections::VecDeque::<ModelChunk>::new(),
        false,
    );
    futures::stream::unfold(state, |(mut sse, mut p, mut q, mut ended)| async move {
        loop {
            if let Some(c) = q.pop_front() {
                return Some((Ok(c), (sse, p, q, ended)));
            }
            if ended {
                return None;
            }
            match sse.next().await {
                Some(Ok(ev)) => match p.event(ev) {
                    Ok(chunks) => q.extend(chunks),
                    Err(e) => {
                        ended = true;
                        return Some((Err(e), (sse, p, q, ended)));
                    }
                },
                Some(Err(e)) => {
                    ended = true;
                    return Some((Err(e), (sse, p, q, ended)));
                }
                None => {
                    ended = true;
                    q.extend(p.finish());
                }
            }
        }
    })
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_across_chunk_boundaries() {
        let mut p = SseParser::default();
        assert!(p.feed(b"event: a\ndata: {\"x\"").is_empty());
        let evs = p.feed(b":1}\n\ndata: second\n\n");
        assert_eq!(evs.len(), 2);
        assert_eq!(
            evs[0],
            SseEvent {
                event: Some("a".into()),
                data: "{\"x\":1}".into()
            }
        );
        assert_eq!(evs[1].data, "second");
    }

    #[test]
    fn crlf_comments_and_multiline() {
        let mut p = SseParser::default();
        let evs = p.feed(b": ping\r\n\r\ndata: l1\r\ndata: l2\r\n\r\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "l1\nl2");
    }

    #[test]
    fn trailing_event_without_blank_line() {
        let mut p = SseParser::default();
        assert!(p.feed(b"data: tail").is_empty());
        assert_eq!(p.finish().unwrap().data, "tail");
    }
}
