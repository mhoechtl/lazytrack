//! `lazytrack watch`: the Hyprland sensor. Writes through `crate::sensorlog` only and
//! never opens the database (`tests/boundaries.rs`).

pub mod clock;
pub mod focus;
pub mod hypr;
