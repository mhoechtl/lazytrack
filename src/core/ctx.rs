//! Service context.

use super::config::Config;
use super::db::Db;
use super::time::Clock;

/// Everything a service needs. Built once in `main.rs`.
pub struct Ctx {
    pub db: Db,
    pub clock: Box<dyn Clock>,
    pub config: Config,
}
