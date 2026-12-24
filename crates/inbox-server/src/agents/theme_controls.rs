//! The person's own themes, as controls: `list_themes` reads the themes folder beside the profile
//! (`inbox_core::themes::folder`) with the built-ins, and `install_theme` writes one file there. The
//! caller names a theme's id, never a path; the desktop reloads the folder by itself, and
//! `set_theme` picks one.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use inbox_core::settings::Theme;
use inbox_core::themes::{self, FILE_LIMIT, MAX_FILES, Raw, ThemeFile};
use serde_json::{Value, json};

use super::tools::{ok, refusal};

fn bad_name() -> String {
    format!("its name must be lowercase letters, digits and dashes, and not {}", themes::built_in_ids())
}

/// A user theme by its id: its file read and checked. The error is one line for the person.
pub(super) fn load(folder: &Path, id: &str) -> Result<ThemeFile, String> {
    if !themes::valid_id(id) {
        return Err(bad_name());
    }
    read_file(&folder.join(format!("{id}.json")))
}

fn read_file(path: &Path) -> Result<ThemeFile, String> {
    let size = std::fs::metadata(path).map_err(|_| "Aplos Mail couldn't read it.".to_owned())?.len();
    if size > FILE_LIMIT {
        return Err(format!("larger than {} KB.", FILE_LIMIT / 1024));
    }
    let text = std::fs::read_to_string(path).map_err(|_| "Aplos Mail couldn't read it as UTF-8 text.".to_owned())?;
    themes::read(&text, |s| serde_json::from_str::<Raw>(s).map_err(|e| e.to_string()))
}

/// The `.json` files in the folder, sorted by name; none when the folder is missing.
fn json_files(folder: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json"))
        .collect();
    names.sort();
    names
}

/// The built-ins, then the folder's themes by id, and what's wrong with the files that aren't.
pub(super) fn list(folder: &Path, selected: Value) -> Value {
    let mut listed: Vec<Value> = Theme::ALL
        .into_iter()
        .map(|t| json!({"id": t.id(), "name": t.name(), "built_in": true, "accent": t.accent()}))
        .collect();
    let mut own = Vec::new();
    let mut problems = Vec::new();
    for (at, file) in json_files(folder).into_iter().enumerate() {
        if at >= MAX_FILES {
            problems.push(json!({"file": file, "why": format!("more than {MAX_FILES} theme files; this one wasn't read.")}));
            continue;
        }
        let id = file.trim_end_matches(".json");
        let read = if themes::valid_id(id) { read_file(&folder.join(&file)) } else { Err(bad_name()) };
        match read {
            Ok(theme) => own.push(json!({
                "id": id, "name": theme.name, "built_in": false, "extends": theme.extends.id(), "accent": theme.accent, "file": file
            })),
            Err(why) => problems.push(json!({"file": file, "why": why})),
        }
    }
    own.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    listed.extend(own);
    ok(json!({"selected": selected, "folder": folder.to_string_lossy(), "themes": listed, "problems": problems}))
}

/// Writes `<folder>/<id>.json` from `{"id","theme","replace"?}` once the theme checks out.
pub(super) fn install(folder: &Path, arguments: &Value) -> Value {
    let id = arguments["id"].as_str().unwrap_or_default();
    if Theme::from_id(id).is_some() {
        return refusal(format!("\"{id}\" is a built-in theme's id; pick another. Nothing was written."));
    }
    if !themes::valid_id(id) {
        return refusal("A theme's id is lowercase letters, digits and dashes, at most 48. Nothing was written.");
    }
    let theme = &arguments["theme"];
    let checked = match serde_json::from_value::<Raw>(theme.clone()).map_err(|e| e.to_string()).and_then(themes::check) {
        Ok(checked) => checked,
        Err(why) => return refusal(format!("The theme isn't valid: {why} Nothing was written.")),
    };
    let Ok(mut bytes) = serde_json::to_vec_pretty(theme) else { return refusal("Aplos Mail couldn't write the theme.") };
    bytes.push(b'\n');
    if bytes.len() as u64 > FILE_LIMIT {
        return refusal(format!("The theme is larger than {} KB. Nothing was written.", FILE_LIMIT / 1024));
    }
    let file = format!("{id}.json");
    let dest = folder.join(&file);
    let exists = std::fs::symlink_metadata(&dest).is_ok();
    if exists && arguments["replace"] != true {
        return refusal("A theme with that id is installed; set replace to true to replace it. Nothing was written.");
    }
    if !exists && json_files(folder).len() >= MAX_FILES {
        return refusal(format!("The themes folder already holds {MAX_FILES} themes; remove one first. Nothing was written."));
    }
    if save(folder, &dest, &bytes).is_err() {
        return refusal("Aplos Mail couldn't save the theme in its themes folder.");
    }
    ok(json!({"id": id, "name": checked.name, "file": file}))
}

/// A temp file in the folder, moved into place.
fn save(folder: &Path, dest: &Path, bytes: &[u8]) -> io::Result<()> {
    if !folder.is_dir() {
        inbox_platform::restrict_owner_dir(folder)?;
    }
    let tmp: PathBuf = dest.with_extension("json.tmp");
    let written = (|| {
        let mut out = std::fs::File::create(&tmp)?;
        out.write_all(bytes)?;
        out.sync_all()
    })();
    let done = written.and_then(|()| inbox_platform::atomic_replace(&tmp, dest));
    if done.is_err() {
        let _ignored = std::fs::remove_file(&tmp);
    }
    done
}
