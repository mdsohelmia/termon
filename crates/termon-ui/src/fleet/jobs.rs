//! The Fleet page's jobs: a column of the open thread's job and past ones,
//! and a view of one past job with its report and audit.

use std::collections::HashSet;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    notification::Notification,
    scroll::ScrollableElement as _,
    text::TextView,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, ClipboardItem, Context, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, prelude::FluentBuilder as _,
    px,
};
use termon_core::{AuditOutcome, AuditRow, Job, JobId, JobStatus};
use time::OffsetDateTime;

use crate::theme::colors::colors;
use crate::theme::tokens::{RADIUS_SM, RADIUS_XS};

/// The jobs column's width.
const COLUMN_WIDTH: f32 = 220.;

/// How often running jobs (in the list, or on show) are loaded again.
const POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// What an interrupted job says.
const INTERRUPTED: &str = "Interrupted: Termon quit while it ran";

pub(crate) enum JobsEvent {
    /// Show this past job.
    Open(JobId),
    /// Back to the open thread.
    Thread,
}

/// The jobs column: the page's open thread first, then past jobs, newest
/// first.
pub(crate) struct JobsList {
    jobs: Vec<Job>,
    /// The open thread's job.
    current: Option<JobId>,
    /// The past job on show.
    selected: Option<JobId>,
    _load: Option<Task<()>>,
    /// Lists the jobs again in a while, while a past job is running.
    _poll: Option<Task<()>>,
}

impl EventEmitter<JobsEvent> for JobsList {}

