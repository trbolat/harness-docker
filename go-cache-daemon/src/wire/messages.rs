use crate::json::{self, Error, Object, Value};
use crate::metrics::Histogram;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Op {
    Hello,
    Get,
    Put,
    Close,
    Stats,
    ForgetWorktree,
    Shutdown,
    /// A request that has not been given its operation yet.
    #[default]
    Unset,
    /// What a peer sent that none of the others is.
    Unknown(String),
}

const OPS: [(Op, &str); 7] = [
    (Op::Hello, "hello"),
    (Op::Get, "get"),
    (Op::Put, "put"),
    (Op::Close, "close"),
    (Op::Stats, "stats"),
    (Op::ForgetWorktree, "forget-worktree"),
    (Op::Shutdown, "shutdown"),
];

impl Op {
    pub fn name(&self) -> &str {
        match self {
            Op::Unknown(name) => name,
            known => OPS.iter().find(|(op, _)| op == known).map_or("", |(_, name)| name),
        }
    }

    fn parse(name: String) -> Op {
        OPS.iter().find(|(_, known)| *known == name).map_or(Op::Unknown(name), |(op, _)| op.clone())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hello {
    pub pid: i64,
    pub cwd: String,
    pub worktree: String,
    pub session: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClientReport {
    pub rtt_get: Histogram,
    pub rtt_put: Histogram,
    pub cpu_seconds: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub id: i64,
    pub op: Op,
    pub hello: Option<Hello>,
    pub action_id: Vec<u8>,
    pub output_id: Vec<u8>,
    pub size: i64,
    pub tmp_path: String,
    pub report: Option<ClientReport>,
    pub root: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Response {
    pub id: i64,
    pub err: String,
    pub tmp_dir: String,
    pub miss: bool,
    pub output_id: Vec<u8>,
    pub size: i64,
    /// RFC 3339, empty when there is none. The client only passes it on.
    pub time: String,
    pub disk_path: String,
    pub result: Option<Value>,
}

impl Request {
    pub fn encode(&self) -> String {
        let mut object = Object::new();
        object.int("ID", self.id);
        object.string("Op", self.op.name());
        if let Some(hello) = &self.hello {
            object.raw("Hello", &hello.encode());
        }
        if !self.action_id.is_empty() {
            object.bytes("ActionID", &self.action_id);
        }
        if !self.output_id.is_empty() {
            object.bytes("OutputID", &self.output_id);
        }
        if self.size != 0 {
            object.int("Size", self.size);
        }
        if !self.tmp_path.is_empty() {
            object.string("TmpPath", &self.tmp_path);
        }
        if let Some(report) = &self.report {
            object.raw("Report", &report.encode());
        }
        if !self.root.is_empty() {
            object.string("Root", &self.root);
        }
        object.line()
    }

    pub fn decode(line: &str) -> Result<Request, Error> {
        let value = json::parse(line)?;
        Ok(Request {
            id: value.int("ID")?,
            op: Op::parse(value.string("Op")?),
            hello: value.field("Hello").map(Hello::decode).transpose()?,
            action_id: value.bytes("ActionID")?,
            output_id: value.bytes("OutputID")?,
            size: value.int("Size")?,
            tmp_path: value.string("TmpPath")?,
            report: value.field("Report").map(ClientReport::decode).transpose()?,
            root: value.string("Root")?,
        })
    }
}

impl Response {
    pub fn encode(&self) -> String {
        let mut object = Object::new();
        object.int("ID", self.id);
        if !self.err.is_empty() {
            object.string("Err", &self.err);
        }
        if !self.tmp_dir.is_empty() {
            object.string("TmpDir", &self.tmp_dir);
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
        if let Some(result) = &self.result {
            let mut raw = String::new();
            result.write(&mut raw);
            object.raw("Result", &raw);
        }
        object.line()
    }

    pub fn decode(line: &str) -> Result<Response, Error> {
        let value = json::parse(line)?;
        Ok(Response {
            id: value.int("ID")?,
            err: value.string("Err")?,
            tmp_dir: value.string("TmpDir")?,
            miss: value.boolean("Miss")?,
            output_id: value.bytes("OutputID")?,
            size: value.int("Size")?,
            time: value.string("Time")?,
            disk_path: value.string("DiskPath")?,
            result: value.field("Result").cloned(),
        })
    }
}

impl Hello {
    fn encode(&self) -> String {
        let mut object = Object::new();
        object.int("PID", self.pid);
        object.string("CWD", &self.cwd);
        object.string("Worktree", &self.worktree);
        object.string("Session", &self.session);
        object.finish()
    }

    fn decode(value: &Value) -> Result<Hello, Error> {
        Ok(Hello {
            pid: value.int("PID")?,
            cwd: value.string("CWD")?,
            worktree: value.string("Worktree")?,
            session: value.string("Session")?,
        })
    }
}

impl ClientReport {
    fn encode(&self) -> String {
        let mut object = Object::new();
        object.raw("RTTGet", &self.rtt_get.to_json());
        object.raw("RTTPut", &self.rtt_put.to_json());
        object.float("CPUSeconds", self.cpu_seconds);
        object.finish()
    }

    fn decode(value: &Value) -> Result<ClientReport, Error> {
        let histogram = |key| value.field(key).map(Histogram::from_value).transpose().map(Option::unwrap_or_default);
        Ok(ClientReport {
            rtt_get: histogram("RTTGet")?,
            rtt_put: histogram("RTTPut")?,
            cpu_seconds: value.float("CPUSeconds")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The bytes 250, 31, 68, ... the expected base64 was made from.
    fn id() -> Vec<u8> {
        (0..32u32).map(|i| (i * 37 + 250) as u8).collect()
    }

    const ID: &str = "+h9EaY6z2P0iR2yRttsAJUpvlLneAyhNcpe84QYrUHU=";

    // Every line below was printed by Go's encoding/json.
    fn wire_requests() -> Vec<(String, Request)> {
        let mut rtt_get = Histogram::default();
        for latency in [Duration::from_micros(50), Duration::from_micros(51), Duration::from_secs(1)] {
            rtt_get.observe(latency);
        }
        let mut rtt_put = Histogram::default();
        rtt_put.observe(Duration::from_millis(3));
        let histogram = |counts: [i64; 12]| {
            let labels =
                ["50us", "100us", "250us", "500us", "1ms", "2.5ms", "5ms", "10ms", "25ms", "50ms", "100ms", "+inf"];
            let buckets: Vec<String> =
                labels.iter().zip(counts).map(|(le, n)| format!(r#"{{"le":"{le}","n":{n}}}"#)).collect();
            format!("[{}]", buckets.join(","))
        };
        let hello = Hello {
            pid: 42,
            cwd: "/w/<a&b>\"\\\t\n\u{1}é\u{2028}".into(),
            worktree: "/w".into(),
            session: String::new(),
        };
        vec![
            (
                r#"{"ID":1,"Op":"hello","Hello":{"PID":42,"CWD":"/w/\u003ca\u0026b\u003e\"\\\t\n\u0001é\u2028","Worktree":"/w","Session":""}}"#.into(),
                Request { id: 1, op: Op::Hello, hello: Some(hello), ..Default::default() },
            ),
            (
                format!(r#"{{"ID":2,"Op":"get","ActionID":"{ID}"}}"#),
                Request { id: 2, op: Op::Get, action_id: id(), ..Default::default() },
            ),
            (
                format!(r#"{{"ID":3,"Op":"put","ActionID":"{ID}","OutputID":"{ID}","Size":5,"TmpPath":"/ram/tmp/42-1"}}"#),
                Request {
                    id: 3,
                    op: Op::Put,
                    action_id: id(),
                    output_id: id(),
                    size: 5,
                    tmp_path: "/ram/tmp/42-1".into(),
                    ..Default::default()
                },
            ),
            (
                format!(
                    r#"{{"ID":4,"Op":"close","Report":{{"RTTGet":{},"RTTPut":{},"CPUSeconds":0.012345}}}}"#,
                    histogram([1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
                    histogram([0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0]),
                ),
                Request {
                    id: 4,
                    op: Op::Close,
                    report: Some(ClientReport { rtt_get, rtt_put, cpu_seconds: 0.012345 }),
                    ..Default::default()
                },
            ),
            (
                r#"{"ID":1,"Op":"forget-worktree","Root":"/gone"}"#.into(),
                Request { id: 1, op: Op::ForgetWorktree, root: "/gone".into(), ..Default::default() },
            ),
        ]
    }

    #[test]
    fn requests_keep_their_wire_format_both_ways() {
        for (line, request) in wire_requests() {
            assert_eq!(request.encode(), format!("{line}\n"));
            assert_eq!(Request::decode(&line).unwrap(), request);
        }
    }

    #[test]
    fn responses_keep_their_wire_format_both_ways() {
        let result = json::parse(r#"{"dropped":1,"x":[1.5,"a",null,true]}"#).unwrap();
        for (line, response) in [
            (
                r#"{"ID":1,"TmpDir":"/ram/tmp"}"#.to_owned(),
                Response { id: 1, tmp_dir: "/ram/tmp".into(), ..Default::default() },
            ),
            (
                format!(
                    r#"{{"ID":2,"OutputID":"{ID}","Size":7,"Time":"2027-01-01T01:03:52.123456Z","DiskPath":"/ram/o/x"}}"#
                ),
                Response {
                    id: 2,
                    output_id: id(),
                    size: 7,
                    time: crate::timestamp::rfc3339_nano(1_798_765_432_123_456_000),
                    disk_path: "/ram/o/x".into(),
                    ..Default::default()
                },
            ),
            (r#"{"ID":2,"Miss":true}"#.into(), Response { id: 2, miss: true, ..Default::default() }),
            (
                r#"{"ID":2,"Err":"action ID of 3 bytes"}"#.into(),
                Response { id: 2, err: "action ID of 3 bytes".into(), ..Default::default() },
            ),
            (
                r#"{"ID":5,"Result":{"dropped":1,"x":[1.5,"a",null,true]}}"#.into(),
                Response { id: 5, result: Some(result), ..Default::default() },
            ),
        ] {
            assert_eq!(response.encode(), format!("{line}\n"));
            assert_eq!(Response::decode(&line).unwrap(), response);
        }
    }
}
