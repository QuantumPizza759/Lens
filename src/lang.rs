//! English is the key; translations live in lang\<name>.ini next to the exe.
use std::path::PathBuf;
use std::sync::RwLock;

static WORDS: RwLock<Vec<(String, String)>> = RwLock::new(Vec::new());

fn dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("lang")))
        .unwrap_or_else(|| "lang".into())
}

pub fn available() -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir()) else { return Vec::new() };
    entries.flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "ini"))
        .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
        .collect()
}

pub fn set(name: &str) {
    let text = std::fs::read_to_string(dir().join(format!("{name}.ini"))).unwrap_or_default();
    *WORDS.write().unwrap() = text.trim_start_matches('\u{feff}').lines()
        .filter(|l| !l.starts_with([';', '#', '[']))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
}

pub fn t(key: &str) -> String {
    WORDS.read().unwrap().iter().find(|(k, _)| k == key)
        .map_or_else(|| key.to_string(), |(_, v)| v.clone())
}