impl JobsList {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        let mut list = Self {
            jobs: Vec::new(),
            current: None,
            selected: None,
            _load: None,
            _poll: None,
        };
        list.reload(cx);
        list
    }

    /// Loads the jobs again; then, while a past job is running, every
    /// [`POLL`] until none is.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        let list = crate::core(cx).fleet_jobs().list();
        self._load = Some(cx.spawn(async move |this, cx| {
            let jobs = list.await;
            let _ = this.update(cx, |this, cx| {
                match jobs {
                    Ok(jobs) if jobs != this.jobs => {
                        this.jobs = jobs;
                        cx.notify();
                    }
                    Ok(_) => {}
                    Err(error) => tracing::warn!(%error, "couldn't list fleet jobs"),
                }
                this.poll(cx);
            });
        }));
    }

    /// Lists the jobs again after [`POLL`] if a past job is running: its
    /// audit grows, and it ends, with nothing else to say so. The open
    /// thread's job doesn't count: what it shows changes only with the
    /// panel's own events, which list the jobs again already.
    fn poll(&mut self, cx: &mut Context<Self>) {
        let running = self
            .jobs
            .iter()
            .any(|job| job.status == JobStatus::Running && Some(job.id) != self.current);
        self._poll = running.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(POLL).await;
                let _ = this.update(cx, |this, cx| this.reload(cx));
            })
        });
    }

    pub(crate) fn set_current(&mut self, job: Option<JobId>, cx: &mut Context<Self>) {
        self.current = job;
        cx.notify();
    }

    pub(crate) fn set_selected(&mut self, job: Option<JobId>, cx: &mut Context<Self>) {
        self.selected = job;
        cx.notify();
    }

    /// The past jobs shown. A job that kept nothing (no audit, no report)
    /// isn't: a thread opened and closed without a word leaves no job.
    fn past(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|job| {
            Some(job.id) != self.current
                && (job.status == JobStatus::Running || job.audit_count > 0 || job.has_report)
        })
    }

    /// The jobs shown, in order.
    #[cfg(test)]
    pub(crate) fn listed(&self) -> Vec<JobId> {
        self.current
            .into_iter()
            .chain(self.past().map(|job| job.id))
            .collect()
    }

    /// Asks, then deletes every job that isn't running.
    fn clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Clear fleet history?")
                .description(
                    "Every past job, its report and its audit are deleted. The open \
                     thread's job stays. This can’t be undone.",
                )
                .confirm()
                .ok_text("Clear")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let clear = crate::core(cx).fleet_jobs().clear_ended();
                    let this = this.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let cleared = clear.await;
                            cx.update(|window, cx| {
                                if let Err(error) = cleared {
                                    window.push_notification(
                                        Notification::error(format!(
                                            "Couldn’t clear the history. {error}"
                                        )),
                                        cx,
                                    );
                                }
                                let _ = this.update(cx, |this, cx| {
                                    if this.selected.is_some() {
                                        cx.emit(JobsEvent::Thread);
                                    }
                                    this.reload(cx);
                                });
                            })
                            .ok();
                        })
                        .detach();
                    true
                })
        });
    }

    fn render_row(&self, job: &Job, now: OffsetDateTime, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let id = job.id;
        let interrupted = job.status == JobStatus::Interrupted;
        let ago = ago((now - job.ended_at.unwrap_or(job.started_at)).whole_seconds());
        let status = if interrupted {
            ago
        } else {
            format!("{} · {ago}", job.status.as_str())
        };
        row(id, self.selected == Some(id), cx)
            .test_support()
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(JobsEvent::Open(id))))
            .child(
                labelled(format!("fleet-job-title-{id}"), job.title.clone())
                    .test_support()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_sm()
                    .text_color(c.fg),
            )
            .child(
                labelled(format!("fleet-job-status-{id}"), status)
                    .test_support()
                    .text_xs()
                    .text_color(c.muted),
            )
            .when(interrupted, |this| {
                this.child(
                    labelled(format!("fleet-job-interrupted-{id}"), INTERRUPTED)
                        .test_support()
                        .text_xs()
                        .text_color(c.warn),
                )
            })
            .into_any_element()
    }

    fn render_current(&self, id: JobId, cx: &mut Context<Self>) -> AnyElement {
        let c = colors(cx);
        let title = self
            .jobs
            .iter()
            .find(|job| job.id == id)
            .map(|job| job.title.clone());
        row(id, self.selected.is_none(), cx)
            .test_support()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(JobsEvent::Thread)))
            .child(
                h_flex()
                    .gap_1p5()
                    .child(div().size(px(6.)).rounded_full().bg(c.success))
                    .child(
                        labelled(format!("fleet-job-current-{id}"), "Current thread")
                            .test_support()
                            .text_sm()
                            .text_color(c.fg),
                    ),
            )
            .children(title.map(|title| one_line(title).text_xs().text_color(c.muted)))
            .into_any_element()
    }
}

/// A job's row in the column.
fn row(id: JobId, selected: bool, cx: &App) -> gpui_kit::Stateful<gpui_kit::Div> {
    let c = colors(cx);
    v_flex()
        .id(SharedString::from(format!("fleet-job-{id}")))
        .px_2()
        .py_1p5()
        .gap_0p5()
        .rounded(RADIUS_SM)
        .cursor_pointer()
        .when(selected, |this| this.bg(c.veil))
        .hover(|s| s.bg(c.veil))
}

/// `text` carried as its label too, for screen readers and tests.
fn labelled(id: String, text: impl Into<SharedString>) -> gpui_kit::Stateful<gpui_kit::Div> {
    let text = text.into();
    div()
        .id(SharedString::from(id))
        .aria_label(text.clone())
        .child(text)
}

/// `text` on one line, cut with an ellipsis.
fn one_line(text: impl Into<SharedString>) -> gpui_kit::Div {
    div()
        .min_w_0()
        .whitespace_nowrap()
        .overflow_hidden()
        .text_ellipsis()
        .child(text.into())
}

/// `just now`, `5m ago`, `3h ago`, `2d ago`.
fn ago(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => "just now".into(),
        s if s < 3_600 => format!("{}m ago", s / 60),
        s if s < 86_400 => format!("{}h ago", s / 3_600),
        s => format!("{}d ago", s / 86_400),
    }
}

