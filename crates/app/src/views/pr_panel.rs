//! The pull request panel beside a chat: the GitHub pull requests linked in the chat, and one
//! of them with its overview, comments and diff. Approve, comment, reply and comment on
//! selected lines go to GitHub; selected lines can also be copied as a snippet to paste into
//! Teams. GitHub is read with the GitHub CLI's token (`gh`), held in memory only.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use github::{
    Comment, DiffLine, FileChange, Finding, GitHub, LineKind, PrRef, PullRequest, PullState,
    Review, ReviewComment, ReviewState, Severity,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::widgets::icon;
use crate::i18n::{tr, tr_with};
use crate::theme;

/// Whether chats offer the pull request panel.
pub const GITHUB_ENABLED: bool = cfg!(feature = "github");
pub const PR_PANEL_WIDTH: f32 = 460.;
/// Picks the `gh` account; without it the account `gh` has active is used.
const USER_ENV: &str = "TEAMS_GITHUB_USER";
/// The list loads the titles of this many pull requests, newest first.
const MAX_LISTED: usize = 30;
/// List titles read at the same time.
const SUMMARY_PARALLEL: usize = 8;
/// How long a read title and state is reused.
const SUMMARY_TTL: Duration = Duration::from_secs(120);
const LINE_HEIGHT: f32 = 20.;
const NUMBER_WIDTH: f32 = 38.;
const PADDING: f32 = 14.;
/// A review that takes longer is stopped.
const REVIEW_TIMEOUT: Duration = Duration::from_secs(8 * 60);
/// Tools the reviewing Claude Code may not use: it reads the diff it is given and nothing else.
const REVIEW_DENIED_TOOLS: &str = "Bash Edit Write NotebookEdit WebFetch WebSearch Task";

/// A pull request link in the chat, with the message it came in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedPr {
    pub pr: PrRef,
    pub message_id: String,
    pub author: String,
    pub created_at: DateTime<Utc>,
}

pub enum PrPanelEvent {
    Close,
    /// Show the chat message the pull request was shared in.
    Jump(String),
}

impl EventEmitter<PrPanelEvent> for PrPanel {}

enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Comments,
    Files,
    Review,
}

