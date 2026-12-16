//! One line of "what Freefall is doing", written by the running client and
//! shown by the indicator (a separate process).

use std::time::Duration;

fn path() -> std::path::PathBuf {
    std::env::temp_dir().join("freefall-status.txt")
}

pub fn set(text: &str) {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let line: String = if line.chars().count() > 90 {
        line.chars().take(87).chain("...".chars()).collect()
    } else {
        line
    };
    if !line.is_empty() {
        let _ = std::fs::write(path(), line);
    }
}

/// The latest line, for a few seconds after it was written.
pub fn current() -> Option<String> {
    let file = path();
    let age = std::fs::metadata(&file).ok()?.modified().ok()?.elapsed().ok()?;
    if age > Duration::from_secs(12) {
        return None;
    }
    std::fs::read_to_string(file).ok().filter(|t| !t.is_empty())
}