impl Render for JobsList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let now = OffsetDateTime::now_utc();
        let current = self.current.map(|id| self.render_current(id, cx));
        let past: Vec<Job> = self.past().cloned().collect();
        let rows: Vec<AnyElement> = past
            .iter()
            .map(|job| self.render_row(job, now, cx))
            .collect();
        let empty = past.iter().all(|job| job.status == JobStatus::Running);
        v_flex()
            .id("fleet-jobs")
            .test_support()
            .w(px(COLUMN_WIDTH))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(c.divider)
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.muted)
                    .child("Jobs"),
            )
            .child(
                v_flex()
                    .id("fleet-jobs-list")
                    .flex_1()
                    .min_h_0()
                    .px_1()
                    .gap_0p5()
                    .overflow_y_scrollbar()
                    .children(current)
                    .children(rows)
                    .when(empty && self.current.is_none(), |this| {
                        this.child(
                            div()
                                .px_2()
                                .text_xs()
                                .text_color(c.muted)
                                .child("Fleet threads are kept here."),
                        )
                    }),
            )
            .child(
                div().flex_none().p_2().child(
                    Button::new("fleet-jobs-clear")
                        .ghost()
                        .small()
                        .label("Clear history")
                        .disabled(empty)
                        .tooltip("Delete every past job and its audit")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.clear_history(window, cx)),
                        ),
                ),
            )
    }
}

pub(crate) enum JobViewEvent {
    /// Back to the open thread.
    Back,
    /// The job was deleted.
    Deleted,
}

/// One past job: its header, report and audit.
pub(crate) struct JobView {
    id: JobId,
    /// The job and its audit once loaded, or why it couldn't be.
    loaded: Option<Result<(Job, Vec<AuditRow>), String>>,
    /// Audit rows showing their output.
    open_rows: HashSet<usize>,
    _load: Option<Task<()>>,
    /// Loads the job again in a while, while it's running.
    _poll: Option<Task<()>>,
}

impl EventEmitter<JobViewEvent> for JobView {}

