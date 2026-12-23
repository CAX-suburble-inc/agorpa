#![cfg_attr(windows, allow(dead_code))] // the Linux-only parts (D-Bus caller checks, systemd) are unused on Windows
//! The service's operating-system layer. It reads only: it never signals or changes a process.

pub mod acting;
pub mod engine;
pub mod focus;
pub mod helper;
pub mod hooks;
pub mod manage;
pub mod platform;
pub mod pressure_report;
pub mod review;
pub mod service;
pub mod services;
pub mod store;
pub mod tabs;
pub mod trial;
pub mod winacl;
pub mod winhelper;
