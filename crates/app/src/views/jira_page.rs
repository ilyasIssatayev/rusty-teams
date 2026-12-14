//! The Jira board page: one column per board column, one card per issue, read only.
//! `--demo` shows the made-up board from `jira::demo_board`. With an account it reads the
//! site from `TEAMS_JIRA_SITE` (kept in the store after the first start) through a Jira tab
//! in the managed browser, signed in once in that browser, e.g. with Microsoft.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jira::{Board, BoardSummary, Card, Column, IssueKind, JiraTab};

use super::avatar::person_avatar;
use super::widgets::icon;
use crate::app_state::AppState;
use crate::i18n::{tr, tr_with};
use crate::theme;

/// Whether the rail shows the Jira tab.
pub const JIRA_ENABLED: bool = cfg!(feature = "jira");

pub const JIRA_BOARD_TAG: &str = "shell/islands/main/jira-board";
const SITE_ENV: &str = "TEAMS_JIRA_SITE";
const ENV_FILE: &str = ".env";
const META_SITE: &str = "jira.site";
const META_BOARD: &str = "jira.board";
const SIGN_IN_POLL: Duration = Duration::from_secs(3);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const HEADER_HEIGHT: f32 = 60.;
const PAGE_PADDING: f32 = 20.;
const COLUMN_WIDTH: f32 = 272.;
const COLUMN_GAP: f32 = 10.;
const COLUMN_HEADER_HEIGHT: f32 = 40.;
const CARD_GAP: f32 = 8.;
const CARD_PADDING: f32 = 10.;
/// Every card has this height, so the board knows which cards are on screen without
/// laying out the others: only those are built on a scroll.
const CARD_HEIGHT: f32 = 150.;
const COLUMN_INSET: f32 = 8.;
const SUMMARY_LINE_HEIGHT: f32 = 18.;
const LABELS_HEIGHT: f32 = 18.;
const STRIPE_WIDTH: f32 = 3.;
const AVATAR_SIZE: f32 = 22.;
const SUMMARY_LINES: usize = 3;
const NOTICE_WIDTH: f32 = 420.;
const TILE_WIDTH: f32 = 240.;
const TILE_HEIGHT: f32 = 92.;
const TILE_GAP: f32 = 12.;
/// From this many days in one status the badge turns red, like Jira's aging cards.
const STALE_DAYS: i64 = 14;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Phase {
    Demo,
    NoSite,
    NoBrowser,
    Checking,
    SignedOut,
    SigningIn,
    PickBoard(Vec<BoardSummary>),
    Loading,
    Ready,
    Failed(String),
}

/// What one round trip to Jira found.
enum Outcome {
    NoBrowser,
    SignedOut,
    Boards(Vec<BoardSummary>),
    Board(Board),
    Failed(String),
}

pub struct JiraPage {
    app: Entity<AppState>,
    phase: Phase,
    site: Option<String>,
    board: Option<Board>,
    scroll: ScrollHandle,
    shown: bool,
    started: bool,
    /// Bumped by every request; an answer from an older one is dropped.
    generation: u64,
}

