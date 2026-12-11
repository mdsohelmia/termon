//! Server stats for the terminal's status bar and its detail popover: CPU,
//! memory, load, disks, network traffic, uptime and the busiest processes.
//!
//! One channel per connection runs a fixed `sh` loop ([`STATS_COMMAND`])
//! that prints raw counters from `/proc`, `df` and `ps` every two seconds, in
//! named sections; rates are worked out here from two samples. Nothing the
//! user typed is ever part of it, and it never touches the shell. Servers
//! without `/proc` (macOS, the BSDs) or without `sh` report
//! [`StatsUpdate::Unsupported`].

use std::time::Duration;

use termon_ssh::Connection;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    sync::{mpsc, watch},
};

use crate::SessionEvent;

/// The server side. POSIX `sh` (started with `exec` so fish and csh login
/// shells work too); single quotes only around the script, and no glob
/// characters in it. It stops by itself after an hour (it's started again),
/// and its next write after the channel closes kills it. `df -l` keeps
/// network mounts (which can hang) out; without it only `/` is read. `ps`
/// is optional: BusyBox's can't sort, so the section is just empty.
pub const STATS_COMMAND: &str = "exec sh -c 'test -r /proc/stat || { echo @unsupported; exit 0; }; \
n=0; while [ $n -lt 1800 ]; do echo @sample; \
echo @uptime; cat /proc/uptime; echo @cpu; head -n 1 /proc/stat; grep -c ^processor /proc/cpuinfo; \
echo @mem; grep -e ^MemTotal: -e ^MemAvailable: /proc/meminfo; echo @load; cat /proc/loadavg; \
echo @net; cat /proc/net/dev; echo @df; df -kPl 2>/dev/null || df -kP /; \
echo @ps; ps -eo pid=,pcpu=,pmem=,comm= --sort=-pcpu 2>/dev/null | head -n 5; \
echo @end; n=$((n+1)); sleep 2; done'";

/// How long opening the channel, or waiting for the next line, may take.
const STATS_TIMEOUT: Duration = Duration::from_secs(15);
/// Pause before starting the loop again after it ended.
const RESTART_DELAY: Duration = Duration::from_secs(5);
/// Longest line accepted, and most lines per sample: more is not our loop.
const LINE_LIMIT: u64 = 4 * 1024;
const FRAME_LINES: usize = 1024;
/// Most disks and interfaces listed in the popover.
const MAX_LISTED: usize = 16;
/// Longest process name shown.
const MAX_PROCESS_NAME: usize = 64;

/// Interfaces whose traffic is counted elsewhere too (containers, bridges)
/// or never leaves the machine.
const SKIPPED_INTERFACES: [&str; 9] = [
    "lo", "veth", "docker", "br-", "virbr", "cni", "flannel", "cali", "vxlan",
];

/// One reading of the server's counters.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Seconds since the server booted.
    uptime: f64,
    cpu_busy: u64,
    cpu_total: u64,
    cores: Option<u32>,
    /// Counted interfaces: `(name, received, sent)` byte counters.
    interfaces: Vec<(String, u64, u64)>,
    memory: Option<Memory>,
    load: Option<[f32; 3]>,
    disks: Vec<Mount>,
    processes: Vec<Process>,
}

/// Space on a file system, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub used: u64,
    pub size: u64,
}

impl Disk {
    /// Used space, 0–100.
    pub fn percent(&self) -> f32 {
        if self.size == 0 {
            0.0
        } else {
            (self.used as f64 * 100.0 / self.size as f64) as f32
        }
    }
}

/// A mounted file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub path: String,
    pub disk: Disk,
}

/// Memory in use (total minus what's available), in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub used: u64,
    pub total: u64,
}

impl Memory {
    /// Used memory, 0–100.
    pub fn percent(&self) -> f32 {
        Disk {
            used: self.used,
            size: self.total,
        }
        .percent()
    }
}

/// Load averages over 1, 5 and 15 minutes, and how many CPUs share them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Load {
    pub averages: [f32; 3],
    pub cores: Option<u32>,
}

/// Network traffic since the previous sample, in bytes per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Traffic {
    pub received: f64,
    pub sent: f64,
}

/// A busy process, as `ps` reports it (CPU share averaged over its life).
#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub cpu: f32,
    pub memory: f32,
    pub name: String,
}

