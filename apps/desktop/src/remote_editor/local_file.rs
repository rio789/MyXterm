//! Translate shared local document errors into the desktop editor's status model.

use jettyterm_editor_ui::local_file;
use jettyterm_files::EditorError;
use std::path::Path;

pub(super) use local_file::{LocalError, LocalRevision, save_in_place};

pub(super) fn editor_error(error: LocalError) -> EditorError {
    match error {
        LocalError::Busy => EditorError::Busy,
        LocalError::Conflict => EditorError::Conflict,
        LocalError::Remote(message) => EditorError::Remote(message),
        LocalError::TooLarge => EditorError::TooLarge,
        LocalError::UnsafePath => EditorError::UnsafePath,
        LocalError::Unsupported | LocalError::InPlaceRequired => EditorError::Unsupported,
        LocalError::Verification => EditorError::Verification,
    }
}

pub(super) fn read(path: &Path) -> Result<(Vec<u8>, LocalRevision), EditorError> {
    local_file::read(path).map_err(editor_error)
}

pub(super) fn save(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, EditorError> {
    local_file::save(path, bytes, expected).map_err(editor_error)
}
