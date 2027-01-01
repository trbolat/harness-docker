//! A two-tier GOCACHEPROG cache: a daemon that holds it and a thin client the go command starts.

pub mod base64;
pub mod bytesize;
pub mod cli;
pub mod client;
pub mod daemon;
pub mod duration;
pub mod files;
pub mod journal;
pub mod json;
pub mod metrics;
pub mod os;
pub mod policy;
pub mod store;
pub mod timestamp;
pub mod wire;