impl JiraPage {
    pub fn new(app: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        let demo = app.read(cx).mode.demo;
        let site = (!demo).then(|| resolve_site(&app, cx)).flatten();
        let phase = match (demo, &site) {
            (true, _) => Phase::Demo,
            (false, None) => Phase::NoSite,
            (false, Some(_)) => Phase::Checking,
        };
        if !demo {
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(REFRESH_INTERVAL).await;
                    let alive = this
                        .update(cx, |page, cx| {
                            if page.shown && page.phase == Phase::Ready {
                                page.connect(true, cx);
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            })
            .detach();
        }
        let mut page = JiraPage {
            app,
            phase,
            board: None,
            scroll: ScrollHandle::new(),
            site,
            shown: false,
            started: false,
            generation: 0,
        };
        if demo {
            page.set_board(Some(jira::demo_board()), cx);
        }
        page
    }

    /// A refresh of the same board keeps the scroll position; another board starts at the top.
    fn set_board(&mut self, board: Option<Board>, _: &mut Context<Self>) {
        let same =
            matches!((&self.board, &board), (Some(shown), Some(next)) if shown.name == next.name);
        if !same {
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.board = board;
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        if !shown {
            return;
        }
        if !self.started && self.site.is_some() {
            self.started = true;
            self.connect(false, cx);
        } else if self.phase == Phase::Ready {
            self.connect(true, cx);
        }
        cx.notify();
    }

    fn saved_board(&self, cx: &App) -> Option<u64> {
        let store = &self.app.read(cx).store;
        store.meta(META_BOARD).ok().flatten()?.parse().ok()
    }

    /// Reads the saved board, or the board list when none is saved. `quiet` keeps the
    /// board on screen while it reloads.
    fn connect(&mut self, quiet: bool, cx: &mut Context<Self>) {
        let Some(site) = self.site.clone() else {
            return;
        };
        let board = self.saved_board(cx);
        if !quiet {
            self.phase = if board.is_some() && self.phase != Phase::Checking {
                Phase::Loading
            } else {
                Phase::Checking
            };
        }
        self.generation += 1;
        let generation = self.generation;
        let task = app_base::runtime::handle().spawn(round_trip(site, board));
        cx.spawn(async move |this, cx| {
            let outcome = task
                .await
                .unwrap_or_else(|error| Outcome::Failed(error.to_string()));
            this.update(cx, |page, cx| page.apply(generation, outcome, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, generation: u64, outcome: Outcome, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.phase = match outcome {
            Outcome::NoBrowser => Phase::NoBrowser,
            Outcome::SignedOut => Phase::SignedOut,
            Outcome::Failed(reason) => Phase::Failed(reason),
            Outcome::Board(board) => {
                self.set_board(Some(board), cx);
                Phase::Ready
            }
            Outcome::Boards(boards) => match boards.as_slice() {
                [only] => {
                    let id = only.id;
                    self.pick_board(id, cx);
                    return;
                }
                _ => Phase::PickBoard(boards),
            },
        };
        cx.notify();
    }

    fn pick_board(&mut self, id: u64, cx: &mut Context<Self>) {
        let saved = self
            .app
            .read(cx)
            .store
            .set_meta(META_BOARD, &id.to_string());
        if saved.is_err() {
            log::warn!("Jira board choice not saved");
        }
        self.set_board(None, cx);
        self.phase = Phase::Loading;
        self.connect(true, cx);
    }

    fn change_board(&mut self, cx: &mut Context<Self>) {
        let store = &self.app.read(cx).store;
        if store.set_meta(META_BOARD, "").is_err() {
            log::warn!("Jira board choice not cleared");
        }
        self.set_board(None, cx);
        self.connect(false, cx);
    }

    /// Shows the browser on the Jira site and checks every few seconds whether the sign-in
    /// is done. The window hides again once it is.
    fn sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(site) = self.site.clone() else {
            return;
        };
        if !open_sign_in_window(site.clone()) {
            self.phase = Phase::NoBrowser;
            cx.notify();
            return;
        }
        self.phase = Phase::SigningIn;
        self.generation += 1;
        let generation = self.generation;
        let started = Instant::now();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SIGN_IN_POLL).await;
                let waiting = this
                    .update(cx, |page, _| {
                        page.generation == generation && page.phase == Phase::SigningIn
                    })
                    .unwrap_or(false);
                if !waiting {
                    return;
                }
                if started.elapsed() > SIGN_IN_TIMEOUT {
                    finish_sign_in_window();
                    this.update(cx, |page, cx| {
                        page.apply(generation, Outcome::SignedOut, cx)
                    })
                    .ok();
                    return;
                }
                let board = this
                    .update(cx, |page, cx| page.saved_board(cx))
                    .ok()
                    .flatten();
                let outcome = app_base::runtime::handle()
                    .spawn(round_trip(site.clone(), board))
                    .await
                    .unwrap_or(Outcome::SignedOut);
                // Only a loaded board or board list ends the sign-in. Anything else, such as
                // a tab still loading while the browser restarts, is asked again.
                if !matches!(outcome, Outcome::Boards(_) | Outcome::Board(_)) {
                    continue;
                }
                finish_sign_in_window();
                this.update(cx, |page, cx| page.apply(generation, outcome, cx))
                    .ok();
                return;
            }
        })
        .detach();
        cx.notify();
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        finish_sign_in_window();
        self.generation += 1;
        self.phase = Phase::SignedOut;
        cx.notify();
    }
}

/// `TEAMS_JIRA_SITE` from the environment, else from `.env` in the working directory (the
/// repository for `cargo run`), wins and is kept in the store, so later starts need neither.
fn resolve_site(app: &Entity<AppState>, cx: &App) -> Option<String> {
    let store = &app.read(cx).store;
    let configured = std::env::var(SITE_ENV).ok().or_else(|| {
        std::fs::read_to_string(ENV_FILE)
            .ok()
            .and_then(|text| env_file_value(&text, SITE_ENV))
    });
    if let Some(site) = configured.and_then(|value| jira::normalize_site(&value)) {
        if store.set_meta(META_SITE, &site).is_err() {
            log::warn!("Jira site not saved");
        }
        return Some(site);
    }
    store
        .meta(META_SITE)
        .ok()
        .flatten()
        .and_then(|value| jira::normalize_site(&value))
}

/// The value of `key` in `.env` text: `KEY=value` lines, optionally `export`ed or quoted.
fn env_file_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_matches(['"', '\'']).to_owned())
    })
}