/// The AI code review of the open pull request.
enum AiReview {
    Idle,
    /// Claude Code is running; aborting the task stops the process.
    Running(tokio::task::AbortHandle),
    Ready {
        /// On a line of the diff: these become line comments.
        placed: Vec<Finding>,
        /// Not on a line of the diff: these go into the review's summary.
        general: Vec<Finding>,
        post: Post,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Post {
    Idle,
    Confirm,
    Sending,
    Done,
    Failed(String),
}

/// A row of the Files tab: a file header, a diff line, or a note for a file without a diff.
#[derive(Debug, Clone)]
enum Flat {
    File { change: FileChange },
    Line { file: usize, line: DiffLine },
    NoDiff,
}

struct PrData {
    pull: PullRequest,
    rows: Vec<Flat>,
    /// The path of each file, by the `file` index in [`Flat::Line`].
    paths: Vec<String>,
    comments: Vec<Comment>,
    review_comments: Vec<ReviewComment>,
    reviews: Vec<Review>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Approve {
    Idle,
    Confirm,
    Sending,
    Done,
    Failed(String),
}

struct Opened {
    shared: SharedPr,
    data: Load<PrData>,
    tab: Tab,
    /// The selected rows of the Files tab: where the selection started and where it ends.
    selection: Option<(usize, usize)>,
    approve: Approve,
    review: AiReview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Compose {
    Conversation,
    Reply {
        comment_id: u64,
        to: String,
    },
    Lines {
        path: String,
        start: (&'static str, u32),
        end: (&'static str, u32),
        label: String,
    },
}

pub struct PrPanel {
    links: Vec<SharedPr>,
    github: Option<Arc<GitHub>>,
    me: Option<String>,
    sign_in: Load<()>,
    summaries: HashMap<PrRef, Load<PullRequest>>,
    opened: Option<Opened>,
    compose: Option<Compose>,
    input: Entity<TextareaState>,
    posting: bool,
    post_error: Option<String>,
    copied: bool,
    files_scroll: UniformListScrollHandle,
    /// Bumped for every opened pull request; an answer for an older one is dropped.
    generation: u64,
}

impl PrPanel {
    pub fn new(links: Vec<SharedPr>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 8)
                .placeholder(tr("github.compose_placeholder"))
        });
        let mut panel = PrPanel {
            links,
            github: None,
            me: None,
            sign_in: Load::Loading,
            summaries: HashMap::new(),
            opened: None,
            compose: None,
            input,
            posting: false,
            post_error: None,
            copied: false,
            files_scroll: UniformListScrollHandle::new(),
            generation: 0,
        };
        panel.load_list(cx);
        panel
    }

    /// Signs in (once per run, see [`session`]), then opens a pull request asked for from a
    /// link, then reads the list's titles in parallel; each title shows as it arrives.
    fn load_list(&mut self, cx: &mut Context<Self>) {
        self.sign_in = Load::Loading;
        let user = crate::local_env::value(USER_ENV);
        let task = app_base::runtime::handle().spawn(async move { session(user).await });
        cx.spawn(async move |this, cx| {
            let answer = task.await.unwrap_or_else(|error| Err(error.to_string()));
            this.update(cx, |panel, cx| {
                match answer {
                    Ok((github, me)) => {
                        panel.github = Some(github);
                        panel.me = Some(me);
                        panel.sign_in = Load::Ready(());
                        // A pull request opened from a link before the sign-in finished.
                        if panel
                            .opened
                            .as_ref()
                            .is_some_and(|opened| matches!(opened.data, Load::Loading))
                        {
                            panel.reload(cx);
                        }
                        panel.load_summaries(cx);
                    }
                    Err(reason) => {
                        if let Some(opened) = panel.opened.as_mut() {
                            opened.data = Load::Failed(reason.clone());
                        }
                        panel.sign_in = Load::Failed(reason);
                        panel.summaries.clear();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The titles and states of the newest pull requests: from the cache when recent, else
    /// [`SUMMARY_PARALLEL`] requests at a time, each shown as soon as it answers.
    fn load_summaries(&mut self, cx: &mut Context<Self>) {
        let Some(github) = self.github.clone() else {
            return;
        };
        let mut missing = Vec::new();
        for shared in self.links.iter().take(MAX_LISTED) {
            match cached_summary(&shared.pr) {
                Some(pull) => {
                    self.summaries.insert(shared.pr.clone(), Load::Ready(pull));
                }
                None => {
                    self.summaries.insert(shared.pr.clone(), Load::Loading);
                    missing.push(shared.pr.clone());
                }
            }
        }
        if missing.is_empty() {
            cx.notify();
            return;
        }
        let (sender, mut answers) = tokio::sync::mpsc::unbounded_channel();
        app_base::runtime::handle().spawn(async move {
            let permits = Arc::new(tokio::sync::Semaphore::new(SUMMARY_PARALLEL));
            let mut requests = tokio::task::JoinSet::new();
            for pr in missing {
                let (github, permits, sender) = (github.clone(), permits.clone(), sender.clone());
                requests.spawn(async move {
                    let Ok(_permit) = permits.acquire_owned().await else {
                        return;
                    };
                    let answer = github.pull(&pr).await;
                    if let Ok(pull) = &answer {
                        remember_summary(&pr, pull);
                    }
                    let _ = sender.send((pr, answer.map_err(|error| error.to_string())));
                });
            }
            while requests.join_next().await.is_some() {}
        });
        cx.spawn(async move |this, cx| {
            while let Some((pr, answer)) = answers.recv().await {
                let alive = this
                    .update(cx, |panel, cx| {
                        let load = match answer {
                            Ok(pull) => Load::Ready(pull),
                            Err(reason) => Load::Failed(reason),
                        };
                        panel.summaries.insert(pr, load);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Opens `shared`, as a click on its link in the chat does. The panel reads it once the
    /// sign-in is done.
    pub fn show(&mut self, shared: SharedPr, cx: &mut Context<Self>) {
        let already = self
            .opened
            .as_ref()
            .is_some_and(|opened| opened.shared.pr == shared.pr);
        if !already {
            self.open(shared, cx);
        }
    }

    fn open(&mut self, shared: SharedPr, cx: &mut Context<Self>) {
        self.compose = None;
        self.post_error = None;
        self.opened = Some(Opened {
            shared,
            data: Load::Loading,
            tab: Tab::Overview,
            selection: None,
            approve: Approve::Idle,
            review: AiReview::Idle,
        });
        self.reload(cx);
    }

    /// Reads the open pull request again: after it opens, and after a comment or approval.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let (Some(opened), Some(github)) = (self.opened.as_ref(), self.github.clone()) else {
            return;
        };
        let pr = opened.shared.pr.clone();
        self.generation += 1;
        let generation = self.generation;
        let task = app_base::runtime::handle().spawn(async move {
            let (pull, files, comments, review_comments, reviews) = tokio::join!(
                github.pull(&pr),
                github.files(&pr),
                github.comments(&pr),
                github.review_comments(&pr),
                github.reviews(&pr)
            );
            let (pull, files) = (pull?, files?);
            let (paths, rows) = flatten(files);
            Ok::<_, github::Error>(PrData {
                pull,
                rows,
                paths,
                comments: comments?,
                review_comments: review_comments?,
                reviews: reviews?,
            })
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await.unwrap_or(Err(github::Error::Network));
            this.update(cx, |panel, cx| {
                if panel.generation != generation {
                    return;
                }
                if let Some(opened) = panel.opened.as_mut() {
                    if matches!(answer, Err(github::Error::Unauthorized)) {
                        forget_session();
                    }
                    opened.data = match answer {
                        Ok(data) => Load::Ready(data),
                        Err(error) => Load::Failed(error.to_string()),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.opened = None;
        self.compose = None;
        self.post_error = None;
        cx.notify();
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.as_mut() {
            opened.tab = tab;
            cx.notify();
        }
    }

    /// A click selects a line; a shift-click extends the selection within the same file.
    fn select_row(&mut self, row: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(opened) = self.opened.as_mut() else {
            return;
        };
        let Load::Ready(data) = &opened.data else {
            return;
        };
        let Some(Flat::Line { file, .. }) = data.rows.get(row) else {
            return;
        };
        let same_file = |index: usize| matches!(data.rows.get(index), Some(Flat::Line { file: other, .. }) if other == file);
        opened.selection = match opened.selection {
            Some((start, _)) if extend && same_file(start) => Some((start, row)),
            Some((start, end)) if !extend && start == row && end == row => None,
            _ => Some((row, row)),
        };
        self.copied = false;
        cx.notify();
    }

    /// The selected diff lines, their file and the rows they span, in order.
    fn selected(&self) -> Option<(String, Vec<DiffLine>)> {
        let opened = self.opened.as_ref()?;
        let Load::Ready(data) = &opened.data else {
            return None;
        };
        let (start, end) = opened.selection?;
        let (low, high) = (start.min(end), start.max(end));
        let mut file = None;
        let lines: Vec<DiffLine> = data.rows[low..=high]
            .iter()
            .filter_map(|row| match row {
                Flat::Line { file: index, line } => {
                    file = Some(*index);
                    Some(line.clone())
                }
                _ => None,
            })
            .collect();
        Some((data.paths.get(file?)?.clone(), lines))
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(opened), Some((path, lines))) = (self.opened.as_ref(), self.selected()) else {
            return;
        };
        let text = github::snippet(&opened.shared.pr, &path, &lines);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied = true;
        cx.notify();
    }

    fn compose_on_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, lines)) = self.selected() else {
            return;
        };
        let anchors: Vec<(&'static str, u32)> = lines.iter().filter_map(DiffLine::anchor).collect();
        let (Some(start), Some(end)) = (anchors.first().copied(), anchors.last().copied()) else {
            return;
        };
        let label = if start == end {
            tr_with(
                "github.comment_on_line",
                &[("path", &path), ("line", &end.1.to_string())],
            )
        } else {
            tr_with(
                "github.comment_on_lines",
                &[
                    ("path", &path),
                    ("start", &start.1.to_string()),
                    ("end", &end.1.to_string()),
                ],
            )
        };
        self.start_compose(
            Compose::Lines {
                path,
                start,
                end,
                label,
            },
            window,
            cx,
        );
    }

    fn start_compose(&mut self, compose: Compose, window: &mut Window, cx: &mut Context<Self>) {
        self.compose = Some(compose);
        self.post_error = None;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn cancel_compose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compose = None;
        self.post_error = None;
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    /// Sends the composed text where the composer points. Nothing goes out on its own.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.input.read(cx).value().trim().to_owned();
        let (Some(compose), Some(github), Some(opened)) = (
            self.compose.clone(),
            self.github.clone(),
            self.opened.as_ref(),
        ) else {
            return;
        };
        if body.is_empty() || self.posting {
            return;
        }
        let Load::Ready(data) = &opened.data else {
            return;
        };
        let pr = opened.shared.pr.clone();
        let commit = data.pull.head.sha.clone();
        self.posting = true;
        self.post_error = None;
        let task = app_base::runtime::handle().spawn(async move {
            match compose {
                Compose::Conversation => github.comment(&pr, &body).await,
                Compose::Reply { comment_id, .. } => github.reply(&pr, comment_id, &body).await,
                Compose::Lines {
                    path, start, end, ..
                } => {
                    github
                        .comment_lines(&pr, &commit, &path, start, end, &body)
                        .await
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = task.await.unwrap_or(Err(github::Error::Network));
            this.update_in(cx, |panel, window, cx| {
                panel.posting = false;
                match answer {
                    Ok(()) => {
                        panel.compose = None;
                        panel
                            .input
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        if let Some(opened) = panel.opened.as_mut() {
                            opened.selection = None;
                        }
                        panel.reload(cx);
                    }
                    Err(error) => panel.post_error = Some(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn approve(&mut self, cx: &mut Context<Self>) {
        let (Some(github), Some(opened)) = (self.github.clone(), self.opened.as_mut()) else {
            return;
        };
        let pr = opened.shared.pr.clone();
        opened.approve = Approve::Sending;
        let task = app_base::runtime::handle().spawn(async move { github.approve(&pr, "").await });
        cx.spawn(async move |this, cx| {
            let answer = task.await.unwrap_or(Err(github::Error::Network));
            this.update(cx, |panel, cx| {
                let Some(opened) = panel.opened.as_mut() else {
                    return;
                };
                match answer {
                    Ok(()) => {
                        opened.approve = Approve::Done;
                        panel.reload(cx);
                    }
                    Err(error) => opened.approve = Approve::Failed(error.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn set_approve(&mut self, step: Approve, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.as_mut() {
            opened.approve = step;
            cx.notify();
        }
    }

    /// Runs Claude Code on the diff. Only the diff and description go to it; it runs in an
    /// empty folder without tools, so it reads nothing else and changes nothing.
    fn start_review(&mut self, cx: &mut Context<Self>) {
        let Some(opened) = self.opened.as_mut() else {
            return;
        };
        let Load::Ready(data) = &opened.data else {
            return;
        };
        if matches!(opened.review, AiReview::Running(_)) {
            return;
        }
        let files = diff_files(data);
        let prompt = github::review_prompt(
            &opened.shared.pr,
            &data.pull.title,
            data.pull.body.as_deref().unwrap_or_default(),
            &files,
        );
        let pr = opened.shared.pr.clone();
        let task = app_base::runtime::handle().spawn(run_claude_review(prompt));
        opened.review = AiReview::Running(task.abort_handle());
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |panel, cx| {
                let Some(opened) = panel
                    .opened
                    .as_mut()
                    .filter(|opened| opened.shared.pr == pr)
                else {
                    return;
                };
                opened.review = match answer {
                    Err(_) => AiReview::Idle,
                    Ok(Err(reason)) => AiReview::Failed(reason),
                    Ok(Ok(text)) => match github::parse_findings(&text) {
                        None => AiReview::Failed(tr("github.review_unreadable")),
                        Some(findings) => {
                            let (placed, general) = github::place_findings(findings, &files);
                            AiReview::Ready {
                                placed,
                                general,
                                post: Post::Idle,
                            }
                        }
                    },
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn cancel_review(&mut self, cx: &mut Context<Self>) {
        if let Some(opened) = self.opened.as_mut() {
            if let AiReview::Running(task) = &opened.review {
                task.abort();
            }
            opened.review = AiReview::Idle;
            cx.notify();
        }
    }

    /// Leaves a finding out of the review that will be posted.
    fn drop_finding(&mut self, placed: bool, index: usize, cx: &mut Context<Self>) {
        if let Some(Opened {
            review:
                AiReview::Ready {
                    placed: on_lines,
                    general,
                    ..
                },
            ..
        }) = self.opened.as_mut()
        {
            let list = if placed { on_lines } else { general };
            if index < list.len() {
                list.remove(index);
            }
            cx.notify();
        }
    }

    fn set_post(&mut self, step: Post, cx: &mut Context<Self>) {
        if let Some(Opened {
            review: AiReview::Ready { post, .. },
            ..
        }) = self.opened.as_mut()
        {
            *post = step;
            cx.notify();
        }
    }

    /// Posts every finding that is left as one GitHub review: line comments for the findings
    /// on the diff, the others in its summary. Only after the confirmation.
    fn post_review(&mut self, cx: &mut Context<Self>) {
        let (Some(github), Some(opened)) = (self.github.clone(), self.opened.as_mut()) else {
            return;
        };
        let Load::Ready(data) = &opened.data else {
            return;
        };
        let AiReview::Ready {
            placed,
            general,
            post,
        } = &mut opened.review
        else {
            return;
        };
        let body = review_summary(self.me.as_deref().unwrap_or_default(), general);
        let (pr, commit, comments) = (
            opened.shared.pr.clone(),
            data.pull.head.sha.clone(),
            placed.clone(),
        );
        *post = Post::Sending;
        let task = app_base::runtime::handle()
            .spawn(async move { github.submit_review(&pr, &commit, &body, &comments).await });
        cx.spawn(async move |this, cx| {
            let answer = task.await.unwrap_or(Err(github::Error::Network));
            this.update(cx, |panel, cx| {
                let posted = answer.is_ok();
                panel.set_post(
                    match answer {
                        Ok(()) => Post::Done,
                        Err(error) => Post::Failed(error.to_string()),
                    },
                    cx,
                );
                if posted {
                    panel.reload(cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows a finding's line in the Files tab.
    fn show_finding(&mut self, finding: &Finding, cx: &mut Context<Self>) {
        let Some(opened) = self.opened.as_mut() else {
            return;
        };
        let Load::Ready(data) = &opened.data else {
            return;
        };
        let row = data.rows.iter().position(|row| match row {
            Flat::Line { file, line } => {
                data.paths.get(*file) == Some(&finding.path)
                    && line.anchor() == Some((finding.side.as_str(), finding.line))
            }
            _ => false,
        });
        if let Some(row) = row {
            opened.tab = Tab::Files;
            opened.selection = Some((row, row));
            self.files_scroll
                .scroll_to_item(row, ScrollStrategy::Center);
            cx.notify();
        }
    }
}

/// Every file's diff lines by path, for the review prompt and the finding check.
fn diff_files(data: &PrData) -> Vec<(String, Vec<DiffLine>)> {
    let mut files: Vec<(String, Vec<DiffLine>)> = data
        .paths
        .iter()
        .map(|path| (path.clone(), Vec::new()))
        .collect();
    for row in &data.rows {
        if let Flat::Line { file, line } = row
            && let Some((_, lines)) = files.get_mut(*file)
        {
            lines.push(line.clone());
        }
    }
    files
}

/// The review's text on GitHub: who posted it and what it is, then the findings that are
/// not on a line of the diff.
fn review_summary(me: &str, general: &[Finding]) -> String {
    let mut body = tr_with("github.review_summary_intro", &[("login", me)]);
    if !general.is_empty() {
        body.push_str("\n\n");
        body.push_str(&tr("github.review_summary_general"));
        for finding in general {
            body.push_str(&format!(
                "\n- {} ({}:{})",
                finding.comment_body().replace('\n', " "),
                finding.path,
                finding.line
            ));
        }
    }
    body
}

/// Claude Code in print mode, in an empty folder, with no tools and no MCP servers: it gets
/// the prompt on its input and answers once. Its JSON envelope's `result` is the answer.
async fn run_claude_review(prompt: String) -> Result<String, String> {
    use tokio::io::AsyncWriteExt as _;

    let program = agents::resolve_program("claude").ok_or_else(|| tr("github.review_no_claude"))?;
    let folder = std::env::temp_dir().join("rusty-teams-review");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let mut child = tokio::process::Command::new(program)
        .args([
            "-p",
            "--output-format",
            "json",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--permission-prompts",
            "none",
            "--disallowedTools",
            REVIEW_DENIED_TOOLS,
        ])
        .current_dir(&folder)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| tr("github.review_no_claude"))?;
    if let Some(mut input) = child.stdin.take() {
        input
            .write_all(prompt.as_bytes())
            .await
            .map_err(|error| error.to_string())?;
    }
    let output = tokio::time::timeout(REVIEW_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| tr("github.review_timed_out"))?
        .map_err(|error| error.to_string())?;
    let envelope: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| tr("github.review_claude_failed"))?;
    if !output.status.success()
        || envelope
            .get("is_error")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    {
        return Err(tr("github.review_claude_failed"));
    }
    envelope
        .get("result")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| tr("github.review_claude_failed"))
}

/// The signed-in GitHub client and login, shared by every panel for the run: `gh` and
/// `/user` are asked once, not on each opening. A refused token is dropped, see [`forget_session`].
static SESSION: std::sync::OnceLock<tokio::sync::Mutex<Option<(Arc<GitHub>, String)>>> =
    std::sync::OnceLock::new();
/// Pull request titles and states read in the last [`SUMMARY_TTL`].
static SUMMARIES: std::sync::OnceLock<std::sync::Mutex<HashMap<PrRef, (Instant, PullRequest)>>> =
    std::sync::OnceLock::new();

async fn session(user: Option<String>) -> Result<(Arc<GitHub>, String), String> {
    let mut slot = SESSION
        .get_or_init(|| tokio::sync::Mutex::new(None))
        .lock()
        .await;
    if let Some(session) = slot.as_ref() {
        return Ok(session.clone());
    }
    let token = github::gh_token(user.as_deref()).await?;
    let github = Arc::new(GitHub::new(token).map_err(|error| error.to_string())?);
    let me = github.me().await.map_err(|error| error.to_string())?;
    *slot = Some((github.clone(), me.clone()));
    Ok((github, me))
}

/// After GitHub refused the token: the next opening asks `gh` again.
fn forget_session() {
    if let Some(slot) = SESSION.get()
        && let Ok(mut slot) = slot.try_lock()
    {
        *slot = None;
    }
}

fn summaries() -> std::sync::MutexGuard<'static, HashMap<PrRef, (Instant, PullRequest)>> {
    SUMMARIES
        .get_or_init(|| std::sync::Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn cached_summary(pr: &PrRef) -> Option<PullRequest> {
    summaries()
        .get(pr)
        .filter(|(read, _)| read.elapsed() < SUMMARY_TTL)
        .map(|(_, pull)| pull.clone())
}

fn remember_summary(pr: &PrRef, pull: &PullRequest) {
    summaries().insert(pr.clone(), (Instant::now(), pull.clone()));
}

fn forget_summaries() {
    summaries().clear();
}

/// The files as rows for the Files tab, and each file's path by index.
fn flatten(files: Vec<FileChange>) -> (Vec<String>, Vec<Flat>) {
    let mut paths = Vec::new();
    let mut rows = Vec::new();
    for change in files {
        let index = paths.len();
        paths.push(change.filename.clone());
        let lines = change
            .patch
            .as_deref()
            .map(github::parse_patch)
            .unwrap_or_default();
        rows.push(Flat::File { change });
        if lines.is_empty() {
            rows.push(Flat::NoDiff);
        }
        rows.extend(
            lines
                .into_iter()
                .map(|line| Flat::Line { file: index, line }),
        );
    }
    (paths, rows)
}

fn date(time: Option<DateTime<Utc>>) -> String {
    time.map(|time| {
        time.with_timezone(&chrono::Local)
            .format("%-d %b %Y")
            .to_string()
    })
    .unwrap_or_default()
}

fn state_label(state: PullState) -> (String, Hsla) {
    match state {
        PullState::Open => (tr("github.state_open"), theme::green()),
        PullState::Draft => (tr("github.state_draft"), theme::text_muted()),
        PullState::Merged => (tr("github.state_merged"), theme::accent()),
        PullState::Closed => (tr("github.state_closed"), theme::red()),
    }
}

fn state_badge(state: PullState) -> Div {
    let (label, color) = state_label(state);
    div()
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .bg(color.opacity(0.18))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(label)
}

fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(theme::text_muted())
        .child(text.into())
}

fn body_text(text: &str) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(theme::text())
        .child(text.trim().to_owned())
}

fn notice(text: String) -> Div {
    v_flex().p(px(PADDING)).gap(px(6.)).child(muted(text))
}

/// The latest review of each reviewer, as GitHub's merge box counts them.
fn latest_reviews(reviews: &[Review]) -> Vec<(&str, ReviewState)> {
    let mut latest: Vec<(&str, ReviewState)> = Vec::new();
    for review in reviews {
        let state = review.state();
        if state == ReviewState::Other || state == ReviewState::Commented {
            continue;
        }
        let login = review.user.as_ref().map_or("", |user| user.login.as_str());
        match latest.iter_mut().find(|(known, _)| *known == login) {
            Some(entry) => entry.1 = state,
            None => latest.push((login, state)),
        }
    }
    latest
}

impl PrPanel {
    fn header(&self, cx: &mut Context<Self>) -> Div {
        let title = match &self.opened {
            Some(opened) => opened.shared.pr.to_string(),
            None => tr_with(
                "github.panel_title",
                &[("count", &self.links.len().to_string())],
            ),
        };
        let link = self.opened.as_ref().map(|opened| opened.shared.pr.url());
        h_flex()
            .h(px(48.))
            .flex_none()
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .when(self.opened.is_some(), |header| {
                header.child(
                    Button::new("pr-back")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowLeft)
                        .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
                )
            })
            .child(icon(IconName::Github, 16., theme::text_muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .when(self.opened.is_none(), |header| {
                header.child(
                    Button::new("pr-refresh")
                        .ghost()
                        .small()
                        .label(tr("github.refresh"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            forget_summaries();
                            this.load_list(cx)
                        })),
                )
            })
            .children(link.map(|link| {
                Button::new("pr-open-github")
                    .ghost()
                    .small()
                    .icon(IconName::ExternalLink)
                    .tooltip(tr("github.open_on_github"))
                    .on_click(move |_, _, cx| app_base::open_link::open_url(cx, &link))
            }))
            .child(
                Button::new("pr-close")
                    .ghost()
                    .small()
                    .icon(IconName::Close)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PrPanelEvent::Close))),
            )
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Load::Failed(reason) = &self.sign_in {
            return notice(tr_with("github.sign_in_failed", &[("reason", reason)]))
                .into_any_element();
        }
        v_flex()
            .id("pr-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .px(px(6.))
            .pb(px(8.))
            .children(self.links.iter().map(|shared| self.list_row(shared, cx)))
            .into_any_element()
    }

    fn list_row(&self, shared: &SharedPr, cx: &mut Context<Self>) -> AnyElement {
        let summary = self.summaries.get(&shared.pr);
        let (title, badge) = match summary {
            Some(Load::Ready(pull)) => (pull.title.clone(), Some(state_badge(pull.state()))),
            Some(Load::Failed(reason)) => (reason.clone(), None),
            _ => (tr("github.loading"), None),
        };
        let subtitle = tr_with(
            "github.shared_by",
            &[
                ("pr", &shared.pr.to_string()),
                ("author", &shared.author),
                ("date", &date(Some(shared.created_at))),
            ],
        );
        let open = shared.clone();
        v_flex()
            .id(SharedString::from(format!("pr-row-{}", shared.pr)))
            .px(px(10.))
            .py(px(8.))
            .gap(px(3.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|row| row.bg(theme::row_hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.open(open.clone(), cx)))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .line_clamp(2)
                            .child(title),
                    )
                    .children(badge),
            )
            .child(muted(subtitle).truncate())
            .into_any_element()
    }

    fn opened_view(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(opened) = &self.opened else {
            return div().into_any_element();
        };
        let data = match &opened.data {
            Load::Loading => return notice(tr("github.loading")).into_any_element(),
            Load::Failed(reason) => return notice(reason.clone()).into_any_element(),
            Load::Ready(data) => data,
        };
        let tabs = h_flex()
            .flex_none()
            .px(px(10.))
            .gap(px(4.))
            .child(self.tab_button(Tab::Overview, tr("github.tab_overview"), opened.tab, cx))
            .child(self.tab_button(
                Tab::Comments,
                tr_with(
                    "github.tab_comments",
                    &[(
                        "count",
                        &(data.comments.len() + data.review_comments.len()).to_string(),
                    )],
                ),
                opened.tab,
                cx,
            ))
            .child(self.tab_button(
                Tab::Files,
                tr_with(
                    "github.tab_files",
                    &[("count", &data.paths.len().to_string())],
                ),
                opened.tab,
                cx,
            ))
            .child(self.tab_button(Tab::Review, tr("github.tab_review"), opened.tab, cx));
        let body = match opened.tab {
            Tab::Overview => self.overview(opened, data, cx),
            Tab::Comments => self.comments(data, cx),
            Tab::Files => self.files(data, window, cx),
            Tab::Review => self.review(opened, cx),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .child(tabs)
            .child(
                div()
                    .w_full()
                    .h(px(1.))
                    .mt(px(6.))
                    .flex_none()
                    .bg(theme::border()),
            )
            .child(body)
            .into_any_element()
    }

    fn tab_button(&self, tab: Tab, label: String, current: Tab, cx: &mut Context<Self>) -> Button {
        Button::new(SharedString::from(format!("pr-tab-{tab:?}")))
            .small()
            .label(label)
            .when(tab == current, |button| button.primary())
            .when(tab != current, |button| button.ghost())
            .on_click(cx.listener(move |this, _, _, cx| this.set_tab(tab, cx)))
    }

    fn overview(&self, opened: &Opened, data: &PrData, cx: &mut Context<Self>) -> AnyElement {
        let pull = &data.pull;
        let own = self.me.as_deref() == Some(pull.author());
        let open = matches!(pull.state(), PullState::Open | PullState::Draft);
        let reviews = latest_reviews(&data.reviews);
        let jump_to = opened.shared.message_id.clone();
        let approve: AnyElement = match &opened.approve {
            _ if own => muted(tr("github.own_pr")).into_any_element(),
            _ if !open => div().into_any_element(),
            Approve::Idle => Button::new("pr-approve")
                .primary()
                .icon(IconName::Check)
                .label(tr("github.approve"))
                .on_click(cx.listener(|this, _, _, cx| this.set_approve(Approve::Confirm, cx)))
                .into_any_element(),
            Approve::Confirm => h_flex()
                .gap(px(8.))
                .items_center()
                .child(muted(tr_with(
                    "github.approve_confirm",
                    &[("pr", &opened.shared.pr.to_string())],
                )))
                .child(
                    Button::new("pr-approve-yes")
                        .primary()
                        .small()
                        .label(tr("github.approve"))
                        .on_click(cx.listener(|this, _, _, cx| this.approve(cx))),
                )
                .child(
                    Button::new("pr-approve-no")
                        .ghost()
                        .small()
                        .label(tr("common.cancel"))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.set_approve(Approve::Idle, cx)),
                        ),
                )
                .into_any_element(),
            Approve::Sending => muted(tr("github.approving")).into_any_element(),
            Approve::Done => muted(tr("github.approved")).into_any_element(),
            Approve::Failed(reason) => {
                muted(tr_with("github.approve_failed", &[("reason", reason)])).into_any_element()
            }
        };
        v_flex()
            .id("pr-overview")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(PADDING))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(pull.title.clone()),
                    )
                    .child(state_badge(pull.state())),
            )
            .child(muted(tr_with(
                "github.wants_to_merge",
                &[
                    ("author", pull.author()),
                    ("head", &pull.head.name),
                    ("base", &pull.base.name),
                ],
            )))
            .child(muted(tr_with(
                "github.change_size",
                &[
                    ("files", &pull.changed_files.to_string()),
                    ("additions", &pull.additions.to_string()),
                    ("deletions", &pull.deletions.to_string()),
                ],
            )))
            .child(approve)
            .when(!reviews.is_empty(), |overview| {
                overview.child(v_flex().gap(px(4.)).children(reviews.into_iter().map(
                    |(login, state)| {
                        let (label, color) = match state {
                            ReviewState::Approved => (tr("github.review_approved"), theme::green()),
                            _ => (tr("github.review_changes"), theme::red()),
                        };
                        h_flex()
                            .gap(px(6.))
                            .child(div().size(px(8.)).rounded_full().bg(color))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme::text())
                                    .child(format!("{login} · {label}")),
                            )
                    },
                )))
            })
            .child(div().w_full().h(px(1.)).bg(theme::border()))
            .child(
                match pull.body.as_deref().filter(|body| !body.trim().is_empty()) {
                    Some(body) => body_text(body),
                    None => muted(tr("github.no_description")),
                },
            )
            .child(
                h_flex().gap(px(8.)).child(
                    Button::new("pr-jump")
                        .ghost()
                        .small()
                        .label(tr("github.show_in_chat"))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(PrPanelEvent::Jump(jump_to.clone()))
                        })),
                ),
            )
            .into_any_element()
    }

    fn review(&self, opened: &Opened, cx: &mut Context<Self>) -> AnyElement {
        let content: AnyElement = match &opened.review {
            AiReview::Idle => v_flex()
                .gap(px(10.))
                .child(body_text(&tr("github.review_intro")))
                .child(muted(tr("github.review_data_note")))
                .child(
                    Button::new("pr-review-start")
                        .primary()
                        .icon(IconName::Bot)
                        .label(tr("github.review_start"))
                        .on_click(cx.listener(|this, _, _, cx| this.start_review(cx))),
                )
                .into_any_element(),
            AiReview::Running(_) => v_flex()
                .gap(px(10.))
                .child(body_text(&tr("github.review_running")))
                .child(
                    Button::new("pr-review-cancel")
                        .ghost()
                        .small()
                        .label(tr("common.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_review(cx))),
                )
                .into_any_element(),
            AiReview::Failed(reason) => v_flex()
                .gap(px(10.))
                .child(body_text(&tr_with(
                    "github.review_failed",
                    &[("reason", reason)],
                )))
                .child(
                    Button::new("pr-review-retry")
                        .small()
                        .label(tr("common.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.start_review(cx))),
                )
                .into_any_element(),
            AiReview::Ready {
                placed,
                general,
                post,
            } => {
                let total = placed.len() + general.len();
                let post_row: AnyElement = match post {
                    _ if total == 0 => muted(tr("github.review_nothing_found")).into_any_element(),
                    Post::Idle => Button::new("pr-review-post")
                        .primary()
                        .label(tr_with(
                            "github.review_post",
                            &[("count", &total.to_string())],
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.set_post(Post::Confirm, cx)))
                        .into_any_element(),
                    Post::Confirm => h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child(muted(tr_with(
                            "github.review_post_confirm",
                            &[
                                ("count", &total.to_string()),
                                ("pr", &opened.shared.pr.to_string()),
                            ],
                        )))
                        .child(
                            Button::new("pr-review-post-yes")
                                .primary()
                                .small()
                                .label(tr("github.review_post_yes"))
                                .on_click(cx.listener(|this, _, _, cx| this.post_review(cx))),
                        )
                        .child(
                            Button::new("pr-review-post-no")
                                .ghost()
                                .small()
                                .label(tr("common.cancel"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.set_post(Post::Idle, cx)),
                                ),
                        )
                        .into_any_element(),
                    Post::Sending => muted(tr("github.sending")).into_any_element(),
                    Post::Done => muted(tr("github.review_posted")).into_any_element(),
                    Post::Failed(reason) => {
                        muted(tr_with("github.review_post_failed", &[("reason", reason)]))
                            .into_any_element()
                    }
                };
                let editable = matches!(post, Post::Idle | Post::Confirm | Post::Failed(_));
                v_flex()
                    .gap(px(10.))
                    .child(muted(tr_with(
                        "github.review_found",
                        &[("count", &total.to_string())],
                    )))
                    .children(placed.iter().enumerate().map(|(index, finding)| {
                        self.finding_card(finding, true, index, editable, cx)
                    }))
                    .when(!general.is_empty(), |list| {
                        list.child(muted(tr("github.review_general")))
                    })
                    .children(general.iter().enumerate().map(|(index, finding)| {
                        self.finding_card(finding, false, index, editable, cx)
                    }))
                    .child(post_row)
                    .child(
                        Button::new("pr-review-again")
                            .ghost()
                            .small()
                            .label(tr("github.review_again"))
                            .on_click(cx.listener(|this, _, _, cx| this.start_review(cx))),
                    )
                    .into_any_element()
            }
        };
        v_flex()
            .id("pr-review")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(PADDING))
            .child(content)
            .into_any_element()
    }

    fn finding_card(
        &self,
        finding: &Finding,
        placed: bool,
        index: usize,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, color) = match finding.severity {
            Severity::High => (tr("github.severity_high"), theme::red()),
            Severity::Medium => (tr("github.severity_medium"), theme::amber()),
            Severity::Low => (tr("github.severity_low"), theme::text_muted()),
        };
        let place = format!("{}:{}", finding.path, finding.line);
        let shown = finding.clone();
        v_flex()
            .gap(px(4.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(theme::surface_raised())
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.))
                            .rounded(px(4.))
                            .bg(color.opacity(0.18))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "pr-finding-place-{placed}-{index}"
                            )))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::accent_text())
                            .when(placed, |link| {
                                link.cursor_pointer()
                                    .hover(|link| link.underline())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.show_finding(&shown, cx)
                                    }))
                            })
                            .child(place),
                    )
                    .when(editable, |row| {
                        row.child(
                            Button::new(SharedString::from(format!(
                                "pr-finding-drop-{placed}-{index}"
                            )))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip(tr("github.review_drop"))
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.drop_finding(placed, index, cx),
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(finding.title.clone()),
            )
            .when(!finding.body.trim().is_empty(), |card| {
                card.child(body_text(&finding.body))
            })
            .into_any_element()
    }

    fn comments(&self, data: &PrData, cx: &mut Context<Self>) -> AnyElement {
        let conversation = data.comments.iter().map(|comment| {
            comment_card(
                comment.user.as_ref().map_or("", |user| user.login.as_str()),
                comment.created_at,
                None,
                &comment.body,
            )
            .into_any_element()
        });
        let threads = data
            .review_comments
            .iter()
            .filter(|comment| comment.in_reply_to_id.is_none())
            .map(|root| {
                let replies = data
                    .review_comments
                    .iter()
                    .filter(|reply| reply.in_reply_to_id == Some(root.id));
                let place = match (root.start_line, root.line) {
                    (Some(start), Some(end)) if start != end => {
                        format!("{}:{start}–{end}", root.path)
                    }
                    (_, Some(line)) => format!("{}:{line}", root.path),
                    _ => root.path.clone(),
                };
                let author = root
                    .user
                    .as_ref()
                    .map_or("", |user| user.login.as_str())
                    .to_owned();
                let comment_id = root.id;
                v_flex()
                    .gap(px(6.))
                    .child(comment_card(
                        &author,
                        root.created_at,
                        Some(place),
                        &root.body,
                    ))
                    .children(replies.map(|reply| {
                        comment_card(
                            reply.user.as_ref().map_or("", |user| user.login.as_str()),
                            reply.created_at,
                            None,
                            &reply.body,
                        )
                        .ml(px(16.))
                    }))
                    .child(
                        Button::new(SharedString::from(format!("pr-reply-{comment_id}")))
                            .ghost()
                            .small()
                            .label(tr("github.reply"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_compose(
                                    Compose::Reply {
                                        comment_id,
                                        to: author.clone(),
                                    },
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .into_any_element()
            });
        let empty = data.comments.is_empty() && data.review_comments.is_empty();
        v_flex()
            .id("pr-comments")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(PADDING))
            .gap(px(12.))
            .when(empty, |list| list.child(muted(tr("github.no_comments"))))
            .children(conversation)
            .children(threads)
            .child(
                Button::new("pr-comment")
                    .small()
                    .label(tr("github.add_comment"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_compose(Compose::Conversation, window, cx)
                    })),
            )
            .into_any_element()
    }

    fn files(&self, data: &PrData, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let _ = window;
        let count = data.rows.len();
        uniform_list(
            "pr-files",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                range
                    .map(|index| this.file_row(index, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.files_scroll)
        .flex_1()
        .min_h_0()
        .w_full()
        .into_any_element()
    }

    fn file_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(opened) = &self.opened else {
            return div().into_any_element();
        };
        let Load::Ready(data) = &opened.data else {
            return div().into_any_element();
        };
        let mono = cx.theme().mono_font_family.clone();
        let selected = opened
            .selection
            .is_some_and(|(start, end)| (start.min(end)..=start.max(end)).contains(&index));
        match &data.rows[index] {
            Flat::File { change } => h_flex()
                .id(("pr-file", index))
                .h(px(LINE_HEIGHT))
                .px(px(10.))
                .gap(px(8.))
                .items_center()
                .bg(theme::surface_raised())
                .child(icon(IconName::File, 12., theme::text_muted()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(change.filename.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme::green())
                        .child(format!("+{}", change.additions)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(theme::red())
                        .child(format!("−{}", change.deletions)),
                )
                .into_any_element(),
            Flat::NoDiff => h_flex()
                .id(("pr-no-diff", index))
                .h(px(LINE_HEIGHT))
                .px(px(10.))
                .child(muted(tr("github.no_diff")))
                .into_any_element(),
            Flat::Line { line, .. } => {
                let (background, marker) = match line.kind {
                    LineKind::Added => (Some(theme::green().opacity(0.14)), "+"),
                    LineKind::Removed => (Some(theme::red().opacity(0.14)), "−"),
                    LineKind::Hunk => (Some(theme::row_hover()), ""),
                    LineKind::Context => (None, " "),
                };
                let number = |value: Option<u32>| {
                    div()
                        .w(px(NUMBER_WIDTH))
                        .flex_none()
                        .pr(px(6.))
                        .text_right()
                        .text_color(theme::text_faint())
                        .child(value.map(|value| value.to_string()).unwrap_or_default())
                };
                h_flex()
                    .id(("pr-line", index))
                    .h(px(LINE_HEIGHT))
                    .w_full()
                    .items_center()
                    .font_family(mono)
                    .text_size(px(12.))
                    .when_some(background, |row, color| row.bg(color))
                    .when(selected, |row| row.bg(theme::accent_soft()))
                    .when(line.kind != LineKind::Hunk, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(theme::row_hover()))
                            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                                this.select_row(index, event.modifiers().shift, cx)
                            }))
                    })
                    .child(number(line.old))
                    .child(number(line.new))
                    .child(
                        div()
                            .w(px(14.))
                            .flex_none()
                            .text_color(theme::text_muted())
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(if line.kind == LineKind::Hunk {
                                theme::text_muted()
                            } else {
                                theme::text()
                            })
                            .child(line.text.clone()),
                    )
                    .into_any_element()
            }
        }
    }

    /// Under the Files tab while lines are selected: comment on them or copy them.
    fn selection_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let opened = self.opened.as_ref()?;
        if opened.tab != Tab::Files || self.compose.is_some() {
            return None;
        }
        let (path, lines) = self.selected()?;
        let numbers: Vec<u32> = lines
            .iter()
            .filter_map(|line| line.new.or(line.old))
            .collect();
        let label = match (numbers.first(), numbers.last()) {
            (Some(first), Some(last)) if first != last => format!("{path}:{first}–{last}"),
            (Some(first), _) => format!("{path}:{first}"),
            _ => path,
        };
        Some(
            h_flex()
                .flex_none()
                .px(px(PADDING))
                .py(px(8.))
                .gap(px(8.))
                .items_center()
                .bg(theme::surface_raised())
                .child(muted(label).flex_1().min_w_0().truncate())
                .child(
                    Button::new("pr-selection-comment")
                        .small()
                        .label(tr("github.comment"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.compose_on_lines(window, cx)),
                        ),
                )
                .child(
                    Button::new("pr-selection-copy")
                        .small()
                        .icon(if self.copied {
                            IconName::Check
                        } else {
                            IconName::Copy
                        })
                        .label(if self.copied {
                            tr("github.copied")
                        } else {
                            tr("github.copy")
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.copy_selection(cx))),
                ),
        )
    }

    fn composer(&self, cx: &mut Context<Self>) -> Option<Div> {
        let compose = self.compose.as_ref()?;
        let label = match compose {
            Compose::Conversation => tr("github.add_comment"),
            Compose::Reply { to, .. } => tr_with("github.reply_to", &[("author", to)]),
            Compose::Lines { label, .. } => label.clone(),
        };
        Some(
            v_flex()
                .flex_none()
                .p(px(PADDING))
                .gap(px(8.))
                .bg(theme::surface_raised())
                .child(muted(label).truncate())
                .child(Textarea::new(&self.input))
                .children(self.post_error.clone().map(|reason| {
                    div()
                        .text_size(px(12.))
                        .text_color(theme::red_soft())
                        .child(reason)
                }))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .justify_end()
                        .child(
                            Button::new("pr-compose-cancel")
                                .ghost()
                                .small()
                                .label(tr("common.cancel"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_compose(window, cx)
                                })),
                        )
                        .child(
                            Button::new("pr-compose-send")
                                .primary()
                                .small()
                                .label(if self.posting {
                                    tr("github.sending")
                                } else {
                                    tr("github.send")
                                })
                                .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                        ),
                ),
        )
    }
}

fn comment_card(
    author: &str,
    time: Option<DateTime<Utc>>,
    place: Option<String>,
    body: &str,
) -> Div {
    v_flex()
        .gap(px(4.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(theme::surface_raised())
        .child(
            h_flex()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(author.to_owned()),
                )
                .child(muted(date(time))),
        )
        .children(place.map(|place| muted(place).truncate()))
        .child(body_text(body))
}

impl Render for PrPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.opened.is_some() {
            self.opened_view(window, cx)
        } else {
            self.list(cx)
        };
        v_flex()
            .debug_selector(|| "shell/islands/main/pr-panel".into())
            .size_full()
            .bg(theme::surface())
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(theme::border()),
            )
            .child(self.header(cx))
            .child(div().w_full().h(px(1.)).flex_none().bg(theme::border()))
            .child(body)
            .children(self.selection_bar(cx))
            .children(self.composer(cx))
    }
}

#[cfg(test)]
mod tests {
    use github::Review;
    use serde_json::json;

    use super::{ReviewState, latest_reviews};

    #[test]
    fn the_latest_review_of_each_reviewer_counts() {
        let reviews: Vec<Review> = serde_json::from_value(json!([
            {"user": {"login": "alex"}, "state": "CHANGES_REQUESTED"},
            {"user": {"login": "sam"}, "state": "COMMENTED"},
            {"user": {"login": "alex"}, "state": "APPROVED"}
        ]))
        .unwrap();
        assert_eq!(latest_reviews(&reviews), [("alex", ReviewState::Approved)]);
    }
}
