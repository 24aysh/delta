//! Language servers: the programs behind completions, diagnostics and navigation.

pub mod client;
pub mod protocol;
pub mod servers;

pub use client::{Capabilities, Client, Event, Launch, Reply, Request};
pub use protocol::{
    Change, CodeAction, CompletionItem, Completions, Diagnostic, Encoding, Hover, Kind, Location,
    Position, Severity, Signature, Span, Symbol, TextEdit,
};
