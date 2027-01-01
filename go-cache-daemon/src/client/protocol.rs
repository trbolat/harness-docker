//! The child side of the go command's GOCACHEPROG protocol
//! (cmd/go/internal/cacheprog).

use std::io::{BufRead, Write};

use crate::base64::Decoder;
use crate::json::{self, Object};

pub(super) enum Command {
    Get,
    Put,
    Close,
}

pub(super) struct Request {
    pub id: i64,
    pub command: Command,
    pub action_id: Vec<u8>,
    pub output_id: Vec<u8>,
    pub body_size: i64,
}

#[derive(Default)]
pub(super) struct Response {
    pub id: i64,
    pub err: String,
    /// Set on the first message, which announces what the program can do.
    pub known_commands: bool,
    pub miss: bool,
    pub output_id: Vec<u8>,
    pub size: i64,
    pub time: String,
    pub disk_path: String,
}

impl Response {
    pub fn encode(&self) -> String {
        let mut object = Object::new();
        object.int("ID", self.id);
        if !self.err.is_empty() {
            object.string("Err", &self.err);
        }
        if self.known_commands {
            object.raw("KnownCommands", r#"["get","put","close"]"#);
        }
        if self.miss {
            object.boolean("Miss", true);
        }
        if !self.output_id.is_empty() {
            object.bytes("OutputID", &self.output_id);
        }
        if self.size != 0 {
            object.int("Size", self.size);
        }
        if !self.time.is_empty() {
            object.string("Time", &self.time);
        }
        if !self.disk_path.is_empty() {
            object.string("DiskPath", &self.disk_path);
        }
        object.line()
    }
}

pub(super) struct Reader<R> {
    input: R,
}

impl<R: BufRead> Reader<R> {
    pub fn new(input: R) -> Reader<R> {
        Reader { input }
    }

    /// The next request, None when the go command closed the stream. A request
    /// with a body must be followed by copy_body before next.
    pub fn next(&mut self) -> Result<Option<Request>, String> {
        let mut line = String::new();
        while line.trim().is_empty() {
            line.clear();
            if self.input.read_line(&mut line).map_err(|e| format!("request line: {e}"))? == 0 {
                return Ok(None);
            }
        }
        parse_request(&line).map(Some).map_err(|e| format!("request line: {e}"))
    }

    /// Decodes the body of a put into dst. It is streamed, since a compiled
    /// package can be tens of megabytes. dst must not fail: the rest of the
    /// body has to be read either way.
    pub fn copy_body(&mut self, dst: &mut impl Write, size: i64) -> Result<(), String> {
        self.skip_to_body()?;
        let mut decoder = Decoder::default();
        let mut decoded = Vec::with_capacity(64 << 10);
        let mut written = 0;
        loop {
            let buffered = self.input.fill_buf().map_err(|e| format!("body: {e}"))?;
            if buffered.is_empty() {
                return Err("body: unexpected end of the stream".into());
            }
            // Base64 never holds an escape, so the first quote ends the string.
            let quote = buffered.iter().position(|&b| b == b'"');
            let chunk = &buffered[..quote.unwrap_or(buffered.len()).min(64 << 10)];
            let done = quote == Some(chunk.len());
            let consumed = chunk.len() + usize::from(done);
            decoded.clear();
            decoder.feed(chunk, &mut decoded).map_err(|e| format!("body: {e}"))?;
            self.input.consume(consumed);
            dst.write_all(&decoded).map_err(|e| format!("body: {e}"))?;
            written += decoded.len() as i64;
            if done {
                break;
            }
        }
        decoder.finish().map_err(|e| format!("body: {e}"))?;
        if written != size {
            return Err(format!("body of {written} bytes, announced {size}"));
        }
        Ok(())
    }

    fn skip_to_body(&mut self) -> Result<(), String> {
        loop {
            let buffered = self.input.fill_buf().map_err(|e| format!("body start: {e}"))?;
            let Some(&byte) = buffered.first() else { return Err("body start: end of the stream".into()) };
            self.input.consume(1);
            match byte {
                b'"' => return Ok(()),
                b'\n' | b'\r' | b' ' | b'\t' => {}
                _ => return Err(format!("body starts with {:?}, want a JSON string", byte as char)),
            }
        }
    }
}

fn parse_request(line: &str) -> Result<Request, String> {
    let value = json::parse(line).map_err(|e| e.to_string())?;
    let text = |e: json::Error| e.to_string();
    let command = match value.string("Command").map_err(text)?.as_str() {
        "get" => Command::Get,
        "put" => Command::Put,
        "close" => Command::Close,
        other => return Err(format!("unknown command {other:?}")),
    };
    Ok(Request {
        id: value.int("ID").map_err(text)?,
        command,
        action_id: value.bytes("ActionID").map_err(text)?,
        output_id: value.bytes("OutputID").map_err(text)?,
        body_size: value.int("BodySize").map_err(text)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes 250, 31, 68, ... the expected base64 was made from.
    fn id() -> Vec<u8> {
        (0..32u32).map(|i| (i * 37 + 250) as u8).collect()
    }

    // Printed by Go's encoding/json.
    #[test]
    fn responses_match_the_go_bytes() {
        let id_text = "+h9EaY6z2P0iR2yRttsAJUpvlLneAyhNcpe84QYrUHU=";
        let hit = Response {
            id: 7,
            output_id: id(),
            size: 7,
            time: crate::timestamp::rfc3339_nano(1_798_765_432_000_000_005),
            disk_path: "/ram/o/x".into(),
            ..Default::default()
        };
        for (line, response) in [
            (
                r#"{"ID":0,"KnownCommands":["get","put","close"]}"#.to_owned(),
                Response { known_commands: true, ..Default::default() },
            ),
            (
                format!(
                    r#"{{"ID":7,"OutputID":"{id_text}","Size":7,"Time":"2027-01-01T01:03:52.000000005Z","DiskPath":"/ram/o/x"}}"#
                ),
                hit,
            ),
            (r#"{"ID":7,"Miss":true}"#.into(), Response { id: 7, miss: true, ..Default::default() }),
            (
                r#"{"ID":7,"DiskPath":"/ram/o/x"}"#.into(),
                Response { id: 7, disk_path: "/ram/o/x".into(), ..Default::default() },
            ),
        ] {
            assert_eq!(response.encode(), format!("{line}\n"));
        }
    }

    #[test]
    fn a_body_is_decoded_across_any_buffer_boundary() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let stream = format!("\n\"{}\"\n", crate::base64::encode(&body));
        for capacity in [1, 3, 7, 4096, 1 << 20] {
            let mut reader = Reader::new(std::io::BufReader::with_capacity(capacity, stream.as_bytes()));
            let mut decoded = Vec::new();

            reader.copy_body(&mut decoded, body.len() as i64).unwrap();

            assert_eq!(decoded, body, "buffer of {capacity}");
            assert!(reader.next().unwrap().is_none());
        }
    }
}
