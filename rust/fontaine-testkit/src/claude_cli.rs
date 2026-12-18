//! The profile directory the Claude CLI double reads its scenario from and logs to.

use std::path::{Path, PathBuf};

use serde_json::Value;

pub struct Profile {
    pub dir: PathBuf,
}

impl Profile {
    pub fn new(dir: PathBuf) -> Profile {
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("cannot create {}: {e}", dir.display()));
        Profile { dir }
    }

    pub fn scenario(&self, scenario: &Value) {
        crate::fs::write(&self.dir.join("double.json"), scenario.to_string());
    }

    /// The double's log entries. A double still alive (a silent run is killed asynchronously)
    /// may be mid-append; an entry without its newline is not complete yet.
    pub fn log(&self) -> Vec<Value> {
        let text = std::fs::read_to_string(self.dir.join("log.jsonl")).unwrap_or_default();
        parse_complete_lines(&text)
    }

    /// The model processes' invocations: those with a `--model` argument.
    pub fn model_runs(&self) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|e| e["kind"] == "invocation" && argv(e).contains(&"--model".to_string()))
            .collect()
    }
}

fn parse_complete_lines(text: &str) -> Vec<Value> {
    let complete = text.rfind('\n').map_or("", |end| &text[..end]);
    complete
        .lines()
        .map(|line| serde_json::from_str(line).expect("log line is JSON"))
        .collect()
}

pub fn toml_path(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

pub fn argv(entry: &Value) -> Vec<String> {
    entry["argv"]
        .as_array()
        .expect("argv is an array")
        .iter()
        .map(|a| a.as_str().expect("argv entries are strings").to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_drops_a_trailing_incomplete_line() {
        let dir = std::env::temp_dir().join(format!("testkit-profile-{}", std::process::id()));
        let p = Profile::new(dir.clone());
        std::fs::write(
            dir.join("log.jsonl"),
            "{\"kind\":\"invocation\",\"argv\":[\"--model\"]}\n{\"kind\":\"fra",
        )
        .unwrap();
        assert_eq!(p.log().len(), 1);
        assert_eq!(p.model_runs().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_complete_lines() {
        assert_eq!(parse_complete_lines("{\"a\":1}\n{\"b\":2}\n").len(), 2);
        assert!(parse_complete_lines("").is_empty());
    }

    #[test]
    fn scenario_writes_double_json() {
        let dir = std::env::temp_dir().join(format!("testkit-scn-{}", std::process::id()));
        let p = Profile::new(dir.clone());
        p.scenario(&serde_json::json!({"x": 1}));
        assert_eq!(
            std::fs::read_to_string(dir.join("double.json")).unwrap(),
            "{\"x\":1}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
