//! AGORPA's read-only MCP server: lets an AI assistant the user runs ask what AGORPA sees.
//! It only reads. It can answer four questions (status, top memory users, recent activity,
//! rules) and it cannot change anything. What it never says: a window title, a web address,
//! a website's name, a file name. Websites show as "a browser tab" and only counted in rules.
//!
//! The protocol is MCP over standard input and output, one JSON message per line.

pub mod bus;
pub mod protocol;
