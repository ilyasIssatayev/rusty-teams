//! A file's unified diff (`patch` in GitHub's answer) as numbered lines.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// `@@ -a,b +c,d @@` and what follows it.
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// The line number before the change, for context and removed lines.
    pub old: Option<u32>,
    /// The line number after the change, for context and added lines.
    pub new: Option<u32>,
    pub text: String,
}

impl DiffLine {
    /// The side and line a review comment anchors to: the new file, or the old one for a
    /// removed line.
    pub fn anchor(&self) -> Option<(&'static str, u32)> {
        match self.kind {
            LineKind::Removed => self.old.map(|line| ("LEFT", line)),
            LineKind::Added | LineKind::Context => self.new.map(|line| ("RIGHT", line)),
            LineKind::Hunk => None,
        }
    }
}

pub fn parse_patch(patch: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    let (mut old, mut new) = (0u32, 0u32);
    for raw in patch.lines() {
        if let Some(header) = raw.strip_prefix("@@") {
            if let Some((old_start, new_start)) = hunk_starts(header) {
                old = old_start;
                new = new_start;
            }
            lines.push(DiffLine {
                kind: LineKind::Hunk,
                old: None,
                new: None,
                text: raw.to_owned(),
            });
            continue;
        }
        let (kind, text) = match raw.chars().next() {
            Some('+') => (LineKind::Added, &raw[1..]),
            Some('-') => (LineKind::Removed, &raw[1..]),
            Some(' ') => (LineKind::Context, &raw[1..]),
            // "\ No newline at end of file"
            Some('\\') => continue,
            _ => (LineKind::Context, raw),
        };
        let line = match kind {
            LineKind::Added => {
                new += 1;
                DiffLine {
                    kind,
                    old: None,
                    new: Some(new - 1),
                    text: text.to_owned(),
                }
            }
            LineKind::Removed => {
                old += 1;
                DiffLine {
                    kind,
                    old: Some(old - 1),
                    new: None,
                    text: text.to_owned(),
                }
            }
            _ => {
                old += 1;
                new += 1;
                DiffLine {
                    kind,
                    old: Some(old - 1),
                    new: Some(new - 1),
                    text: text.to_owned(),
                }
            }
        };
        lines.push(line);
    }
    lines
}

/// The start lines of `-a,b +c,d @@ …`.
fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let mut parts = header.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let start = |range: &str| range.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "@@ -10,4 +10,5 @@ fn main() {\n let a = 1;\n-let b = 2;\n+let b = 3;\n+let c = 4;\n let d = 5;\n\\ No newline at end of file";

    #[test]
    fn lines_get_their_old_and_new_numbers() {
        let lines = parse_patch(PATCH);
        let numbers: Vec<_> = lines
            .iter()
            .map(|line| (line.kind, line.old, line.new))
            .collect();
        assert_eq!(
            numbers,
            [
                (LineKind::Hunk, None, None),
                (LineKind::Context, Some(10), Some(10)),
                (LineKind::Removed, Some(11), None),
                (LineKind::Added, None, Some(11)),
                (LineKind::Added, None, Some(12)),
                (LineKind::Context, Some(12), Some(13)),
            ]
        );
        assert_eq!(lines[3].text, "let b = 3;");
    }

    #[test]
    fn comments_anchor_to_the_side_the_line_is_on() {
        let lines = parse_patch(PATCH);
        assert_eq!(lines[0].anchor(), None);
        assert_eq!(lines[2].anchor(), Some(("LEFT", 11)));
        assert_eq!(lines[3].anchor(), Some(("RIGHT", 11)));
        assert_eq!(lines[5].anchor(), Some(("RIGHT", 13)));
    }
}
