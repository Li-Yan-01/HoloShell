//! Agentless monitoring of Linux servers: one shell script, parsed locally.

use std::time::Instant;

use serde::Serialize;

/// Must not contain single quotes: it is passed to `sh -c '...'`.
const SCRIPT: &str = r#"export LC_ALL=C
[ -r /proc/stat ] || { echo "@@unsupported"; uname -sr; exit 0; }
echo "@@os"; ( . /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-$(uname -sr)}" )
echo "@@cpu"; head -n 1 /proc/stat
echo "@@ncpu"; grep -c "^processor" /proc/cpuinfo
echo "@@mem"; cat /proc/meminfo
echo "@@net"; cat /proc/net/dev
echo "@@disk"; df -Pk / | tail -n 1
echo "@@ps"; ps -eo pid=,user=,pcpu=,rss=,comm= --sort=-pcpu 2>/dev/null | head -n 12
"#;

pub fn command() -> String {
    format!("sh -c '{SCRIPT}'")
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub user: String,
    pub cpu: f64,
    /// Resident memory in bytes.
    pub memory: u64,
    pub command: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub supported: bool,
    pub os: String,
    pub cpu_count: u32,
    /// `None` until two samples have been taken.
    pub cpu_percent: Option<f64>,
    pub memory_total: u64,
    pub memory_used: u64,
    /// Bytes per second.
    pub rx_rate: Option<f64>,
    pub tx_rate: Option<f64>,
    pub disk_total: u64,
    pub disk_used: u64,
    pub disk_percent: f64,
    pub processes: Vec<Process>,
}

#[derive(Clone, Copy)]
struct Counters {
    at: Instant,
    cpu_total: u64,
    cpu_idle: u64,
    rx: u64,
    tx: u64,
}

/// Keeps the previous sample, which rates are computed against.
#[derive(Default)]
pub struct Monitor {
    previous: Option<Counters>,
}