/// What the status bar and popover show. CPU and traffic need two samples,
/// so the first update has neither.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerStats {
    /// Busy share of all CPUs, 0–100.
    pub cpu: Option<f32>,
    /// The root file system.
    pub disk: Option<Disk>,
    /// All counted interfaces together.
    pub traffic: Option<Traffic>,
    pub memory: Option<Memory>,
    pub load: Option<Load>,
    /// Seconds since the server booted.
    pub uptime: Option<f64>,
    /// Local file systems on block devices, root first.
    pub disks: Vec<Mount>,
    /// Each counted interface.
    pub interfaces: Vec<(String, Traffic)>,
    /// The busiest processes, busiest first.
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StatsUpdate {
    Sample(ServerStats),
    /// The server can't report stats (no `/proc` or no `sh`).
    Unsupported,
    /// Turned off in Settings.
    Off,
}

/// The lines under `@name`, up to the next section.
fn section<'a>(lines: &[&'a str], name: &str) -> Vec<&'a str> {
    let header = format!("@{name}");
    lines
        .iter()
        .skip_while(|l| **l != header)
        .skip(1)
        .take_while(|l| !l.starts_with('@'))
        .copied()
        .collect()
}

fn parse_interfaces(lines: &[&str]) -> Vec<(String, u64, u64)> {
    let mut found = Vec::new();
    for line in lines {
        let Some((name, counters)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty()
            || name.contains('|')
            || name.contains(' ')
            || SKIPPED_INTERFACES.iter().any(|p| name.starts_with(p))
        {
            continue;
        }
        let counters: Vec<u64> = counters
            .split_whitespace()
            .filter_map(|c| c.parse().ok())
            .collect();
        if counters.len() >= 9 && found.len() < MAX_LISTED * 4 {
            found.push((name.to_owned(), counters[0], counters[8]));
        }
    }
    found
}

/// `df -kP` lines for file systems on devices (`/dev/…`), root first;
/// snap and loop images are left out.
fn parse_disks(lines: &[&str]) -> Vec<Mount> {
    let mut mounts: Vec<Mount> = lines
        .iter()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 6 {
                return None;
            }
            let device = fields[0];
            // Mount points with spaces end up split; keep the whole tail.
            let path = fields[5..].join(" ");
            let on_device = device.starts_with("/dev/") && !device.starts_with("/dev/loop");
            if !(on_device || path == "/") || path.starts_with("/snap/") {
                return None;
            }
            let size: u64 = fields[1].parse().ok()?;
            let used: u64 = fields[2].parse().ok()?;
            Some(Mount {
                path: clean(&path, 256),
                disk: Disk {
                    used: used * 1024,
                    size: size * 1024,
                },
            })
        })
        .collect();
    mounts.sort_by_key(|m| (m.path != "/", m.path.clone()));
    mounts.dedup_by(|a, b| a.path == b.path);
    mounts.truncate(MAX_LISTED);
    mounts
}

fn parse_processes(lines: &[&str]) -> Vec<Process> {
    lines
        .iter()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let cpu = fields.next()?.parse().ok()?;
            let memory = fields.next()?.parse().ok()?;
            let name = fields.collect::<Vec<_>>().join(" ");
            Some(Process {
                pid,
                cpu,
                memory,
                name: clean(&name, MAX_PROCESS_NAME),
            })
        })
        .take(5)
        .collect()
}

/// Server text made safe to show: no control characters, bounded length.
fn clean(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).take(max).collect()
}

