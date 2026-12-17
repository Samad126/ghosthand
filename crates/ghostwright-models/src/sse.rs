//! Minimal Server-Sent Events parser over a byte stream.

use bytes::Bytes;
use futures::stream::{BoxStream, Stream, StreamExt};
use ghostwright_core::{Error, Result};

pub use ghostwright_core::sse::{SseEvent, SseParser};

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

/// Provider-specific translation of SSE events into [`ghostwright_core::model::ModelChunk`]s.
pub trait Processor: Send + 'static {
    fn event(&mut self, ev: SseEvent) -> Result<Vec<ghostwright_core::model::ModelChunk>>;
    /// Called once when the stream ends; may emit trailing chunks (e.g. `Done`).
    fn finish(&mut self) -> Vec<ghostwright_core::model::ModelChunk>;
}

/// Drive a [`Processor`] over an SSE stream.
pub fn process<P: Processor>(
    sse: BoxStream<'static, Result<SseEvent>>,
    p: P,
) -> ghostwright_core::model::ChunkStream {
    use ghostwright_core::model::ModelChunk;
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
