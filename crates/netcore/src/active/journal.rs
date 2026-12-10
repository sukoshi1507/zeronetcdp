//! A record of every active test: when, who, which tool and against what.

use chrono::Utc;
use std::io::Write;
use std::path::Path;

/// The signed-in user and the computer, as the environment names them. Either
/// part is empty when unknown. Taken from the environment, so it identifies
/// who ran the tool, not who may have changed the variables.
pub fn who() -> (String, String) {
    let var = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| std::env::var(n).ok().filter(|v| !v.is_empty()))
            .unwrap_or_default()
    };
    let user = var(&["USERNAME", "USER"]);
    let domain = var(&["USERDOMAIN"]);
    let user = if domain.is_empty() || user.is_empty() {
        user
    } else {
        format!("{domain}\\{user}")
    };
    (user, var(&["COMPUTERNAME", "HOSTNAME"]))
}

/// Appends one JSON line to `active.log` in `dir`.
pub fn record(dir: &Path, tool: &str, target: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let (user, host) = who();
    let line = serde_json::json!({
        "time": Utc::now().to_rfc3339(),
        "user": user,
        "host": host,
        "tool": tool,
        "target": target,
    });
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("active.log"))?;
    writeln!(file, "{line}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub time: String,
    /// Empty in entries written before the user was recorded.
    pub user: String,
    pub host: String,
    pub tool: String,
    pub target: String,
}

/// The newest `limit` entries, newest first. Lines that cannot be read are
/// skipped; a missing journal is empty.
pub fn read(dir: &Path, limit: usize) -> Vec<Entry> {
    let Ok(text) = std::fs::read_to_string(dir.join("active.log")) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .filter_map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            let field = |name: &str| v.get(name)?.as_str().map(str::to_owned);
            Some(Entry {
                time: field("time")?,
                user: field("user").unwrap_or_default(),
                host: field("host").unwrap_or_default(),
                tool: field("tool")?,
                target: field("target")?,
            })
        })
        .take(limit)
        .collect()
}
