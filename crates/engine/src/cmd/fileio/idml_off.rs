//! IDML import in a wasm build of the engine without its `idml` feature (an engine-only browser
//! build without default features): the format is listed and refused. craft-idml reads the ZIP
//! container through craft-zip, which picks getrandom's browser source on wasm, and that choice
//! belongs to the apps (see the feature in Cargo.toml). Native builds always read IDML.

use vectorcraft_doc::Document;

use super::load::err;
use crate::Result;

/// The IDML package mimetype, the first stored entry of every package.
pub(super) const MIMETYPE: &str = "application/vnd.adobe.indesign-idml-package"; // brand-ok: shared MIME type

/// Is `bytes` an IDML package (a ZIP whose first entry is `mimetype` holding [`MIMETYPE`])? Kept
/// here so such a file is still recognised and refused by name rather than as an unknown file.
pub(super) fn is_idml(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        && bytes.get(30..38) == Some(b"mimetype".as_slice())
        && bytes.get(38..bytes.len().min(38 + 512)).is_some_and(|head| head.windows(MIMETYPE.len()).any(|w| w == MIMETYPE.as_bytes()))
}

pub(super) fn import(_bytes: &[u8]) -> Result<(Document, Vec<String>)> {
    Err(err("IDML import is not in this build (the engine's `idml` feature is off)"))
}

pub(super) fn overflow_note(_doc: &Document) -> Option<String> {
    None
}
