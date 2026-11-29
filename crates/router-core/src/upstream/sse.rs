use std::fmt;

use bytes::Bytes;

const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
    pub retry: Option<String>,
    /// Raw normalized frame bytes ready to emit downstream (`Bytes`).
    pub raw_bytes: Bytes,
    pub is_comment_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseParseError {
    InvalidUtf8,
    EventTooLarge,
}

impl fmt::Display for SseParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 => f.write_str("upstream SSE stream emitted invalid UTF-8"),
            Self::EventTooLarge => f.write_str("upstream SSE event exceeded bounded buffer limit"),
        }
    }
}

impl std::error::Error for SseParseError {}

/// Incremental, UTF-8-safe, CRLF/LF/CR-tolerant SSE parser.
/// Never treats raw TCP chunks as complete SSE events.
pub struct SseParser {
    utf8_tail: Vec<u8>,
    line_buf: String,
    last_char_was_cr: bool,
    cur_event: Option<String>,
    cur_data: Vec<String>,
    cur_id: Option<String>,
    cur_retry: Option<String>,
    cur_comments: Vec<String>,
    cur_bytes: usize,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    pub fn new() -> Self {
        Self {
            utf8_tail: Vec::with_capacity(4),
            line_buf: String::new(),
            last_char_was_cr: false,
            cur_event: None,
            cur_data: Vec::new(),
            cur_id: None,
            cur_retry: None,
            cur_comments: Vec::new(),
            cur_bytes: 0,
        }
    }

    /// Feeds an arbitrary byte slice from the network and returns any completed SSE frames.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, SseParseError> {
        let mut combined;
        let slice = if self.utf8_tail.is_empty() {
            chunk
        } else {
            combined = Vec::with_capacity(self.utf8_tail.len() + chunk.len());
            combined.extend_from_slice(&self.utf8_tail);
            combined.extend_from_slice(chunk);
            self.utf8_tail.clear();
            &combined
        };

        let valid_str = match std::str::from_utf8(slice) {
            Ok(s) => s,
            Err(e) => {
                if e.error_len().is_none() {
                    // Incomplete multi-byte UTF-8 sequence at the end of the chunk; buffer it.
                    let valid_up_to = e.valid_up_to();
                    self.utf8_tail.extend_from_slice(&slice[valid_up_to..]);
                    // Safe because `valid_up_to` is guaranteed valid UTF-8.
                    std::str::from_utf8(&slice[..valid_up_to])
                        .map_err(|_| SseParseError::InvalidUtf8)?
                } else {
                    return Err(SseParseError::InvalidUtf8);
                }
            }
        };

