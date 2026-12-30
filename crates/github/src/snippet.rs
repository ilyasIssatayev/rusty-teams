//! Selected diff lines as text for the clipboard, ready to paste into a Teams chat.

use crate::diff::{DiffLine, LineKind};
use crate::links::PrRef;

/// A header with the file, lines and pull request, then the lines in a fenced block with
/// their `+`/`-` markers, so a pasted snippet still reads as a change.
pub fn snippet(pr: &PrRef, path: &str, lines: &[DiffLine]) -> String {
    let numbers: Vec<u32> = lines
        .iter()
        .filter_map(|line| line.new.or(line.old))
        .collect();
    let range = match (numbers.first(), numbers.last()) {
        (Some(first), Some(last)) if first != last => format!(" lines {first}–{last}"),
        (Some(first), _) => format!(" line {first}"),
        _ => String::new(),
    };
    let body: Vec<String> = lines
        .iter()
        .filter(|line| line.kind != LineKind::Hunk)
        .map(|line| {
            let marker = match line.kind {
                LineKind::Added => '+',
                LineKind::Removed => '-',
                _ => ' ',
            };
            format!("{marker}{}", line.text)
        })
        .collect();
    format!(
        "{path}{range} ({pr}, {})\n```\n{}\n```",
        pr.url(),
        body.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::parse_patch;
    use crate::links::pr_ref;

    #[test]
    fn a_snippet_names_the_file_lines_and_pull_request() {
        let pr = pr_ref("https://github.com/example/app/pull/7").unwrap();
        let lines = parse_patch("@@ -1,2 +1,2 @@\n keep\n-old\n+new");
        let text = snippet(&pr, "src/main.rs", &lines[1..]);
        assert_eq!(
            text,
            "src/main.rs lines 1–2 (example/app#7, https://github.com/example/app/pull/7)\n```\n keep\n-old\n+new\n```"
        );
        assert!(snippet(&pr, "a.rs", &lines[3..]).starts_with("a.rs line 2 "));
    }
}
