//! Chapiton: an audiobook server and request manager in one small binary.

pub mod access;
pub mod accounts;
pub mod app;
pub mod backup;
pub mod body;
pub mod browse;
pub mod catalog;
pub mod config;
pub mod db;
pub mod error;
pub mod http;
pub mod import;
pub mod jobs;
pub mod listen;
pub mod metadata;
pub mod requests;
pub mod scan;
pub mod services;
pub mod settings;
pub mod text;
mod web;

pub use error::{Error, Result};