impl JobView {
    pub(crate) fn new(id: JobId, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            id,
            loaded: None,
            open_rows: HashSet::new(),
            _load: None,
            _poll: None,
        };
        view.load(cx);
        view
    }

    /// Loads the job; then, while it's running, again every [`POLL`].
    fn load(&mut self, cx: &mut Context<Self>) {
        let load = crate::core(cx).fleet_jobs().load(self.id);
        self._load = Some(cx.spawn(async move |this, cx| {
            let loaded = load.await.map_err(|error| error.to_string());
            let _ = this.update(cx, |this, cx| {
                let running = matches!(&loaded, Ok((job, _)) if job.status == JobStatus::Running);
                if this.loaded.as_ref() != Some(&loaded) {
                    this.loaded = Some(loaded);
                    cx.notify();
                }
                this._poll = running.then(|| {
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(POLL).await;
                        let _ = this.update(cx, |this, cx| this.load(cx));
                    })
                });
            });
        }));
    }

    /// The job, once loaded.
    #[cfg(test)]
    pub(crate) fn loaded_id(&self) -> Option<JobId> {
        matches!(self.loaded, Some(Ok(_))).then_some(self.id)
    }

    fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.open_rows.remove(&index) {
            self.open_rows.insert(index);
        }
        cx.notify();
    }

    /// Copies the job as Markdown.
    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let markdown = crate::core(cx).fleet_jobs().markdown(self.id);
        cx.spawn_in(window, async move |_, cx| {
            let markdown = markdown.await;
            cx.update(|window, cx| match markdown {
                Ok(markdown) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(markdown));
                    window.push_notification(Notification::success("Job copied as Markdown."), cx);
                }
                Err(error) => window.push_notification(
                    Notification::error(format!("Couldn’t copy the job. {error}")),
                    cx,
                ),
            })
            .ok();
        })
        .detach();
    }

    /// Asks, then deletes the job and its audit.
    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok((job, _))) = &self.loaded else {
            return;
        };
        let (id, title) = (self.id, job.title.clone());
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title(SharedString::from(format!("Delete job “{title}”?")))
                .description("Its report and audit are deleted too. This can’t be undone.")
                .confirm()
                .ok_text("Delete job")
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let delete = crate::core(cx).fleet_jobs().delete(id);
                    let this = this.clone();
                    window
                        .spawn(cx, async move |cx| {
                            let deleted = delete.await;
                            cx.update(|window, cx| match deleted {
                                Ok(()) => {
                                    let _ = this.update(cx, |_, cx| cx.emit(JobViewEvent::Deleted));
                                }
                                Err(error) => window.push_notification(
                                    Notification::error(format!(
                                        "Couldn’t delete the job. {error}"
                                    )),
                                    cx,
                                ),
                            })
                            .ok();
                        })
                        .detach();
                    true
                })
        });
    }

    fn render_header(&self, job: &Job, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let mut facts = vec![job.scope.clone(), job.status.as_str().to_owned()];
        let mut started = format!("started {}", when(job.started_at));
        if let Some(ended) = job.ended_at {
            started.push_str(&format!(
                ", {}",
                took((ended - job.started_at).whole_seconds())
            ));
        }
        facts.push(started);
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_base()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .child(job.title.clone()),
            )
            .child(
                div()
                    .id("fleet-job-facts")
                    .test_support()
                    .text_xs()
                    .text_color(c.muted)
                    .child(facts.join(" · ")),
            )
            .when(job.bypass, |this| {
                this.child(
                    div()
                        .id("fleet-job-bypass")
                        .test_support()
                        .text_xs()
                        .text_color(c.danger)
                        .child("Bypass permissions was on in this thread."),
                )
            })
            .when(job.status == JobStatus::Interrupted, |this| {
                this.child(
                    labelled("fleet-job-view-interrupted".into(), INTERRUPTED)
                        .test_support()
                        .text_xs()
                        .text_color(c.warn),
                )
            })
            .child(
                h_flex()
                    .pt_1()
                    .gap_2()
                    .child(
                        Button::new("fleet-job-copy")
                            .small()
                            .label("Copy as Markdown")
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    )
                    .child(
                        Button::new("fleet-job-delete")
                            .small()
                            .danger()
                            .label("Delete")
                            // The running job is still being written.
                            .disabled(job.status == JobStatus::Running)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("fleet-job-back")
                            .small()
                            .ghost()
                            .label("Back to thread")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(JobViewEvent::Back))),
                    ),
            )
    }

    fn render_audit(&self, rows: &[AuditRow], cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let mono = cx.theme().mono_font_family.clone();
        let items: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let open = self.open_rows.contains(&index);
                let color = outcome_color(row.outcome, cx);
                let exit = row
                    .exit_status
                    .map_or_else(|| "—".to_owned(), |status| status.to_string());
                v_flex()
                    .child(
                        h_flex()
                            .id(SharedString::from(format!("fleet-audit-row-{index}")))
                            .test_support()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(RADIUS_XS)
                            .text_xs()
                            .cursor_pointer()
                            .hover(|s| s.bg(c.veil))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_row(index, cx)))
                            .child(div().flex_none().text_color(c.muted).child(clock(row.at)))
                            .child(
                                one_line(row.host_name.clone().unwrap_or_else(|| "—".into()))
                                    .w(px(90.))
                                    .flex_none()
                                    .text_color(c.fg),
                            )
                            .child(
                                div()
                                    .w(px(56.))
                                    .flex_none()
                                    .text_color(c.muted)
                                    .child(row.kind.as_str()),
                            )
                            .child(
                                one_line(row.command.clone())
                                    .flex_1()
                                    .font_family(mono.clone())
                                    .text_color(c.fg),
                            )
                            .child(div().flex_none().text_color(c.muted).child(exit))
                            .child(
                                div()
                                    .w(px(72.))
                                    .flex_none()
                                    .text_color(color)
                                    .child(row.outcome.as_str()),
                            ),
                    )
                    .when(open, |this| {
                        let output: SharedString = row
                            .output_head
                            .clone()
                            .filter(|output| !output.trim().is_empty())
                            .unwrap_or_else(|| "No output.".into())
                            .into();
                        this.child(
                            labelled(format!("fleet-audit-output-{index}"), output)
                                .test_support()
                                .mx_2()
                                .mb_1()
                                .px_2()
                                .py_1()
                                .rounded(RADIUS_XS)
                                .bg(c.surface)
                                .font_family(mono.clone())
                                .text_xs()
                                .text_color(c.fg)
                                .whitespace_normal(),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.fg)
                    .child("Audit"),
            )
            .when(rows.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(c.muted)
                        .child("Nothing was run."),
                )
            })
            .children(items)
    }
}

