//! Pull request links as people paste them into chats.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrRef {
    pub fn url(&self) -> String {
        format!(
            "https://github.com/{}/{}/pull/{}",
            self.owner, self.repo, self.number
        )
    }

    /// `owner/repo` for request paths. Both parts passed [`pr_ref`]'s check.
    pub(crate) fn path(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

impl fmt::Display for PrRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// `https://github.com/<owner>/<repo>/pull/<number>`, with or without a tail such as
/// `/files` or `#discussion_r1`. Anything else, another host included, is `None`.
pub fn pr_ref(url: &str) -> Option<PrRef> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    if parsed.scheme() != "https" || (host != "github.com" && host != "www.github.com") {
        return None;
    }
    let mut parts = parsed.path_segments()?;
    let owner = parts.next().filter(|part| plain(part))?;
    let repo = parts.next().filter(|part| plain(part))?;
    if parts.next() != Some("pull") {
        return None;
    }
    let number = parts
        .next()?
        .parse::<u64>()
        .ok()
        .filter(|number| *number > 0)?;
    Some(PrRef {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        number,
    })
}

fn plain(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_request_links_are_read() {
        let pr = pr_ref("https://github.com/example/app/pull/42").unwrap();
        assert_eq!(pr.to_string(), "example/app#42");
        assert_eq!(pr.url(), "https://github.com/example/app/pull/42");
        assert_eq!(
            pr_ref("https://github.com/example/app/pull/42/files#diff-1"),
            Some(pr.clone())
        );
        assert_eq!(
            pr_ref(" https://www.github.com/example/app/pull/42 "),
            Some(pr)
        );
    }

    #[test]
    fn anything_else_is_not_a_pull_request() {
        assert_eq!(pr_ref("https://github.com/example/app/issues/42"), None);
        assert_eq!(pr_ref("https://github.com/example/app/pull/abc"), None);
        assert_eq!(pr_ref("https://github.com/example/app/pull/0"), None);
        assert_eq!(pr_ref("http://github.com/example/app/pull/42"), None);
        assert_eq!(
            pr_ref("https://github.com.evil.com/example/app/pull/42"),
            None
        );
        assert_eq!(pr_ref("https://gitlab.com/example/app/pull/42"), None);
        assert_eq!(pr_ref("https://github.com/../app/pull/42"), None);
        assert_eq!(pr_ref("https://github.com/ex%2Fample/app/pull/42"), None);
    }
}
