//! Charge de la machine et du bot, lue dans `/proc` (Linux ; ailleurs, rien n'est écrit).
//!
//! Dans un conteneur, la charge, le processeur et la mémoire `ve_host_*` sont ceux de la machine.

use super::text::{Labels, Page};

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Secondes de processeur du processus, d'après `/proc/self/stat` : le nom du programme, entre
/// parenthèses, peut contenir des espaces.
fn cpu_ticks(stat: &str) -> Option<u64> {
    let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some(fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?)
}

/// Ligne `cpu` de `/proc/stat` : modes dans l'ordre du noyau.
const MODES: [&str; 8] = ["user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal"];

fn host_ticks(stat: &str) -> Vec<(&'static str, u64)> {
    let Some(line) = stat.lines().find_map(|l| l.strip_prefix("cpu ")) else { return vec![] };
    MODES.into_iter().zip(line.split_whitespace().filter_map(|n| n.parse().ok())).collect()
}

fn meminfo(text: &str, key: &str) -> Option<f64> {
    let line = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    Some(line.split_whitespace().next()?.parse::<f64>().ok()? * 1024.0)
}

pub fn write(page: &mut Page) {
    let hz = rustix::param::clock_ticks_per_second() as f64;
    if let Some(load) = read("/proc/loadavg") {
        for ((name, help), v) in [
            ("ve_host_load1", "Charge moyenne de la machine sur 1 minute."),
            ("ve_host_load5", "Charge moyenne de la machine sur 5 minutes."),
            ("ve_host_load15", "Charge moyenne de la machine sur 15 minutes."),
        ]
        .into_iter()
        .zip(load.split_whitespace().filter_map(|v| v.parse().ok()))
        {
            page.gauge(name, help, v);
        }
    }
    let host = read("/proc/stat").map(|s| host_ticks(&s)).unwrap_or_default();
    let modes: Vec<_> = host.iter().map(|(m, n)| ([("mode", *m)], *n as f64 / hz)).collect();
    let values: Vec<(Labels, f64)> = modes.iter().map(|(l, v)| (l.as_slice(), *v)).collect();
    page.counters("ve_host_cpu_seconds_total", "Temps de processeur de la machine par mode, tous cœurs confondus.", &values);
    page.gauge("ve_host_cpus", "Cœurs utilisables par le bot.", std::thread::available_parallelism().map_or(1, |n| n.get()) as f64);
    if let Some(mem) = read("/proc/meminfo") {
        for (name, help, key) in [
            ("ve_host_memory_total_bytes", "Mémoire de la machine.", "MemTotal"),
            ("ve_host_memory_available_bytes", "Mémoire de la machine encore disponible.", "MemAvailable"),
        ] {
            if let Some(v) = meminfo(&mem, key) {
                page.gauge(name, help, v);
            }
        }
    }
    // Plafond du conteneur (`mem_limit`), processus des mods compris. `max` : aucun.
    for (name, help, path) in [
        ("ve_container_memory_bytes", "Mémoire du conteneur du bot.", "/sys/fs/cgroup/memory.current"),
        ("ve_container_memory_limit_bytes", "Mémoire permise au conteneur du bot.", "/sys/fs/cgroup/memory.max"),
    ] {
        if let Some(v) = read(path).and_then(|v| v.trim().parse().ok()) {
            page.gauge(name, help, v);
        }
    }

    if let Some(ticks) = read("/proc/self/stat").and_then(|s| cpu_ticks(&s)) {
        page.counter("process_cpu_seconds_total", "Temps de processeur du bot.", ticks as f64 / hz);
    }
    if let Some(pages) = read("/proc/self/statm").and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok()) {
        page.gauge("process_resident_memory_bytes", "Mémoire du bot.", (pages * rustix::param::page_size() as u64) as f64);
    }
    if let Ok(fds) = std::fs::read_dir("/proc/self/fd") {
        page.gauge("process_open_fds", "Fichiers et connexions ouverts par le bot.", fds.count() as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_files_are_read() {
        let stat = "42 (un nom (bizarre)) S 1 42 42 0 -1 4194304 100 0 0 0 250 50 0 0 20 0 8 0 900 1000 20";
        assert_eq!(cpu_ticks(stat), Some(300));
        assert_eq!(cpu_ticks("rien"), None);
        assert_eq!(host_ticks("cpu  10 1 5 100 2 0 3 0 0 0\ncpu0 1 1 1 1\n")[3], ("idle", 100));
        assert_eq!(meminfo("MemTotal:       2048 kB\nMemAvailable:   1024 kB\n", "MemAvailable"), Some(1_048_576.0));
    }
}
