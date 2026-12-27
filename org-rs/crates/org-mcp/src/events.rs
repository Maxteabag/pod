//! An upstream may answer a call with an event stream instead of one JSON body. The answer is one
//! message among others in it: progress, log lines, questions of the server's own.
use serde_json::Value;

#[derive(Default)]
pub(super) struct EventStream {
    line: Vec<u8>,
    data: Vec<u8>,
    after_cr: bool,
    past_first_line: bool,
}

/// An event was not JSON.
#[derive(Debug, PartialEq)]
pub(super) struct Unreadable;

impl EventStream {
    /// Takes the next bytes, cut anywhere, and gives the answer to `id` once it is complete.
    pub(super) fn feed(&mut self, bytes: &[u8], id: &Value) -> Result<Option<Value>, Unreadable> {
        for &byte in bytes {
            // A line ends in CR, LF or both.
            let second_half = std::mem::take(&mut self.after_cr) && byte == b'\n';
            if second_half {
                continue;
            }
            if byte != b'\n' && byte != b'\r' {
                self.line.push(byte);
                continue;
            }
            self.after_cr = byte == b'\r';
            if let Some(answer) = self.end_line(id)? {
                return Ok(Some(answer));
            }
        }
        Ok(None)
    }

    /// The stream is over. Its last event may lack the empty line that ends one.
    pub(super) fn finish(mut self, id: &Value) -> Result<Option<Value>, Unreadable> {
        if !self.line.is_empty() {
            self.end_line(id)?;
        }
        self.end_event(id)
    }

    fn end_line(&mut self, id: &Value) -> Result<Option<Value>, Unreadable> {
        let line = std::mem::take(&mut self.line);
        let mut line = line.as_slice();
        if !std::mem::replace(&mut self.past_first_line, true) {
            line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        }
        if line.is_empty() {
            return self.end_event(id);
        }
        if let Some(value) = line.strip_prefix(b"data:") {
            self.data
                .extend_from_slice(value.strip_prefix(b" ").unwrap_or(value));
            self.data.push(b'\n');
        }
        Ok(None)
    }

    fn end_event(&mut self, id: &Value) -> Result<Option<Value>, Unreadable> {
        let data = std::mem::take(&mut self.data);
        if data.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let messages = match serde_json::from_slice(&data).map_err(|_| Unreadable)? {
            Value::Array(batch) => batch,
            one => vec![one],
        };
        Ok(messages.into_iter().find(|message| answers(message, id)))
    }
}

/// A request of the server's own may carry the same ID as ours, but names a method. An error
/// without an ID is about the one request there was.
fn answers(message: &Value, id: &Value) -> bool {
    let has = |key: &str| message.get(key).is_some();
    let about = message.get("id").unwrap_or(&Value::Null);
    !has("method")
        && ((has("result") && about == id) || (has("error") && (about == id || about.is_null())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(stream: &[u8], step: usize) -> Result<Option<Value>, Unreadable> {
        let mut events = EventStream::default();
        for part in stream.chunks(step) {
            if let Some(answer) = events.feed(part, &json!(1))? {
                return Ok(Some(answer));
            }
        }
        events.finish(&json!(1))
    }

    #[test]
    fn the_answer_is_found_however_the_stream_is_cut() {
        let answer = json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "blåbær"}});
        let lines = [
            "\u{feff}: a comment",
            "id: 7",
            "retry: 100",
            "data:",
            "",
            "event: message",
            r#"data: {"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#,
            "",
            r#"data: {"jsonrpc":"2.0","id":1,"method":"sampling/createMessage","params":{}}"#,
            "",
            r#"data: {"jsonrpc":"2.0","id":2,"result":{"text":"of another call"}}"#,
            "",
            r#"data:{"jsonrpc":"2.0","id":1,"#,
            r#"data: "result":{"text":"blåbær"}}"#,
            "",
            "",
        ];
        for end in ["\n", "\r\n", "\r"] {
            let stream = lines.join(end);
            for step in [1, 2, 3, 7, stream.len()] {
                let got = read(stream.as_bytes(), step).unwrap();
                assert_eq!(got.as_ref(), Some(&answer), "{end:?} {step}");
            }
        }
    }

    #[test]
    fn a_stream_that_only_ends_still_gives_its_last_event() {
        let error = json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700}});
        for end in ["", "\n"] {
            let stream = format!("data: {error}{end}");
            assert_eq!(read(stream.as_bytes(), 5).unwrap(), Some(error.clone()));
        }
        let batch = json!([{"id": 3, "result": {}}, {"id": 1, "result": {"n": 1}}]);
        let got = read(format!("data: {batch}\n\n").as_bytes(), 9).unwrap();
        assert_eq!(got, Some(json!({"id": 1, "result": {"n": 1}})));
    }

    #[test]
    fn a_stream_without_the_answer_has_none() {
        for stream in ["", "\n\n", ": ping\n\n", "data: {}\n\n", "data: 1\n\n"] {
            assert_eq!(read(stream.as_bytes(), 4), Ok(None), "{stream:?}");
        }
        assert_eq!(read(b"data: {\"id\":1,\n\n", 4), Err(Unreadable));
    }
}