        let mut frames = Vec::new();
        self.process_str(valid_str, &mut frames)?;
        Ok(frames)
    }

    /// Flushes every frame still buffered on clean EOF.
    ///
    /// Returns a `Vec`, not one optional frame: the trailing unterminated line
    /// can flush a frame of its own (e.g. a bare comment) and pending event
    /// fields flush as another. The old `finish` returned only the pending-event
    /// frame, so a trailing-line frame was silently lost when an upstream ended
    /// on `data: ...` without the final blank line. Order is preserved and a
    /// second `finish()` yields nothing.
    pub fn finish(&mut self) -> Result<Vec<SseFrame>, SseParseError> {
        if !self.utf8_tail.is_empty() {
            return Err(SseParseError::InvalidUtf8);
        }
        let mut frames = Vec::new();
        if !self.line_buf.is_empty() {
            let line = std::mem::take(&mut self.line_buf);
            self.handle_line(&line, &mut frames)?;
        }
        if let Some(frame) = self.flush_event() {
            frames.push(frame);
        }
        Ok(frames)
    }

    fn process_str(&mut self, s: &str, frames: &mut Vec<SseFrame>) -> Result<(), SseParseError> {
        for ch in s.chars() {
            if self.last_char_was_cr {
                self.last_char_was_cr = false;
                if ch == '\n' {
                    continue;
                }
            }
            match ch {
                '\r' => {
                    self.last_char_was_cr = true;
                    let line = std::mem::take(&mut self.line_buf);
                    self.handle_line(&line, frames)?;
                }
                '\n' => {
                    let line = std::mem::take(&mut self.line_buf);
                    self.handle_line(&line, frames)?;
                }
                other => {
                    if self.line_buf.len() + other.len_utf8() > MAX_SSE_LINE_BYTES {
                        return Err(SseParseError::EventTooLarge);
                    }
                    self.line_buf.push(other);
                }
            }
        }
        Ok(())
    }

    fn handle_line(&mut self, line: &str, frames: &mut Vec<SseFrame>) -> Result<(), SseParseError> {
        // Strip UTF-8 BOM on very first line if present
        let line = line.strip_prefix('\u{feff}').unwrap_or(line);

        if line.is_empty() {
            if let Some(frame) = self.flush_event() {
                frames.push(frame);
            }
            return Ok(());
        }

        self.cur_bytes = self.cur_bytes.saturating_add(line.len() + 1);
        if self.cur_bytes > MAX_SSE_EVENT_BYTES {
            return Err(SseParseError::EventTooLarge);
        }

        if let Some(comment) = line.strip_prefix(':') {
            self.cur_comments.push(comment.to_string());
            // Flush standalone comment immediately as heartbeat if no event fields are pending.
            if self.cur_event.is_none()
                && self.cur_data.is_empty()
                && self.cur_id.is_none()
                && self.cur_retry.is_none()
            {
                if let Some(frame) = self.flush_event() {
                    frames.push(frame);
                }
            }
            return Ok(());
        }

        let (field, value) = match line.split_once(':') {
            Some((f, rest)) => (f, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };

        match field {
            "event" => self.cur_event = Some(value.to_string()),
            "data" => self.cur_data.push(value.to_string()),
            "id" if !value.contains('\0') => self.cur_id = Some(value.to_string()),
            "retry" if value.bytes().all(|b| b.is_ascii_digit()) => {
                self.cur_retry = Some(value.to_string());
            }
            _ => {}
        }
        Ok(())
    }

    fn flush_event(&mut self) -> Option<SseFrame> {
        let has_fields = self.cur_event.is_some()
            || !self.cur_data.is_empty()
            || self.cur_id.is_some()
            || self.cur_retry.is_some();

        if !has_fields && self.cur_comments.is_empty() {
            self.cur_bytes = 0;
            return None;
        }

        let event = self.cur_event.take();
        let data_lines = std::mem::take(&mut self.cur_data);
        let id = self.cur_id.take();
        let retry = self.cur_retry.take();
        let comments = std::mem::take(&mut self.cur_comments);
        self.cur_bytes = 0;

        let mut raw = String::new();
        for c in &comments {
            raw.push(':');
            raw.push_str(c);
            raw.push('\n');
        }
        if let Some(ev) = &event {
            raw.push_str("event: ");
            raw.push_str(ev);
            raw.push('\n');
        }
        if let Some(i) = &id {
            raw.push_str("id: ");
            raw.push_str(i);
            raw.push('\n');
        }
        if let Some(r) = &retry {
            raw.push_str("retry: ");
            raw.push_str(r);
            raw.push('\n');
        }
        for d in &data_lines {
            raw.push_str("data: ");
            raw.push_str(d);
            raw.push('\n');
        }
        raw.push('\n');

        let data = data_lines.join("\n");
        let is_comment_only = !has_fields && !comments.is_empty();

        Some(SseFrame {
            event,
            data,
            id,
            retry,
            raw_bytes: Bytes::from(raw),
            is_comment_only,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_split_utf8_and_crlf_across_chunks() {
        let payload = "event: message_delta\r\ndata: {\"text\":\"你好世界\"}\r\n\r\n";
        let bytes = payload.as_bytes();
        let mut parser = SseParser::new();

        // Find the middle of the first 3-byte Chinese character '你'
        let ni_pos = payload.find("你").unwrap();
        let split1 = ni_pos + 1;
        let split2 = ni_pos + 4;

        assert!(parser.push_chunk(&bytes[..split1]).unwrap().is_empty());
        assert!(parser
            .push_chunk(&bytes[split1..split2])
            .unwrap()
            .is_empty());
        let frames = parser.push_chunk(&bytes[split2..]).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].event.as_deref(), Some("message_delta"));
        assert_eq!(frames[0].data, "{\"text\":\"你好世界\"}");
    }

    #[test]
    fn parses_multiple_events_and_comments_in_one_chunk() {
        let payload =
            ": ping\n\nevent: response.created\ndata: {\"id\":\"r1\"}\n\ndata: [DONE]\n\n";
        let mut parser = SseParser::new();
        let frames = parser.push_chunk(payload.as_bytes()).unwrap();
        assert_eq!(frames.len(), 3);
        assert!(frames[0].is_comment_only);
        assert_eq!(frames[1].event.as_deref(), Some("response.created"));
        assert_eq!(frames[2].data, "[DONE]");
    }

    /// EOF 边界：上游以 `data: ...` 结尾且没有尾随空行时，最后一条事件不能丢。
    #[test]
    fn finish_emits_the_trailing_event_without_a_blank_line() {
        let mut parser = SseParser::new();
        let frames = parser
            .push_chunk(b"data: {\"a\":1}\n\ndata: {\"b\":2}")
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "{\"a\":1}");

        let tail = parser.finish().unwrap();
        assert_eq!(tail.len(), 1, "trailing event must not be dropped");
        assert_eq!(tail[0].data, "{\"b\":2}");
        assert!(parser.finish().unwrap().is_empty(), "finish is idempotent");
    }

    /// 残留行补完一帧、同时还有待刷字段时，两帧都要返回（曾只返回一帧）。
    #[test]
    fn finish_returns_every_buffered_frame() {
        // The blank line flushes `second`; the trailing comment has no newline,
        // so only `finish()` flushes it — and it must be returned, not dropped.
        let mut parser = SseParser::new();
        let frames = parser.push_chunk(b"data: second\n\n: tail").unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].data, "second");

        let tail = parser.finish().unwrap();
        assert_eq!(tail.len(), 1, "trailing comment frame must be returned");
        assert!(tail[0].is_comment_only);
        assert_eq!(tail[0].data, "");
        assert!(parser.finish().unwrap().is_empty());
    }

    /// 随机切分（含 CRLF、多字节、注释、空 event 名与超长 data 行）都必须与
    /// 整段喂入得到完全相同的帧序列；这是对 `push_chunk` 边界的模糊测试。
    #[test]
    fn randomized_chunk_splits_preserve_frames() {
        let payloads = [
            "event: e1\ndata: {\"t\":\"你好\"}\n\n: ping\n\ndata: [DONE]\n\n",
            "data: a\r\n\r\nid: 7\r\nretry: 1500\r\ndata: b\r\n\r\n",
            "event:\ndata:\n\ndata: line1\ndata: line2\n\n",
            ": only comment\n\n: second\n\n",
            "data: {\"x\":\"日本語テキスト\"}\n\ndata: tail",
        ];
        // xorshift32：确定性伪随机，失败可复现。
        let mut state: u32 = 0x9E37_79B9;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state
        };

        for payload in payloads {
            let bytes = payload.as_bytes();
            let whole = {
                let mut p = SseParser::new();
                let mut frames = p.push_chunk(bytes).unwrap();
                frames.extend(p.finish().unwrap());
                frames
            };
            for _ in 0..50 {
                let mut cuts: Vec<usize> = (1..bytes.len()).collect();
                for i in (1..cuts.len()).rev() {
                    let j = (next() as usize) % (i + 1);
                    cuts.swap(i, j);
                }
                cuts.truncate((next() as usize) % 5);
                cuts.sort_unstable();

                let mut p = SseParser::new();
                let mut frames = Vec::new();
                let mut start = 0;
                for cut in cuts.iter().copied().chain(std::iter::once(bytes.len())) {
                    frames.extend(p.push_chunk(&bytes[start..cut]).unwrap());
                    start = cut;
                }
                frames.extend(p.finish().unwrap());

                assert_eq!(
                    frames.iter().map(|f| f.data.clone()).collect::<Vec<_>>(),
                    whole.iter().map(|f| f.data.clone()).collect::<Vec<_>>(),
                    "random split changed frames for {payload:?} at {cuts:?}"
                );
                assert_eq!(frames.len(), whole.len(), "frame count changed");
            }
        }
    }

    /// 任意切分都应与整段喂入得到相同的帧序列。
    #[test]
    fn arbitrary_chunk_boundaries_preserve_frames() {
        let payload = "event: e1\ndata: {\"t\":\"你好\"}\n\n: ping\n\ndata: [DONE]\n\n";
        let whole = {
            let mut p = SseParser::new();
            let mut frames = p.push_chunk(payload.as_bytes()).unwrap();
            frames.extend(p.finish().unwrap());
            frames
        };
        for split in 1..payload.len() {
            let bytes = payload.as_bytes();
            let mut p = SseParser::new();
            let mut frames = p.push_chunk(&bytes[..split]).unwrap();
            frames.extend(p.push_chunk(&bytes[split..]).unwrap());
            frames.extend(p.finish().unwrap());
            assert_eq!(
                frames.iter().map(|f| f.data.clone()).collect::<Vec<_>>(),
                whole.iter().map(|f| f.data.clone()).collect::<Vec<_>>(),
                "split at byte {split} changed the frame sequence"
            );
        }
    }
}
