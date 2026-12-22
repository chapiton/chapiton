//! Chapiton: an audiobook server and request manager in one small binary.

pub mod catalog;
pub mod config;
pub mod db;
pub mod error;
pub mod http;
mod web;

pub use error::{Error, Result};