impl Sample {
    /// Reads the lines between `@sample` and `@end`.
    pub fn parse(lines: &[&str]) -> Option<Self> {
        let uptime = section(lines, "uptime")
            .first()?
            .split_whitespace()
            .next()?
            .parse::<f64>()
            .ok()?;
        let cpu_lines = section(lines, "cpu");
        let cpu: Vec<u64> = cpu_lines
            .iter()
            .find_map(|l| l.strip_prefix("cpu "))?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        // user nice system idle iowait irq softirq steal (guest time is
        // already in user).
        let fields = &cpu[..cpu.len().min(8)];
        if fields.len() < 4 {
            return None;
        }
        let cpu_total: u64 = fields.iter().sum();
        let idle = fields[3] + fields.get(4).copied().unwrap_or(0);
        let cores = cpu_lines
            .iter()
            .find_map(|l| l.trim().parse::<u32>().ok())
            .filter(|n| *n > 0);

        let mut total = None;
        let mut available = None;
        for line in section(lines, "mem") {
            let mut fields = line.split_whitespace();
            let key = fields.next();
            let kib = fields.next().and_then(|v| v.parse::<u64>().ok());
            match key {
                Some("MemTotal:") => total = kib,
                Some("MemAvailable:") => available = kib,
                _ => {}
            }
        }
        let memory = match (total, available) {
            (Some(total), Some(available)) if total > 0 => Some(Memory {
                used: total.saturating_sub(available) * 1024,
                total: total * 1024,
            }),
            _ => None,
        };
        let load = section(lines, "load").first().and_then(|line| {
            let values: Vec<f32> = line
                .split_whitespace()
                .take(3)
                .filter_map(|v| v.parse().ok())
                .collect();
            <[f32; 3]>::try_from(values).ok()
        });

        Some(Self {
            uptime,
            cpu_busy: cpu_total.saturating_sub(idle),
            cpu_total,
            cores,
            interfaces: parse_interfaces(&section(lines, "net")),
            memory,
            load,
            disks: parse_disks(&section(lines, "df")),
            processes: parse_processes(&section(lines, "ps")),
        })
    }

    fn received(&self) -> u64 {
        self.interfaces
            .iter()
            .fold(0u64, |sum, (_, rx, _)| sum.wrapping_add(*rx))
    }

    fn sent(&self) -> u64 {
        self.interfaces
            .iter()
            .fold(0u64, |sum, (_, _, tx)| sum.wrapping_add(*tx))
    }

    /// What changed since `before` (CPU and traffic), with this sample's
    /// levels. Counters that went backwards (a reboot, a removed interface)
    /// give no figure rather than a wrong one.
    pub fn since(&self, before: Option<&Sample>) -> ServerStats {
        let mut stats = ServerStats {
            disk: self.disks.iter().find(|m| m.path == "/").map(|m| m.disk),
            memory: self.memory,
            load: self.load.map(|averages| Load {
                averages,
                cores: self.cores,
            }),
            uptime: Some(self.uptime),
            disks: self.disks.clone(),
            processes: self.processes.clone(),
            ..ServerStats::default()
        };
        let Some(before) = before else {
            return stats;
        };
        let elapsed = self.uptime - before.uptime;
        if let (Some(busy), Some(total)) = (
            self.cpu_busy.checked_sub(before.cpu_busy),
            self.cpu_total.checked_sub(before.cpu_total),
        ) && total > 0
        {
            stats.cpu = Some((busy as f64 * 100.0 / total as f64).clamp(0.0, 100.0) as f32);
        }
        if elapsed <= 0.0 {
            return stats;
        }
        let rate = |now: u64, then: u64| now.checked_sub(then).map(|d| d as f64 / elapsed);
        if let (Some(received), Some(sent)) = (
            rate(self.received(), before.received()),
            rate(self.sent(), before.sent()),
        ) {
            stats.traffic = Some(Traffic { received, sent });
        }
        stats.interfaces = self
            .interfaces
            .iter()
            .filter_map(|(name, rx, tx)| {
                let (_, old_rx, old_tx) = before.interfaces.iter().find(|(n, ..)| n == name)?;
                Some((
                    clean(name, 32),
                    Traffic {
                        received: rate(*rx, *old_rx)?,
                        sent: rate(*tx, *old_tx)?,
                    },
                ))
            })
            .take(MAX_LISTED)
            .collect();
        stats
    }
}

/// How a run of the loop ended.
enum Ended {
    /// It can't run here; don't try again on this connection.
    Unsupported,
    /// After working for a while (the hour is up, or it stalled): start
    /// again.
    Stopped,
    /// The tab is gone.
    UiGone,
}

