//! Recent git activity per file.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

const COMMITS: &str = "-n200";

/// Activity in `0..=1` for files touched by recent commits. Weights depend on
/// commit order rather than the clock, so results are reproducible. Empty when
/// `root` is not in a git repository.
pub fn recency(root: &Path) -> HashMap<String, f64> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        // Never let repository config run a signature-checking program.
        .args([
            "--no-pager",
            "-c",
            "log.showSignature=false",
            "-c",
            "core.quotePath=false",
        ])
        .args([
            "log",
            COMMITS,
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
        ])
        .args(["--relative", "--format=%x01", "--", "."])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(output) = output else {
        return HashMap::new();
    };
    parse(&String::from_utf8_lossy(&output.stdout))
}

fn parse(log: &str) -> HashMap<String, f64> {
    let mut scores: HashMap<String, f64> = HashMap::new();
    for (age, commit) in log.split('\u{1}').skip(1).enumerate() {
        for path in commit.lines().filter(|l| !l.is_empty()) {
            *scores.entry(path.to_string()).or_default() += 1.0 / (1.0 + age as f64 / 10.0);
        }
    }
    let max = scores.values().copied().fold(0.0, f64::max);
    if max > 0.0 {
        scores.values_mut().for_each(|s| *s /= max);
    }
    scores
}

/// Cheap fingerprint of the checked-out commit, used to cache [`recency`]
/// without spawning git. `None` means "cannot tell, do not cache".
pub fn head_stamp(root: &Path) -> Option<String> {
    let git = root
        .ancestors()
        .map(|d| d.join(".git"))
        .find(|p| p.exists())?;
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let log = git.join("logs/HEAD").metadata().ok()?;
    let mtime = log
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(format!("{}:{}:{mtime}", head.trim(), log.len()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn newer_and_more_frequent_files_score_higher() {
        let s = super::parse("\u{1}\n\na.rs\nb.rs\n\u{1}\n\na.rs\nc.rs\n");
        assert_eq!(s["a.rs"], 1.0);
        assert!(s["b.rs"] > s["c.rs"]);
    }
}
