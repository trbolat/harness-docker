//! Answers the requests that are not about an entry or a session.

use super::Daemon;
use crate::json::{self, Object};
use crate::wire::{Op, Request, Response};

impl Daemon {
    pub fn control(&self, request: &Request) -> Result<Response, String> {
        let answer = match &request.op {
            Op::Stats => {
                let mut report = Object::new();
                self.write_stats(&mut report)?;
                report.finish()
            }
            Op::ForgetWorktree => {
                let worktree_drop = self.store.forget_worktree(&request.root).map_err(|error| error.to_string())?;
                self.record_worktree_drop(&request.root, &worktree_drop);
                worktree_drop.to_json()
            }
            other => return Err(format!("unknown operation {:?}", other.name())),
        };
        let answer = json::parse(&answer).map_err(|e| e.to_string())?;
        Ok(Response { result: Some(answer), ..Default::default() })
    }
}
