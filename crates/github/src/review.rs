//! An AI code review of a pull request: the prompt built from the diff, the findings read back
//! from the model's answer, and the check that each finding points at a line of the diff, the
//! only lines GitHub accepts a review comment on.

use serde::Deserialize;

use crate::diff::{DiffLine, LineKind};
use crate::links::PrRef;

/// The diff sent to the model stops here; the rest of the files are named but not shown.
const MAX_PROMPT_CHARS: usize = 300_000;
pub const MAX_FINDINGS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    pub path: String,
    pub line: u32,
    /// `RIGHT` for the new file (added and unchanged lines), `LEFT` for removed lines.
    #[serde(default = "right")]
    pub side: String,
    pub severity: Severity,
    pub title: String,
    #[serde(default)]
    pub body: String,
}

fn right() -> String {
    "RIGHT".to_owned()
}

impl Finding {
    /// The comment GitHub shows on the line.
    pub fn comment_body(&self) -> String {
        let severity = match self.severity {
            Severity::High => "High",
            Severity::Medium => "Medium",
            Severity::Low => "Low",
        };
        if self.body.trim().is_empty() {
            format!("**{severity}:** {}", self.title.trim())
        } else {
            format!(
                "**{severity}:** {}\n\n{}",
                self.title.trim(),
                self.body.trim()
            )
        }
    }
}

/// The review prompt. Each diff line carries the number and side a finding must quote, so the
/// model cannot point at a line the diff does not have.
pub fn review_prompt(
    pr: &PrRef,
    title: &str,
    description: &str,
    files: &[(String, Vec<DiffLine>)],
) -> String {
    let mut prompt = format!(
        "You are reviewing GitHub pull request {pr}: \"{title}\".\n\
Find real problems a careful reviewer would raise: bugs, wrong logic, security issues, data \
leaks (including personal or health data), missing error handling, races, and clear \
performance problems. Skip style nits and anything you are not reasonably sure about.\n\n\
Answer with ONLY a JSON array, no prose and no code fence. Each item:\n\
{{\"path\": \"file path as given\", \"line\": number, \"side\": \"RIGHT\" or \"LEFT\", \
\"severity\": \"high\" | \"medium\" | \"low\", \"title\": \"one sentence\", \
\"body\": \"why it is wrong and how to fix it, at most 4 sentences\"}}\n\
Use the line number and side printed before each diff line (R = new file, L = removed line). \
At most {MAX_FINDINGS} items, most severe first. An empty array [] when nothing is wrong.\n\n\
Description of the pull request:\n{}\n\n",
        description.trim()
    );
    let mut skipped: Vec<&str> = Vec::new();
    for (path, lines) in files {
        let mut block = format!("=== {path}\n");
        for line in lines {
            let tag = match (line.kind, line.old, line.new) {
                (LineKind::Hunk, _, _) => format!("     {}", line.text),
                (LineKind::Removed, Some(old), _) => format!("L{old} - {}", line.text),
                (LineKind::Added, _, Some(new)) => format!("R{new} + {}", line.text),
                (_, _, Some(new)) => format!("R{new}   {}", line.text),
                _ => continue,
            };
            block.push_str(&tag);
            block.push('\n');
        }
        if prompt.len() + block.len() > MAX_PROMPT_CHARS {
            skipped.push(path);
            continue;
        }
        prompt.push_str(&block);
    }
    if !skipped.is_empty() {
        prompt.push_str(&format!(
            "\n(Not shown, too large: {}.)\n",
            skipped.join(", ")
        ));
    }
    prompt
}

/// The findings in the model's answer: the JSON array in it, wherever it starts.
pub fn parse_findings(answer: &str) -> Option<Vec<Finding>> {
    let start = answer.find('[')?;
    let end = answer.rfind(']')?;
    let mut findings: Vec<Finding> = serde_json::from_str(answer.get(start..=end)?).ok()?;
    findings.sort_by_key(|finding| finding.severity);
    findings.truncate(MAX_FINDINGS);
    Some(findings)
}

/// Splits findings into those on a line of the diff, which become line comments, and the
/// rest, which go into the review's summary.
pub fn place_findings(
    findings: Vec<Finding>,
    files: &[(String, Vec<DiffLine>)],
) -> (Vec<Finding>, Vec<Finding>) {
    findings.into_iter().partition(|finding| {
        files.iter().any(|(path, lines)| {
            *path == finding.path
                && lines
                    .iter()
                    .filter_map(DiffLine::anchor)
                    .any(|(side, line)| side == finding.side && line == finding.line)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse_patch;
    use crate::links::pr_ref;

    fn files() -> Vec<(String, Vec<DiffLine>)> {
        vec![(
            "src/main.rs".to_owned(),
            parse_patch("@@ -1,2 +1,2 @@\n keep\n-old\n+new"),
        )]
    }

    #[test]
    fn the_prompt_numbers_every_line_with_its_side() {
        let pr = pr_ref("https://github.com/example/app/pull/7").unwrap();
        let prompt = review_prompt(&pr, "Example", "Does things", &files());
        assert!(prompt.contains("example/app#7"));
        assert!(prompt.contains("=== src/main.rs"));
        assert!(prompt.contains("R1   keep"));
        assert!(prompt.contains("L2 - old"));
        assert!(prompt.contains("R2 + new"));
    }

    #[test]
    fn findings_are_read_from_the_json_in_the_answer() {
        let answer = r#"Here you go:
[{"path": "src/main.rs", "line": 2, "side": "RIGHT", "severity": "low", "title": "Minor"},
 {"path": "src/main.rs", "line": 2, "severity": "high", "title": "Breaks", "body": "Because."}]"#;
        let findings = parse_findings(answer).unwrap();
        assert_eq!(findings[0].severity, Severity::High);
        assert_eq!(findings[0].side, "RIGHT");
        assert_eq!(findings[0].comment_body(), "**High:** Breaks\n\nBecause.");
        assert_eq!(parse_findings("no review"), None);
        assert_eq!(parse_findings("[]"), Some(Vec::new()));
    }

    #[test]
    fn only_findings_on_a_diff_line_become_line_comments() {
        let finding = |path: &str, side: &str, line: u32| Finding {
            path: path.to_owned(),
            line,
            side: side.to_owned(),
            severity: Severity::Medium,
            title: "x".to_owned(),
            body: String::new(),
        };
        let (placed, general) = place_findings(
            vec![
                finding("src/main.rs", "RIGHT", 2),
                finding("src/main.rs", "LEFT", 2),
                finding("src/main.rs", "RIGHT", 40),
                finding("src/other.rs", "RIGHT", 1),
            ],
            &files(),
        );
        assert_eq!(placed.len(), 2);
        assert_eq!(general.len(), 2);
    }
}
