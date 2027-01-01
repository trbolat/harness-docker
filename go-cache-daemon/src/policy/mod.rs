//! Whether an entry leaving RAM is written to disk or dropped.

mod admission;

pub use admission::{Admission, AdmissionInput};
