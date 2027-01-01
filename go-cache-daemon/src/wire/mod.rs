//! The protocol between the daemon and its clients: one JSON object per line
//! over a unix socket.

mod conn;
mod messages;

pub use conn::{CallError, Conn, Reply};
pub use messages::{ClientReport, Hello, Op, Request, Response};