/// Sends stats for `connection` while `enabled`, until the connection is
/// dropped (the caller stops polling this) or the UI goes away.
pub(crate) async fn watch_stats(
    connection: &Connection,
    ui: &mpsc::Sender<SessionEvent>,
    mut enabled: watch::Receiver<bool>,
) {
    loop {
        if !*enabled.borrow_and_update() {
            if ui
                .send(SessionEvent::Stats(StatsUpdate::Off))
                .await
                .is_err()
                || enabled.changed().await.is_err()
            {
                return;
            }
            continue;
        }
        let turned_off = async {
            loop {
                if enabled.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
                if !*enabled.borrow() {
                    return;
                }
            }
        };
        let ended = tokio::select! {
            ended = run_once(connection, ui) => ended,
            () = turned_off => continue,
        };
        match ended {
            Ended::UiGone => return,
            Ended::Unsupported => {
                if ui
                    .send(SessionEvent::Stats(StatsUpdate::Unsupported))
                    .await
                    .is_err()
                {
                    return;
                }
                // Only turning it off and on again tries once more.
                loop {
                    if enabled.changed().await.is_err() {
                        return;
                    }
                    if !*enabled.borrow() {
                        break;
                    }
                }
            }
            Ended::Stopped => tokio::time::sleep(RESTART_DELAY).await,
        }
    }
}

