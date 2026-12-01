//! openpres-dev: the work behind the OpenPres bots (pull requests, merges, releases and an
//! overview of the five repositories). It also runs on its own in a terminal; the bots only
//! call it and show what it answers (docs/TELEGRAM.md).
//!
//! The library half holds what the bots share with it: the repositories, the JSON it prints
//! with `--json`, and where settings and secrets live.

pub mod github;
pub mod model;
pub mod ops;
pub mod repos;
pub mod setup;
pub mod text;