/// Ok and denied are routine; the rest want a look.
fn outcome_color(outcome: AuditOutcome, cx: &App) -> Hsla {
    let c = colors(cx);
    match outcome {
        AuditOutcome::Ok | AuditOutcome::Denied => c.muted,
        AuditOutcome::Failed | AuditOutcome::Refused | AuditOutcome::Interrupted => c.warn,
    }
}

/// `Today 14:02`, in local time.
fn when(at: OffsetDateTime) -> String {
    crate::files::short_date(at.into())
}

/// `14:02:31`, in local time.
fn clock(at: OffsetDateTime) -> String {
    let zone = jiff::tz::TimeZone::system();
    jiff::Timestamp::from_second(at.unix_timestamp())
        .map(|at| at.to_zoned(zone).strftime("%H:%M:%S").to_string())
        .unwrap_or_default()
}

/// `40 s`, `31 min`, `2 h 5 min`.
fn took(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => format!("{s} s"),
        s if s < 3_600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3_600, s % 3_600 / 60),
    }
}

impl Render for JobView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors(cx);
        let body: Vec<AnyElement> = match &self.loaded {
            None => vec![],
            Some(Err(error)) => vec![
                div()
                    .text_xs()
                    .text_color(c.danger)
                    .child(format!("Couldn’t load the job. {error}"))
                    .into_any_element(),
            ],
            Some(Ok((job, rows))) => {
                let report = match job.report_md.as_deref().map(str::trim) {
                    Some(report) if !report.is_empty() => div()
                        .id("fleet-job-report")
                        .test_support()
                        .aria_label(SharedString::from(report.to_owned()))
                        .text_sm()
                        .child(TextView::markdown(
                            "fleet-job-report-text",
                            report.to_owned(),
                        ))
                        .into_any_element(),
                    _ => labelled("fleet-job-no-report".into(), "No report.")
                        .test_support()
                        .text_sm()
                        .text_color(c.muted)
                        .into_any_element(),
                };
                vec![
                    self.render_header(job, cx).into_any_element(),
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(c.divider)
                        .child(report)
                        .into_any_element(),
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(c.divider)
                        .child(self.render_audit(rows, cx))
                        .into_any_element(),
                ]
            }
        };
        div()
            .id("fleet-job-view")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                v_flex()
                    .id("fleet-job-scroll")
                    .size_full()
                    .p_4()
                    .gap_3()
                    .overflow_y_scrollbar()
                    .children(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_plainly() {
        assert_eq!(ago(30), "just now");
        assert_eq!(ago(300), "5m ago");
        assert_eq!(ago(3 * 3_600), "3h ago");
        assert_eq!(ago(2 * 86_400), "2d ago");
        assert_eq!(took(40), "40 s");
        assert_eq!(took(31 * 60), "31 min");
        assert_eq!(took(2 * 3_600 + 5 * 60), "2 h 5 min");
    }
}