async fn run_once(connection: &Connection, ui: &mpsc::Sender<SessionEvent>) -> Ended {
    let stream =
        match tokio::time::timeout(STATS_TIMEOUT, connection.exec_stream(STATS_COMMAND)).await {
            Ok(Ok(stream)) => stream,
            // Refused outright: this server won't run it.
            Ok(Err(termon_ssh::SshError::ChannelRefused)) => return Ended::Unsupported,
            _ => return Ended::Stopped,
        };
    let mut reader = BufReader::new(stream);
    let mut previous: Option<Sample> = None;
    let mut frame: Option<Vec<String>> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = tokio::time::timeout(
            STATS_TIMEOUT,
            (&mut reader).take(LINE_LIMIT).read_until(b'\n', &mut line),
        )
        .await;
        let ended = match read {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => true,
            Ok(Ok(_)) => !line.ends_with(b"\n"),
        };
        if ended {
            // Never produced a sample: the loop doesn't run here.
            return if previous.is_none() {
                Ended::Unsupported
            } else {
                Ended::Stopped
            };
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end();
        match (text, frame.as_mut()) {
            ("@unsupported", _) => return Ended::Unsupported,
            ("@sample", _) => frame = Some(Vec::new()),
            ("@end", Some(lines)) => {
                let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                if let Some(sample) = Sample::parse(&lines) {
                    let stats = sample.since(previous.as_ref());
                    previous = Some(sample);
                    if ui
                        .send(SessionEvent::Stats(StatsUpdate::Sample(stats)))
                        .await
                        .is_err()
                    {
                        return Ended::UiGone;
                    }
                }
                frame = None;
            }
            (_, Some(lines)) if lines.len() < FRAME_LINES => lines.push(text.to_owned()),
            _ => frame = None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(uptime: &str, cpu: &str, eth0: (u64, u64), docker: u64, df_used: u64) -> Vec<String> {
        vec![
            "@uptime".into(),
            format!("{uptime} 9000.00"),
            "@cpu".into(),
            format!("cpu  {cpu}"),
            "4".into(),
            "@mem".into(),
            "MemTotal:        8000000 kB".into(),
            "MemAvailable:    6000000 kB".into(),
            "@load".into(),
            "0.50 1.25 2.00 1/123 4567".into(),
            "@net".into(),
            "Inter-|   Receive                                                |  Transmit".into(),
            " face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed".into(),
            "    lo: 5000 10 0 0 0 0 0 0 5000 10 0 0 0 0 0 0".into(),
            format!("  eth0: {} 100 0 0 0 0 0 0 {} 90 0 0 0 0 0 0", eth0.0, eth0.1),
            format!("docker0: {docker} 1 0 0 0 0 0 0 {docker} 1 0 0 0 0 0 0"),
            "@df".into(),
            "Filesystem 1024-blocks Used Available Capacity Mounted on".into(),
            "/dev/vdb1 1000 900 100 90% /srv/data".into(),
            format!("/dev/vda1 40000000 {df_used} 30000000 25% /"),
            "tmpfs 1000 0 1000 0% /run".into(),
            "/dev/loop3 100 100 0 100% /snap/core/1".into(),
            "@ps".into(),
            "  812 12.5  3.1 postgres".into(),
            "    1  0.1  0.2 systemd\u{1b}[2J".into(),
        ]
    }

    fn parse(lines: &[String]) -> Sample {
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        Sample::parse(&lines).expect("parses")
    }

    #[test]
    fn rates_come_from_two_samples() {
        let first = parse(&frame(
            "100.00",
            "100 0 100 700 100 0 0 0 0 0",
            (1_000, 2_000),
            50,
            10_000_000,
        ));
        let alone = first.since(None);
        assert_eq!(alone.cpu, None);
        assert_eq!(alone.traffic, None);
        let disk = alone.disk.unwrap();
        assert_eq!(disk.size, 40_000_000 * 1024);
        assert_eq!(disk.percent(), 25.0);

        // 2 s later: 400 jiffies passed, 100 of them idle → 75 % busy.
        let second = parse(&frame(
            "102.00",
            "300 0 200 750 150 0 0 0 0 0",
            (5_000, 3_000),
            9_999_999,
            12_000_000,
        ));
        let stats = second.since(Some(&first));
        assert_eq!(stats.cpu, Some(75.0));
        let traffic = stats.traffic.unwrap();
        assert_eq!(traffic.received, 2_000.0, "lo and docker0 aren't counted");
        assert_eq!(traffic.sent, 500.0);
        assert_eq!(stats.disk.unwrap().percent(), 30.0);
        assert_eq!(stats.interfaces.len(), 1);
        assert_eq!(stats.interfaces[0].0, "eth0");
        assert_eq!(stats.interfaces[0].1.received, 2_000.0);

        // A reboot: counters went back, so no figures rather than wrong ones.
        let rebooted = parse(&frame("5.00", "1 0 1 10 0 0 0 0", (10, 10), 0, 1));
        let stats = rebooted.since(Some(&second));
        assert_eq!((stats.cpu, stats.traffic), (None, None));
        assert!(stats.interfaces.is_empty());
    }

    #[test]
    fn memory_load_disks_and_processes_are_read() {
        let stats = parse(&frame("100.00", "1 0 1 10", (0, 0), 0, 10_000_000)).since(None);
        let memory = stats.memory.unwrap();
        assert_eq!(memory.total, 8_000_000 * 1024);
        assert_eq!(memory.percent(), 25.0);
        let load = stats.load.unwrap();
        assert_eq!(load.averages, [0.5, 1.25, 2.0]);
        assert_eq!(load.cores, Some(4));
        assert_eq!(stats.uptime, Some(100.0));
        // Root first; tmpfs and snap images left out.
        let paths: Vec<&str> = stats.disks.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, ["/", "/srv/data"]);
        assert_eq!(stats.processes.len(), 2);
        assert_eq!(stats.processes[0].name, "postgres");
        assert_eq!(stats.processes[0].cpu, 12.5);
        assert_eq!(stats.processes[1].name, "systemd[2J", "no escape sequences");
    }

    #[test]
    fn missing_sections_are_just_missing() {
        // BusyBox: no MemAvailable, ps can't sort, df without -l.
        let lines = [
            "@uptime",
            "1.0 2.0",
            "@cpu",
            "cpu  1 2 3 4",
            "@mem",
            "MemTotal: 100 kB",
            "@net",
            "@df",
            "overlay 1000 500 500 50% /",
            "@ps",
        ];
        let stats = Sample::parse(&lines).unwrap().since(None);
        assert_eq!(stats.memory, None);
        assert_eq!(stats.load, None);
        assert_eq!(stats.disk.unwrap().percent(), 50.0, "a container's root");
        assert!(stats.processes.is_empty());
    }

    #[test]
    fn garbage_is_not_a_sample() {
        assert_eq!(Sample::parse(&[]), None);
        assert_eq!(Sample::parse(&["@uptime", "not a number"]), None);
        assert_eq!(
            Sample::parse(&["@uptime", "1.0 2.0", "@cpu", "cpu  1 2"]),
            None,
            "too few CPU fields"
        );
        let no_disk = Sample::parse(&["@uptime", "1.0 2.0", "@cpu", "cpu  1 2 3 4"]).unwrap();
        assert_eq!(no_disk.since(None).disk, None);
    }

    #[test]
    fn the_command_is_fixed_posix_sh() {
        // One single-quoted script: nothing inside may close the quote, and
        // no glob characters a file name could match.
        let script = STATS_COMMAND
            .strip_prefix("exec sh -c '")
            .and_then(|s| s.strip_suffix('\''))
            .unwrap();
        assert!(!script.contains('\''));
        assert!(!script.contains('*') && !script.contains('?'));
        assert_eq!(script.matches('[').count(), 1, "only the test bracket");
        assert!(script.contains("@sample") && script.contains("@end"));
        assert!(script.contains("-lt 1800"), "stops by itself");
    }
}