async fn round_trip(site: String, board: Option<u64>) -> Outcome {
    let Some(endpoint) = browser_endpoint() else {
        return Outcome::NoBrowser;
    };
    let tab = match JiraTab::open(&endpoint, &site).await {
        Ok(tab) => tab,
        Err(jira::Error::NoBrowser) => return Outcome::NoBrowser,
        Err(error) => return Outcome::Failed(error.to_string()),
    };
    match tab.signed_in().await {
        Ok(true) => {}
        Ok(false) => return Outcome::SignedOut,
        Err(error) => return Outcome::Failed(error.to_string()),
    }
    if let Some(id) = board {
        match tab.board(id).await {
            Ok(board) => return Outcome::Board(board),
            Err(jira::Error::SignedOut) => return Outcome::SignedOut,
            // The saved board is gone or not visible any more: pick again.
            Err(jira::Error::Status(400 | 403 | 404)) => {}
            Err(error) => return Outcome::Failed(error.to_string()),
        }
    }
    match tab.boards().await {
        Ok(boards) => Outcome::Boards(boards),
        Err(jira::Error::SignedOut) => Outcome::SignedOut,
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn browser_endpoint() -> Option<String> {
    crate::linux_browser::cdp_endpoint()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn browser_endpoint() -> Option<String> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_sign_in_window(site: String) -> bool {
    crate::linux_browser::request_side_sign_in(site)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn open_sign_in_window(_site: String) -> bool {
    false
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn finish_sign_in_window() {
    crate::linux_browser::finish_side_sign_in();
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn finish_sign_in_window() {}

fn kind_color(kind: IssueKind) -> Hsla {
    match kind {
        IssueKind::Story => theme::green(),
        IssueKind::Bug => theme::red(),
        IssueKind::Task | IssueKind::Subtask => theme::accent(),
        IssueKind::Other => theme::text_muted(),
    }
}

fn label_chip(label: &str) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(4.))
        .bg(theme::badge_muted())
        .text_size(px(11.))
        .text_color(theme::text_soft())
        .child(label.to_owned())
}

fn days_badge(days: i64) -> Div {
    let color = if days >= STALE_DAYS {
        theme::red_soft()
    } else {
        theme::text_muted()
    };
    div()
        .flex_none()
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(format!("{days}d"))
}

fn card_element(card: &Card, directory: &crate::data::Directory) -> Stateful<Div> {
    let parent = card.parent.as_ref().map(|parent| {
        h_flex()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .size(px(8.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(theme::accent()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(theme::text_soft())
                    .child(format!("{} {}", parent.key, parent.summary)),
            )
    });
    let footer = h_flex()
        .gap(px(8.))
        .items_center()
        .child(
            div()
                .size(px(10.))
                .flex_none()
                .rounded(px(2.))
                .bg(kind_color(card.kind)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(card.key.clone()),
        )
        .children(card.days_in_status.filter(|days| *days > 0).map(days_badge))
        .children(
            card.assignee
                .as_deref()
                .map(|name| person_avatar(directory, None, name, AVATAR_SIZE)),
        );
    h_flex()
        .id(SharedString::from(format!("jira-card-{}", card.key)))
        .flex_none()
        .w_full()
        .h(px(CARD_HEIGHT))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(theme::surface_raised())
        .child(
            div()
                .w(px(STRIPE_WIDTH))
                .h_full()
                .flex_none()
                .bg(kind_color(card.kind)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .p(px(CARD_PADDING))
                .gap(px(6.))
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(SUMMARY_LINE_HEIGHT))
                        .text_color(theme::text())
                        .line_clamp(SUMMARY_LINES)
                        .child(card.summary.clone()),
                )
                .when(!card.labels.is_empty(), |content| {
                    content.child(
                        h_flex()
                            .h(px(LABELS_HEIGHT))
                            .flex_none()
                            .overflow_hidden()
                            .gap(px(4.))
                            .children(card.labels.iter().map(|label| label_chip(label))),
                    )
                })
                .children(parent)
                .child(footer.mt_auto()),
        )
}

/// The columns and the rows of cards that touch the visible part of the board, one row of
/// cards above and below included. `scroll_x` and `scroll_y` grow as the board scrolls.
fn visible_cells(
    column_count: usize,
    viewport: (f32, f32),
    scroll: (f32, f32),
) -> (Range<usize>, Range<usize>) {
    let column_step = COLUMN_WIDTH + COLUMN_GAP;
    let row_step = CARD_HEIGHT + CARD_GAP;
    let (width, height) = viewport;
    let (left, top) = (scroll.0.max(0.), scroll.1.max(0.));
    let first_column = ((left - PAGE_PADDING) / column_step).floor().max(0.) as usize;
    let end_column =
        (((left + width - PAGE_PADDING) / column_step).ceil().max(0.) as usize).min(column_count);
    let cards_top = PAGE_PADDING + COLUMN_HEADER_HEIGHT + COLUMN_INSET;
    let first_row = ((top - cards_top) / row_step).floor().max(0.) as usize;
    let end_row = ((top + height - cards_top) / row_step).ceil().max(0.) as usize + 1;
    (
        first_column.min(end_column)..end_column,
        first_row.saturating_sub(1)..end_row,
    )
}

fn board_size(board: &Board) -> (f32, f32) {
    let columns = board.columns.len() as f32;
    let rows = board
        .columns
        .iter()
        .map(|column| column.cards.len())
        .max()
        .unwrap_or(0) as f32;
    let width = 2. * PAGE_PADDING + columns * COLUMN_WIDTH + (columns - 1.).max(0.) * COLUMN_GAP;
    let height = 2. * PAGE_PADDING
        + COLUMN_HEADER_HEIGHT
        + 2. * COLUMN_INSET
        + rows * (CARD_HEIGHT + CARD_GAP);
    (width, height)
}

fn column_header(column: &Column) -> Div {
    let over_limit = column.over_limit();
    let count = match column.max {
        Some(max) => format!("{} / {max}", column.cards.len()),
        None => column.cards.len().to_string(),
    };
    let header_color = if over_limit {
        theme::red_soft()
    } else {
        theme::text_muted()
    };
    h_flex()
        .w(px(COLUMN_WIDTH))
        .h(px(COLUMN_HEADER_HEIGHT))
        .px(px(12.))
        .gap(px(8.))
        .items_center()
        .rounded(px(10.))
        .bg(if over_limit {
            theme::red_tint()
        } else {
            theme::surface_raised()
        })
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(column.name.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(header_color)
                .child(count),
        )
}

fn board_kind_label(kind: &str) -> Option<String> {
    match kind {
        "kanban" => Some(tr("jira.page.kind_kanban")),
        "scrum" => Some(tr("jira.page.kind_scrum")),
        "simple" => Some(tr("jira.page.kind_simple")),
        _ => None,
    }
}

fn board_tile(board: &BoardSummary, cx: &mut Context<JiraPage>) -> Stateful<Div> {
    let id = board.id;
    let project = board.location.as_ref().and_then(|location| {
        match (&location.project_key, &location.project_name) {
            (Some(key), Some(name)) => Some(format!("{key} · {name}")),
            (Some(key), None) => Some(key.clone()),
            (None, name) => name.clone(),
        }
    });
    v_flex()
        .id(SharedString::from(format!("jira-board-{id}")))
        .w(px(TILE_WIDTH))
        .h(px(TILE_HEIGHT))
        .flex_none()
        .p(px(14.))
        .gap(px(8.))
        .rounded(px(10.))
        .bg(theme::surface_raised())
        .cursor_pointer()
        .hover(|tile| tile.bg(theme::row_hover()))
        .on_click(cx.listener(move |this, _, _, cx| this.pick_board(id, cx)))
        .child(
            h_flex()
                .gap(px(10.))
                .items_start()
                .child(
                    div()
                        .size(px(28.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.))
                        .bg(theme::accent_soft())
                        .child(icon(IconName::LayoutGrid, 16., theme::accent_text())),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .line_clamp(2)
                        .child(board.name.clone()),
                ),
        )
        .child(
            div()
                .mt_auto()
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(
                    [board_kind_label(&board.kind), project]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · "),
                ),
        )
}

fn notice(title: String, hint: Option<String>) -> Div {
    v_flex()
        .max_w(px(NOTICE_WIDTH))
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .children(hint.map(|hint| {
            div()
                .text_size(px(13.))
                .text_center()
                .text_color(theme::text_muted())
                .child(hint)
        }))
}

fn centered(content: impl IntoElement) -> Div {
    v_flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .p(px(PAGE_PADDING))
        .child(content)
}

impl JiraPage {
    /// One scroller for the whole board. A scroll redraws the page, which builds only the
    /// cards on screen; the column headers stay at the top while the cards scroll under them.
    fn board_view(&self, window: &Window, cx: &App) -> AnyElement {
        let Some(board) = &self.board else {
            return centered(notice(tr("jira.page.loading"), None)).into_any_element();
        };
        let directory = &self.app.read(cx).directory;
        let shown = self.scroll.bounds().size;
        let viewport = if shown.width > px(0.) && shown.height > px(0.) {
            shown
        } else {
            window.viewport_size()
        };
        let viewport = (f32::from(viewport.width), f32::from(viewport.height));
        let offset = self.scroll.offset();
        let scrolled = (-f32::from(offset.x), -f32::from(offset.y));
        let (columns, rows) = visible_cells(board.columns.len(), viewport, scrolled);
        let (width, height) = board_size(board);
        let height = height.max(viewport.1);
        let header_top = scrolled.1.max(PAGE_PADDING);
        let cards_top = PAGE_PADDING + COLUMN_HEADER_HEIGHT + COLUMN_INSET;
        let mut layer = div().relative().w(px(width)).h(px(height));
        for index in columns {
            let column = &board.columns[index];
            let left = PAGE_PADDING + index as f32 * (COLUMN_WIDTH + COLUMN_GAP);
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(PAGE_PADDING))
                    .w(px(COLUMN_WIDTH))
                    .h(px(height - 2. * PAGE_PADDING))
                    .rounded(px(10.))
                    .bg(theme::row_hover()),
            );
            if column.cards.is_empty() {
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(left + 12.))
                        .top(px(cards_top + 4.))
                        .text_size(px(12.))
                        .text_color(theme::text_faint())
                        .child(tr("jira.page.empty_column")),
                );
            }
            let end = rows.end.min(column.cards.len());
            for row in rows.start.min(end)..end {
                layer = layer.child(
                    div()
                        .absolute()
                        .left(px(left + COLUMN_INSET))
                        .top(px(cards_top + row as f32 * (CARD_HEIGHT + CARD_GAP)))
                        .w(px(COLUMN_WIDTH - 2. * COLUMN_INSET))
                        .child(card_element(&column.cards[row], directory)),
                );
            }
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top(px(header_top))
                    .rounded(px(10.))
                    .bg(theme::surface())
                    .child(column_header(column)),
            );
        }
        div()
            .id("jira-board")
            .debug_selector(|| JIRA_BOARD_TAG.into())
            .flex_1()
            .min_h_0()
            .w_full()
            .track_scroll(&self.scroll)
            .overflow_scroll()
            .restrict_scroll_to_axis()
            .child(layer)
            .into_any_element()
    }

    fn board_picker(
        &self,
        boards: &[BoardSummary],
        site: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = boards.len().to_string();
        v_flex()
            .id("jira-board-picker")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .restrict_scroll_to_axis()
            .p(px(PAGE_PADDING))
            .gap(px(16.))
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(tr("jira.page.pick_board")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(theme::text_muted())
                            .child(tr_with(
                                "jira.page.pick_board_hint",
                                &[("count", &count), ("site", site)],
                            )),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .gap(px(TILE_GAP))
                    .children(boards.iter().map(|board| board_tile(board, cx))),
            )
            .into_any_element()
    }

    fn body(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let site = self.site.clone().unwrap_or_default();
        match &self.phase {
            Phase::Demo | Phase::Ready => self.board_view(window, cx),
            Phase::NoSite => centered(notice(
                tr("jira.page.no_site"),
                Some(tr_with("jira.page.no_site_hint", &[("variable", SITE_ENV)])),
            ))
            .into_any_element(),
            Phase::NoBrowser => centered(notice(
                tr("jira.page.no_browser"),
                Some(tr("jira.page.no_browser_hint")),
            ))
            .into_any_element(),
            Phase::Checking | Phase::Loading => {
                centered(notice(tr("jira.page.loading"), Some(site))).into_any_element()
            }
            Phase::SignedOut => centered(
                notice(
                    tr("jira.page.signed_out"),
                    Some(tr_with("jira.page.signed_out_hint", &[("site", &site)])),
                )
                .child(
                    Button::new("jira-sign-in")
                        .label(tr("jira.page.sign_in"))
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx))),
                ),
            )
            .into_any_element(),
            Phase::SigningIn => centered(
                notice(
                    tr("jira.page.signing_in"),
                    Some(tr("jira.page.signing_in_hint")),
                )
                .child(
                    Button::new("jira-sign-in-cancel")
                        .label(tr("common.cancel"))
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_sign_in(cx))),
                ),
            )
            .into_any_element(),
            Phase::PickBoard(boards) => self.board_picker(boards, &site, cx),
            Phase::Failed(reason) => centered(
                notice(tr("jira.page.failed"), Some(reason.clone())).child(
                    Button::new("jira-retry")
                        .label(tr("common.retry"))
                        .on_click(cx.listener(|this, _, _, cx| this.connect(false, cx))),
                ),
            )
            .into_any_element(),
        }
    }
}