impl Monitor {
    pub fn ingest(&mut self, output: &str, at: Instant) -> Snapshot {
        let mut snapshot = Snapshot {
            supported: true,
            ..Default::default()
        };
        let mut current = Counters {
            at,
            cpu_total: 0,
            cpu_idle: 0,
            rx: 0,
            tx: 0,
        };
        let mut memory_available = 0;
        let mut section = "";

        for line in output.lines() {
            if let Some(name) = line.strip_prefix("@@") {
                section = name.trim();
                if section == "unsupported" {
                    snapshot.supported = false;
                }
                continue;
            }
            let fields: Vec<&str> = line.split_whitespace().collect();
            match section {
                "os" | "unsupported" => snapshot.os = line.trim().to_owned(),
                "cpu" if fields.first() == Some(&"cpu") => {
                    // user nice system idle iowait irq softirq steal; guest
                    // time is already included in user time.
                    let ticks: Vec<u64> = fields[1..]
                        .iter()
                        .take(8)
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    current.cpu_total = ticks.iter().sum();
                    current.cpu_idle = ticks.iter().skip(3).take(2).sum();
                }
                "ncpu" => snapshot.cpu_count = line.trim().parse().unwrap_or(0),
                "mem" => {
                    let value = fields.get(1).and_then(|v| v.parse::<u64>().ok());
                    match (fields.first(), value) {
                        (Some(&"MemTotal:"), Some(kb)) => snapshot.memory_total = kb * 1024,
                        (Some(&"MemAvailable:"), Some(kb)) => memory_available = kb * 1024,
                        _ => {}
                    }
                }
                "net" => {
                    let Some((interface, counters)) = line.split_once(':') else {
                        continue;
                    };
                    let interface = interface.trim();
                    if interface == "lo"
                        || ["veth", "docker", "br-"]
                            .iter()
                            .any(|p| interface.starts_with(p))
                    {
                        continue;
                    }
                    let values: Vec<u64> = counters
                        .split_whitespace()
                        .filter_map(|v| v.parse().ok())
                        .collect();
                    current.rx += values.first().copied().unwrap_or(0);
                    current.tx += values.get(8).copied().unwrap_or(0);
                }
                "disk" if fields.len() >= 6 => {
                    let kb = |i: usize| fields[i].parse::<u64>().unwrap_or(0) * 1024;
                    snapshot.disk_total = kb(1);
                    snapshot.disk_used = kb(2);
                    let usable = snapshot.disk_used + kb(3);
                    if usable > 0 {
                        snapshot.disk_percent = snapshot.disk_used as f64 / usable as f64 * 100.0;
                    }
                }
                "ps" if fields.len() >= 5 => {
                    if let (Ok(pid), Ok(cpu), Ok(rss)) = (
                        fields[0].parse(),
                        fields[2].parse(),
                        fields[3].parse::<u64>(),
                    ) {
                        snapshot.processes.push(Process {
                            pid,
                            user: fields[1].to_owned(),
                            cpu,
                            memory: rss * 1024,
                            command: fields[4..].join(" "),
                        });
                    }
                }
                _ => {}
            }
        }

        if !snapshot.supported {
            return snapshot;
        }
        snapshot.memory_used = snapshot.memory_total.saturating_sub(memory_available);

        if let Some(previous) = self.previous {
            let total = current.cpu_total.saturating_sub(previous.cpu_total);
            let idle = current.cpu_idle.saturating_sub(previous.cpu_idle);
            if total > 0 {
                snapshot.cpu_percent =
                    Some(total.saturating_sub(idle) as f64 / total as f64 * 100.0);
            }
            let seconds = current.at.duration_since(previous.at).as_secs_f64();
            if seconds > 0.0 {
                snapshot.rx_rate = Some(current.rx.saturating_sub(previous.rx) as f64 / seconds);
                snapshot.tx_rate = Some(current.tx.saturating_sub(previous.tx) as f64 / seconds);
            }
        }
        self.previous = Some(current);
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn sample(cpu: &str, rx: u64) -> String {
        format!(
            "@@os\nUbuntu 24.04 LTS\n@@cpu\ncpu  {cpu}\n@@ncpu\n8\n@@mem\n\
             MemTotal:       16000 kB\nMemFree:  100 kB\nMemAvailable:    6000 kB\n@@net\n\
             Inter-|   Receive |  Transmit\n    lo: 999 0 0 0 0 0 0 0 999 0\n\
             \x20 eth0: {rx} 0 0 0 0 0 0 0 500 0 0\n@@disk\n\
             /dev/sda1 1000 300 700 30% /\n@@ps\n  421 app 14.2 184320 node\n"
        )
    }

    #[test]
    fn script_is_safe_to_single_quote() {
        assert!(!SCRIPT.contains('\''));
    }

    #[test]
    fn rates_need_two_samples() {
        let mut monitor = Monitor::default();
        let start = Instant::now();
        let first = monitor.ingest(&sample("100 0 100 800 0 0 0 0", 1000), start);
        assert_eq!(first.cpu_percent, None);
        assert_eq!(first.os, "Ubuntu 24.04 LTS");
        assert_eq!(first.cpu_count, 8);
        assert_eq!(first.memory_used, 10000 * 1024);
        assert_eq!(first.disk_percent, 30.0);
        assert_eq!(first.processes[0].command, "node");

        let second = monitor.ingest(
            &sample("150 0 150 900 0 0 0 0", 5000),
            start + Duration::from_secs(2),
        );
        assert_eq!(second.cpu_percent, Some(50.0));
        assert_eq!(second.rx_rate, Some(2000.0));
        assert_eq!(second.tx_rate, Some(0.0));
    }

    #[test]
    fn reports_systems_without_proc() {
        let snapshot = Monitor::default().ingest("@@unsupported\nDarwin 24.0\n", Instant::now());
        assert!(!snapshot.supported);
        assert_eq!(snapshot.os, "Darwin 24.0");
    }
}
