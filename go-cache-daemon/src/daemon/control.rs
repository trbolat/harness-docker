//! Answers the requests that are not about an entry or a session.

use super::Daemon;
use crate::json::{self, Object};
use crate::wire::{Op, Request, Response};

impl Daemon {
    pub fn control(&self, request: &Request) -> Result<Response, String> {
        let result = match &request.op {
            Op::Stats => {
                let mut report = Object::new();
                self.write_stats(&mut report)?;
                report.finish()
            }
            Op::ForgetWorktree => {
                let result = self.store.forget_worktree(&request.root);
                self.record_worktree_drop(&request.root, &result);
                result.to_json()
            }
            Op::Shutdown => return Ok(Response::default()),
            other => return Err(format!("unknown operation {:?}", other.name())),
        };
        let result = json::parse(&result).map_err(|e| e.to_string())?;
        Ok(Response { result: Some(result), ..Default::default() })
    }
}
