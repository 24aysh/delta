//! Editor domain logic. Nothing in here depends on egui, so all of it is unit-testable.

pub mod backup;
pub mod buffer;
pub mod diff;
pub mod editing;
pub mod extension;
pub mod files;
pub mod find;
pub mod fuzzy;
pub mod git;
pub mod icon_theme;
pub mod lang;
pub mod platform;
pub mod prompt;
pub mod python;
pub mod registry;
pub mod runner;
pub mod settings;
pub mod shell;
pub mod snippet;
pub mod syntax;
pub mod words;
pub mod workspace_search;
pub mod wrap;
