//! The strip under the terminal with the server's CPU, memory, load, disk
//! and network; clicking it opens the detail panel (every disk and
//! interface, uptime, the busiest processes, five-minute sparklines).
//! [`LiveStats`] shares the latest figures per host with the host list.

use std::collections::{HashMap, VecDeque};

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, ClickEvent, Context, Entity, EntityId, Global, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use termon_core::{ServerStats, StatsUpdate};
use termon_hosts::HostId;

use crate::files::human_size;
use crate::theme::colors::colors;

/// Five minutes of two-second samples.
const HISTORY_LEN: usize = 150;

/// What the bar knows.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) enum StatsState {
    /// Connected, no sample yet (or reconnecting).
    #[default]
    Waiting,
    Shown(ServerStats),
    Unsupported,
    Off,
}

impl StatsState {
    pub(super) fn update(&mut self, update: StatsUpdate) {
        *self = match update {
            StatsUpdate::Sample(new) => match &*self {
                // Keep the last rates until the second sample has new ones,
                // so a restarted loop doesn't blank them.
                StatsState::Shown(old) if new.cpu.is_none() => StatsState::Shown(ServerStats {
                    cpu: old.cpu,
                    traffic: old.traffic,
                    interfaces: old.interfaces.clone(),
                    disk: new.disk.or(old.disk),
                    ..new
                }),
                _ => StatsState::Shown(new),
            },
            StatsUpdate::Unsupported => StatsState::Unsupported,
            StatsUpdate::Off => StatsState::Off,
        };
    }

    pub(super) fn shown(&self) -> Option<&ServerStats> {
        match self {
            StatsState::Shown(stats) => Some(stats),
            _ => None,
        }
    }
}

/// One point of the sparklines.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Point {
    cpu: Option<f32>,
    memory: Option<f32>,
    received: Option<f64>,
    sent: Option<f64>,
}

/// The last five minutes, oldest first.
#[derive(Debug, Clone, Default)]
pub(super) struct History(VecDeque<Point>);

impl History {
    pub(super) fn push(&mut self, stats: &ServerStats) {
        if self.0.len() == HISTORY_LEN {
            self.0.pop_front();
        }
        self.0.push_back(Point {
            cpu: stats.cpu,
            memory: stats.memory.map(|m| m.percent()),
            received: stats.traffic.map(|t| t.received),
            sent: stats.traffic.map(|t| t.sent),
        });
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    fn series(&self, pick: impl Fn(&Point) -> Option<f64>) -> Vec<Option<f64>> {
        self.0.iter().map(pick).collect()
    }
}

/// "1.2 MB/s"; "0 B/s" when idle.
pub(super) fn rate(bytes_per_second: f64) -> String {
    format!("{}/s", human_size(bytes_per_second.max(0.0).round() as u64))
}

/// "7%", "100%".
pub(super) fn percent(value: f32) -> String {
    format!("{:.0}%", value.clamp(0.0, 100.0))
}

/// "3 d 4 h", "5 h 12 min", "8 min".
pub(super) fn duration(seconds: f64) -> String {
    let minutes = (seconds.max(0.0) / 60.0) as u64;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min")
    }
}

/// How worried to look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Calm,
    Warning,
    Danger,
}

fn level_of(value: f32, warn: f32, danger: f32) -> Level {
    if value >= danger {
        Level::Danger
    } else if value >= warn {
        Level::Warning
    } else {
        Level::Calm
    }
}

fn cpu_level(v: f32) -> Level {
    level_of(v, 70.0, 90.0)
}

fn space_level(v: f32) -> Level {
    level_of(v, 80.0, 90.0)
}

/// Load per CPU: over 1 means work is waiting.
fn load_level(load: f32, cores: Option<u32>) -> Level {
    let per_core = load / cores.unwrap_or(1).max(1) as f32;
    level_of(per_core, 1.0, 2.0)
}