impl Render for JiraPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.phase == Phase::Ready;
        let header = h_flex()
            .h(px(HEADER_HEIGHT))
            .flex_none()
            .px(px(PAGE_PADDING))
            .gap(px(10.))
            .items_center()
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(tr("rail.jira")),
            )
            .children(self.board.as_ref().map(|board| {
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(theme::text_muted())
                    .child(board.name.clone())
            }))
            .when(ready, |header| {
                header
                    .child(
                        Button::new("jira-change-board")
                            .label(tr("jira.page.change_board"))
                            .on_click(cx.listener(|this, _, _, cx| this.change_board(cx))),
                    )
                    .child(
                        Button::new("jira-refresh")
                            .label(tr("jira.page.refresh"))
                            .on_click(cx.listener(|this, _, _, cx| this.connect(true, cx))),
                    )
            });
        let body = self.body(window, cx);
        v_flex()
            .debug_selector(|| "shell/islands/main".into())
            .flex_1()
            .w_full()
            .min_w_0()
            .h_full()
            .rounded(px(10.))
            .bg(theme::surface())
            .overflow_hidden()
            .child(header)
            .child(div().w_full().h(px(1.)).flex_none().bg(theme::border()))
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CARD_GAP, CARD_HEIGHT, COLUMN_GAP, COLUMN_WIDTH, PAGE_PADDING, env_file_value,
        visible_cells,
    };

    #[test]
    fn only_columns_and_rows_on_screen_are_built() {
        let (columns, rows) = visible_cells(8, (1000., 600.), (0., 0.));
        assert_eq!(columns.start, 0);
        assert_eq!(columns.end, 4);
        assert_eq!(rows.start, 0);
        assert!(rows.end <= 6);
        let column_step = COLUMN_WIDTH + COLUMN_GAP;
        let row_step = CARD_HEIGHT + CARD_GAP;
        let (columns, rows) = visible_cells(
            8,
            (1000., 600.),
            (PAGE_PADDING + 4. * column_step, 20. * row_step),
        );
        assert_eq!(columns.start, 4);
        assert_eq!(columns.end, 8);
        assert!(rows.start >= 18 && rows.start <= 20);
        assert!(rows.end - rows.start <= 7);
    }

    #[test]
    fn a_board_narrower_than_the_window_builds_every_column() {
        let (columns, _) = visible_cells(3, (2000., 600.), (0., 0.));
        assert_eq!(columns, 0..3);
        let (columns, _) = visible_cells(0, (2000., 600.), (0., 0.));
        assert!(columns.is_empty());
    }

    #[test]
    fn env_file_values_are_read_plain_quoted_or_exported() {
        let text = "# Jira\nOTHER=1\nTEAMS_JIRA_SITE=example.atlassian.net\n";
        let site = Some("example.atlassian.net".to_owned());
        assert_eq!(env_file_value(text, "TEAMS_JIRA_SITE"), site);
        assert_eq!(
            env_file_value(
                "export TEAMS_JIRA_SITE=\"example.atlassian.net\"",
                "TEAMS_JIRA_SITE"
            ),
            site
        );
        assert_eq!(
            env_file_value("# TEAMS_JIRA_SITE=x", "TEAMS_JIRA_SITE"),
            None
        );
        assert_eq!(
            env_file_value("TEAMS_JIRA_SITES=x", "TEAMS_JIRA_SITE"),
            None
        );
    }
}
