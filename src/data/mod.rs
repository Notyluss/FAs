pub mod shortcuts;
pub mod store;

use std::path::Path;

use serde::{de::DeserializeOwned, Serialize};

/// Reads a JSON file. An unreadable one is set aside, not overwritten by the next save.
fn load_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let data = std::fs::read(path).ok()?;
    serde_json::from_slice(&data).map_err(|_| std::fs::rename(path, path.with_extension("json.bad"))).ok()
}

/// Writes beside the target, then renames, so a crash can't leave half a file.
fn save_json(path: &Path, value: &impl Serialize) -> bool {
    let tmp = path.with_extension("json.tmp");
    serde_json::to_vec(value)
        .is_ok_and(|data| std::fs::write(&tmp, data).is_ok() && std::fs::rename(&tmp, path).is_ok())
}