/// The worst of CPU, memory and the root disk.
pub(crate) fn health(stats: &ServerStats) -> Level {
    [
        stats.cpu.map(cpu_level),
        stats.memory.map(|m| space_level(m.percent())),
        stats.disk.map(|d| space_level(d.percent())),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(Level::Calm)
}

pub(crate) fn level_color(level: Level, cx: &App) -> Hsla {
    match level {
        Level::Calm => cx.theme().success,
        Level::Warning => cx.theme().warning,
        Level::Danger => cx.theme().danger,
    }
}

fn text_color(level: Level, cx: &App) -> Hsla {
    match level {
        Level::Calm => colors(cx).muted,
        level => level_color(level, cx),
    }
}

/// "CPU 12% · RAM 40% · Disk 30%", for host cards and tooltips.
pub(crate) fn summary(stats: &ServerStats) -> String {
    let mut parts = Vec::new();
    if let Some(cpu) = stats.cpu {
        parts.push(format!("CPU {}", percent(cpu)));
    }
    if let Some(memory) = stats.memory {
        parts.push(format!("RAM {}", percent(memory.percent())));
    }
    if let Some(disk) = stats.disk {
        parts.push(format!("Disk {}", percent(disk.percent())));
    }
    parts.join(" · ")
}

fn item(
    id: &'static str,
    icon: IconName,
    text: String,
    color: Hsla,
    tooltip: SharedString,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .gap_1()
        .text_color(color)
        .child(Icon::new(icon).xsmall())
        .child(text)
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
}

/// The bar, or `None` when stats are turned off. Clicking it calls
/// `on_toggle`.
pub(super) fn render(
    state: &StatsState,
    open: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Option<impl IntoElement> {
    let c = colors(cx);
    let bar = h_flex()
        .id("stats-bar")
        .test_support()
        .h(px(24.))
        .flex_none()
        .px_3()
        .gap_4()
        .border_t_1()
        .border_color(c.divider)
        .bg(c.bg)
        .text_xs()
        .text_color(c.muted)
        .font_family(cx.theme().mono_font_family.clone());
    let dash = || "—".to_owned();
    Some(match state {
        StatsState::Off => return None,
        StatsState::Unsupported => bar.child(
            div()
                .id("stats-unsupported")
                .test_support()
                .child("Server stats need a Linux server"),
        ),
        StatsState::Waiting | StatsState::Shown(_) => {
            let empty = ServerStats::default();
            let stats = state.shown().unwrap_or(&empty);
            let cpu = item(
                "stats-cpu",
                IconName::Cpu,
                format!("CPU {}", stats.cpu.map(percent).unwrap_or_else(dash)),
                stats.cpu.map_or(c.muted, |v| text_color(cpu_level(v), cx)),
                "CPU in use, all cores".into(),
            );
            let memory = item(
                "stats-memory",
                IconName::MemoryStick,
                format!(
                    "RAM {}",
                    stats
                        .memory
                        .map(|m| percent(m.percent()))
                        .unwrap_or_else(dash)
                ),
                stats
                    .memory
                    .map_or(c.muted, |m| text_color(space_level(m.percent()), cx)),
                match stats.memory {
                    Some(m) => format!(
                        "{} of {} memory in use",
                        human_size(m.used),
                        human_size(m.total)
                    )
                    .into(),
                    None => "Memory in use".into(),
                },
            );
            let load = item(
                "stats-load",
                IconName::ChartPie,
                format!(
                    "Load {}",
                    stats
                        .load
                        .map(|l| format!("{:.2}", l.averages[0]))
                        .unwrap_or_else(dash)
                ),
                stats.load.map_or(c.muted, |l| {
                    text_color(load_level(l.averages[0], l.cores), cx)
                }),
                match stats.load.and_then(|l| l.cores) {
                    Some(1) => "Load average over 1 minute, 1 CPU".into(),
                    Some(n) => format!("Load average over 1 minute, {n} CPUs").into(),
                    None => "Load average over 1 minute".into(),
                },
            );
            let disk = item(
                "stats-disk",
                IconName::HardDrive,
                format!(
                    "Disk {}",
                    stats
                        .disk
                        .map(|d| percent(d.percent()))
                        .unwrap_or_else(dash)
                ),
                stats
                    .disk
                    .map_or(c.muted, |d| text_color(space_level(d.percent()), cx)),
                match stats.disk {
                    Some(d) => {
                        format!("{} of {} used on /", human_size(d.used), human_size(d.size)).into()
                    }
                    None => "Space used on /".into(),
                },
            );
            let (down, up) = match stats.traffic {
                Some(t) => (rate(t.received), rate(t.sent)),
                None => (dash(), dash()),
            };
            bar.cursor_pointer()
                .hover({
                    let hover = cx.theme().list_hover;
                    move |style| style.bg(hover)
                })
                .on_click(on_toggle)
                .child(cpu)
                .child(memory)
                .child(load)
                .child(disk)
                .child(item(
                    "stats-in",
                    IconName::ArrowDown,
                    down,
                    c.muted,
                    "Received by the server".into(),
                ))
                .child(item(
                    "stats-out",
                    IconName::ArrowUp,
                    up,
                    c.muted,
                    "Sent by the server".into(),
                ))
                .child(div().flex_1())
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronUp
                    })
                    .xsmall(),
                )
        }
    })
}

