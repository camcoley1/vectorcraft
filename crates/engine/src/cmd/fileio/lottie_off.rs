//! Lottie export in a build of the engine without its `lottie` feature (a library build without
//! default features): the format is listed and refused, and `document.exportLottie` is not
//! registered. craft-lottie's ZIP support picks getrandom's browser source on wasm, which is the
//! apps' choice (see the feature in Cargo.toml).

use serde_json::Value;
use vectorcraft_doc::Document;

use super::super::{CommandSpec, Result, bad};
use super::{Encoded, FormatOption};

pub fn specs() -> Vec<CommandSpec> {
    Vec::new()
}

/// The Lottie options `document.formats` lists.
pub(super) const OPTIONS: &[FormatOption] = &[super::ARTBOARD, super::ARTBOARDS, super::RANGE];

/// No losses: nothing is written.
pub fn losses_of(_warnings: &[String]) -> Value {
    Value::Array(Vec::new())
}

pub(super) fn encode(_doc: &Document, _p: &Value) -> Result<Encoded> {
    Err(bad("document.export", "Lottie export is not in this build (the engine's `lottie` feature is off)"))
}