/// A small bar chart of `values` (oldest first), scaled to `max` or, with
/// `None`, to the largest value.
fn sparkline(
    id: &'static str,
    values: Vec<Option<f64>>,
    max: Option<f64>,
    color: Hsla,
) -> AnyElement {
    // Pairs of samples per bar: 75 bars for five minutes.
    let bars: Vec<Option<f64>> = values
        .chunks(2)
        .map(|pair| pair.iter().flatten().copied().reduce(f64::max))
        .collect();
    let top = max
        .or_else(|| bars.iter().flatten().copied().reduce(f64::max))
        .filter(|m| *m > 0.0)
        .unwrap_or(1.0);
    let height = 28.0;
    h_flex()
        .id(id)
        .test_support()
        .h(px(height))
        .items_end()
        .gap(px(1.))
        .children(bars.into_iter().map(move |value| {
            let fraction = value.map_or(0.0, |v| (v / top).clamp(0.0, 1.0));
            div()
                .w(px(2.))
                .h(px((fraction * height as f64).max(1.0) as f32))
                .bg(if value.is_some() {
                    color
                } else {
                    color.opacity(0.2)
                })
        }))
        .into_any_element()
}

/// The detail panel shown above the bar.
pub(super) fn render_detail(
    stats: Option<&ServerStats>,
    history: &History,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let c = colors(cx);
    let theme = cx.theme();
    let accent = theme.primary;
    let empty = ServerStats::default();
    let stats = stats.unwrap_or(&empty);
    let heading = |text: &'static str| {
        div()
            .text_xs()
            .font_medium()
            .text_color(c.muted)
            .child(text.to_uppercase())
    };
    let chart = |id: &'static str, label: &'static str, now: String, values, max| {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .text_xs()
                    .child(div().text_color(c.muted).child(label))
                    .child(now),
            )
            .child(sparkline(id, values, max, accent))
    };
    let dash = || "—".to_owned();
    let charts = h_flex()
        .gap_4()
        .child(chart(
            "stats-spark-cpu",
            "CPU",
            stats.cpu.map(percent).unwrap_or_else(dash),
            history.series(|p| p.cpu.map(f64::from)),
            Some(100.0),
        ))
        .child(chart(
            "stats-spark-memory",
            "Memory",
            stats
                .memory
                .map(|m| percent(m.percent()))
                .unwrap_or_else(dash),
            history.series(|p| p.memory.map(f64::from)),
            Some(100.0),
        ))
        .child(chart(
            "stats-spark-in",
            "In",
            stats.traffic.map(|t| rate(t.received)).unwrap_or_else(dash),
            history.series(|p| p.received),
            None,
        ))
        .child(chart(
            "stats-spark-out",
            "Out",
            stats.traffic.map(|t| rate(t.sent)).unwrap_or_else(dash),
            history.series(|p| p.sent),
            None,
        ));

    let facts = h_flex()
        .gap_4()
        .text_xs()
        .child(div().id("stats-uptime").test_support().child(format!(
            "Up {}",
            stats.uptime.map(duration).unwrap_or_else(dash)
        )))
        .when_some(stats.load, |this, load| {
            let [one, five, fifteen] = load.averages;
            this.child(div().child(format!("Load {one:.2} · {five:.2} · {fifteen:.2}")))
                .when_some(load.cores, |this, cores| {
                    this.child(div().text_color(c.muted).child(match cores {
                        1 => "1 CPU".to_string(),
                        n => format!("{n} CPUs"),
                    }))
                })
        })
        .when_some(stats.memory, |this, m| {
            this.child(div().text_color(c.muted).child(format!(
                "{} of {} memory",
                human_size(m.used),
                human_size(m.total)
            )))
        });

    let disks = v_flex()
        .gap_1()
        .child(heading("Disks"))
        .children(stats.disks.iter().map(|mount| {
            let pct = mount.disk.percent();
            h_flex()
                .gap_2()
                .text_xs()
                .child(div().w(px(120.)).truncate().child(mount.path.clone()))
                .child(
                    div().flex_1().h(px(6.)).rounded_full().bg(c.border).child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(gpui_kit::relative(pct.clamp(0.0, 100.0) / 100.0))
                            .bg(level_color(space_level(pct), cx)),
                    ),
                )
                .child(div().w(px(150.)).text_color(c.muted).child(format!(
                    "{} of {}",
                    human_size(mount.disk.used),
                    human_size(mount.disk.size)
                )))
        }))
        .when(stats.disks.is_empty(), |this| {
            this.child(div().text_xs().text_color(c.muted).child("—"))
        });

    let interfaces = v_flex()
        .gap_1()
        .child(heading("Network"))
        .children(stats.interfaces.iter().map(|(name, t)| {
            h_flex()
                .gap_3()
                .text_xs()
                .child(div().w(px(120.)).truncate().child(name.clone()))
                .child(div().w(px(100.)).child(format!("↓ {}", rate(t.received))))
                .child(div().child(format!("↑ {}", rate(t.sent))))
        }))
        .when(stats.interfaces.is_empty(), |this| {
            this.child(div().text_xs().text_color(c.muted).child("—"))
        });

    let processes = v_flex()
        .id("stats-processes")
        .test_support()
        .gap_1()
        .child(heading("Busiest processes"))
        .children(stats.processes.iter().map(|p| {
            h_flex()
                .gap_3()
                .text_xs()
                .child(
                    div()
                        .w(px(56.))
                        .text_color(c.muted)
                        .child(p.pid.to_string()),
                )
                .child(div().flex_1().min_w_0().truncate().child(p.name.clone()))
                .child(div().w(px(64.)).child(format!("CPU {:.1}%", p.cpu)))
                .child(div().w(px(64.)).child(format!("RAM {:.1}%", p.memory)))
        }))
        .when(stats.processes.is_empty(), |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(c.muted)
                    .child("Needs a ps that can sort (procps)."),
            )
        })
        .child(
            div()
                .text_xs()
                .text_color(c.muted)
                .child("CPU is each process’s average since it started, as ps reports it."),
        );

    v_flex()
        .id("stats-detail")
        .test_support()
        .flex_none()
        .max_h(px(420.))
        .overflow_y_scroll()
        .gap_3()
        .p_3()
        .border_t_1()
        .border_color(c.divider)
        .bg(c.bg)
        .font_family(theme.mono_font_family.clone())
        .child(
            h_flex().justify_between().child(facts).child(
                Button::new("stats-detail-close")
                    .ghost()
                    .xsmall()
                    .icon(gpui_kit::component::IconName::Close)
                    .tooltip("Close")
                    .on_click(on_close),
            ),
        )
        .child(charts)
        .child(
            h_flex()
                .gap_6()
                .items_start()
                .child(v_flex().flex_1().child(disks))
                .child(v_flex().flex_1().child(interfaces)),
        )
        .child(processes)
}

/// The latest figures per host, from the pane showing that host's bar.
#[derive(Default)]
pub(crate) struct LiveStats {
    hosts: HashMap<HostId, (EntityId, ServerStats)>,
}

struct GlobalLiveStats(Entity<LiveStats>);

impl Global for GlobalLiveStats {}

pub(super) fn init(cx: &mut App) {
    let store = cx.new(|_| LiveStats::default());
    cx.set_global(GlobalLiveStats(store));
}

impl LiveStats {
    pub(crate) fn global(cx: &App) -> Entity<LiveStats> {
        cx.global::<GlobalLiveStats>().0.clone()
    }

    pub(crate) fn get(&self, host: HostId) -> Option<&ServerStats> {
        self.hosts.get(&host).map(|(_, stats)| stats)
    }

    /// Records `pane`'s figures for `host`, or forgets them (`None`) if
    /// they came from `pane`.
    pub(super) fn set(
        &mut self,
        host: HostId,
        pane: EntityId,
        stats: Option<ServerStats>,
        cx: &mut Context<Self>,
    ) {
        match stats {
            Some(stats) => {
                self.hosts.insert(host, (pane, stats));
            }
            None => {
                if self.hosts.get(&host).is_none_or(|(from, _)| *from != pane) {
                    return;
                }
                self.hosts.remove(&host);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use termon_core::{Disk, Memory, Traffic};

    #[test]
    fn figures_read_naturally() {
        assert_eq!(rate(0.0), "0 B/s");
        assert_eq!(rate(1_234_567.0), "1.2 MB/s");
        assert_eq!(rate(-3.0), "0 B/s");
        assert_eq!(percent(7.4), "7%");
        assert_eq!(percent(140.0), "100%");
        assert_eq!(duration(59.0), "0 min");
        assert_eq!(duration(3.0 * 3600.0 + 120.0), "3 h 2 min");
        assert_eq!(duration(2.0 * 86400.0 + 5.0 * 3600.0), "2 d 5 h");
    }

    #[test]
    fn a_restarted_loop_keeps_the_last_rates() {
        let full = ServerStats {
            cpu: Some(40.0),
            disk: Some(Disk { used: 1, size: 4 }),
            traffic: Some(Traffic {
                received: 10.0,
                sent: 5.0,
            }),
            ..ServerStats::default()
        };
        let mut state = StatsState::default();
        state.update(StatsUpdate::Sample(full));
        let disk_only = ServerStats {
            disk: Some(Disk { used: 2, size: 4 }),
            memory: Some(Memory { used: 1, total: 2 }),
            ..ServerStats::default()
        };
        state.update(StatsUpdate::Sample(disk_only));
        let kept = state.shown().unwrap().clone();
        assert_eq!(kept.cpu, Some(40.0));
        assert_eq!(kept.disk, Some(Disk { used: 2, size: 4 }));
        assert_eq!(kept.memory, Some(Memory { used: 1, total: 2 }));
        state.update(StatsUpdate::Off);
        assert_eq!(state, StatsState::Off);
    }

    #[test]
    fn health_is_the_worst_figure_and_history_is_five_minutes() {
        let mut stats = ServerStats {
            cpu: Some(10.0),
            disk: Some(Disk { used: 1, size: 10 }),
            ..ServerStats::default()
        };
        assert_eq!(health(&stats), Level::Calm);
        stats.memory = Some(Memory {
            used: 85,
            total: 100,
        });
        assert_eq!(health(&stats), Level::Warning);
        stats.disk = Some(Disk {
            used: 95,
            size: 100,
        });
        assert_eq!(health(&stats), Level::Danger);
        assert_eq!(summary(&stats), "CPU 10% · RAM 85% · Disk 95%");
        assert_eq!(load_level(3.0, Some(4)), Level::Calm);
        assert_eq!(load_level(3.0, Some(2)), Level::Warning);

        let mut history = History::default();
        for _ in 0..400 {
            history.push(&stats);
        }
        assert_eq!(history.len(), HISTORY_LEN);
    }
}
