//! System-Monitor: Prozessor, Grafikkarte, Speicher, Netzwerk, Laufwerke, Programme.
//! Misst nur, solange ein Gerät hinsieht.

use crate::audio::publish;
use serde::Serialize;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, Networks, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::watch;

const EVERY: Duration = Duration::from_secs(1);
/// Das Gerät meldet sich alle 2 Sekunden, solange der Monitor offen ist.
const PATIENCE: Duration = Duration::from_secs(5);
const TOP: usize = 6;

#[derive(Serialize)]
struct State {
    cpu: Cpu,
    gpu: Option<Gpu>,
    /// Bytes, belegt und gesamt
    ram: [u64; 2],
    /// Bytes pro Sekunde, herunter und hoch
    net: [u64; 2],
    disks: Vec<Disk>,
    top: Vec<Program>,
    /// Sekunden seit dem Start
    uptime: u64,
}

#[derive(Serialize)]
struct Cpu {
    name: String,
    load: f32,
    cores: usize,
}

#[derive(Serialize, Debug)]
struct Gpu {
    name: String,
    load: u32,
    temp: Option<u32>,
    watts: Option<u32>,
    ram: Option<[u64; 2]>,
}

#[derive(Serialize)]
struct Disk {
    name: String,
    used: u64,
    total: u64,
}

#[derive(Serialize, Clone, PartialEq, Debug)]
struct Program {
    name: String,
    cpu: f32,
    ram: u64,
}

#[derive(Clone)]
pub struct Handle(Arc<Mutex<Instant>>, std::thread::Thread);

impl Handle {
    /// Ein Gerät schaut gerade zu.
    pub fn watch(&self) {
        *self.0.lock().unwrap() = Instant::now() + PATIENCE;
        self.1.unpark();
    }
}

pub fn start(state: watch::Sender<Arc<str>>) -> Handle {
    let until = Arc::new(Mutex::new(Instant::now()));
    let u = until.clone();
    let thread = std::thread::spawn(move || {
        let mut meter: Option<Meter> = None;
        loop {
            if *u.lock().unwrap() < Instant::now() {
                std::thread::park();
                continue;
            }
            if meter.is_none() {
                meter = Meter::new();
            }
            if let Some(m) = &mut meter {
                publish(&state, &m.read());
            }
            std::thread::sleep(EVERY);
        }
    });
    Handle(until, thread.thread().clone())
}

struct Meter {
    sys: System,
    nets: Networks,
    disks: Disks,
    disks_at: Instant,
    last: Instant,
    gpu: Option<Nvml>,
}

impl Meter {
    fn new() -> Option<Self> {
        let mut sys = System::new().ok()?;
        sys.refresh_cpu_all();
        // Erste Messung, damit gleich die nächste Unterschiede kennt
        sys.refresh_processes(ProcessesToUpdate::All, true);
        Some(Meter {
            sys,
            nets: Networks::new_with_refreshed_list().ok()?,
            disks: Disks::new_with_refreshed_list().ok()?,
            disks_at: Instant::now(),
            last: Instant::now(),
            gpu: Nvml::open(),
        })
    }

    fn read(&mut self) -> State {
        // Auslastung ist ein Unterschied zwischen zwei Messungen.
        let gap = self.last.elapsed();
        if gap < sysinfo::MINIMUM_CPU_UPDATE_INTERVAL {
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL - gap);
        }
        let secs = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        self.sys.refresh_cpu_specifics(CpuRefreshKind::nothing().with_usage());
        self.sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        self.nets.refresh(true);
        if self.disks_at.elapsed() > Duration::from_secs(15) {
            self.disks.refresh(true);
            self.disks_at = Instant::now();
        }
        let cores = self.sys.cpus().len().max(1);
        let all = self.sys.processes().iter().filter(|(pid, _)| pid.as_u32() != 0).map(|(_, p)| {
            (p.name().to_string_lossy().into_owned(), p.cpu_usage() / cores as f32, p.memory())
        });
        // VPN und Netzwerkkarte zählen dieselben Daten doppelt, deshalb nur die geschäftigste Verbindung.
        let net = self.nets.iter().map(|(_, n)| [n.received(), n.transmitted()]).max_by_key(|n| n[0] + n[1]);
        let mut disks: Vec<Disk> = self
            .disks
            .iter()
            .filter(|d| !d.is_removable() && d.total_space() > 0)
            .map(|d| Disk {
                name: d.mount_point().to_string_lossy().trim_end_matches('\\').to_string(),
                used: d.total_space() - d.available_space(),
                total: d.total_space(),
            })
            .collect();
        disks.sort_by(|a, b| a.name.cmp(&b.name));
        State {
            cpu: Cpu {
                name: self.sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
                load: self.sys.global_cpu_usage(),
                cores,
            },
            gpu: self.gpu.as_ref().and_then(Nvml::read),
            ram: [self.sys.used_memory(), self.sys.total_memory()],
            net: net.unwrap_or_default().map(|b| (b as f64 / secs.max(0.1)) as u64),
            disks,
            top: top(all),
            uptime: System::uptime().unwrap_or_default(),
        }
    }
}

/// Die fleißigsten Programme; mehrere Prozesse mit gleichem Namen zählen zusammen.
fn top(all: impl Iterator<Item = (String, f32, u64)>) -> Vec<Program> {
    let mut sums: HashMap<String, (f32, u64)> = HashMap::new();
    for (name, cpu, ram) in all {
        let name = name.strip_suffix(".exe").unwrap_or(&name).to_string();
        let s = sums.entry(name).or_default();
        s.0 += cpu;
        s.1 += ram;
    }
    let mut list: Vec<Program> = sums.into_iter().map(|(name, (cpu, ram))| Program { name, cpu, ram }).collect();
    list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.ram.cmp(&a.ram)));
    list.truncate(TOP);
    list
}

/// NVIDIA-Schnittstelle, kommt mit dem Treiber. Ohne sie fehlt nur die Grafikkarte.
struct Nvml {
    /// Hält die Bibliothek geladen, solange die Zeiger unten gelten.
    _lib: libloading::Library,
    device: *mut c_void,
    name: String,
    load: unsafe extern "C" fn(*mut c_void, *mut [u32; 2]) -> i32,
    temp: unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32,
    power: unsafe extern "C" fn(*mut c_void, *mut u32) -> i32,
    /// gesamt, frei, belegt
    memory: unsafe extern "C" fn(*mut c_void, *mut [u64; 3]) -> i32,
}

impl Nvml {
    fn open() -> Option<Self> {
        unsafe {
            let lib = libloading::Library::new("libnvidia-ml.so.1").ok()?;
            macro_rules! get {
                ($name:literal) => {
                    *lib.get($name).ok()?
                };
            }
            let init: unsafe extern "C" fn() -> i32 = get!(b"nvmlInit_v2\0");
            let first: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 = get!(b"nvmlDeviceGetHandleByIndex_v2\0");
            let named: unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32 = get!(b"nvmlDeviceGetName\0");
            let mut device = std::ptr::null_mut();
            if init() != 0 || first(0, &mut device) != 0 {
                return None;
            }
            let mut text = [0u8; 96];
            let _ = named(device, text.as_mut_ptr().cast(), text.len() as u32);
            let end = text.iter().position(|b| *b == 0).unwrap_or(0);
            Some(Nvml {
                device,
                name: String::from_utf8_lossy(&text[..end]).into_owned(),
                load: get!(b"nvmlDeviceGetUtilizationRates\0"),
                temp: get!(b"nvmlDeviceGetTemperature\0"),
                power: get!(b"nvmlDeviceGetPowerUsage\0"),
                memory: get!(b"nvmlDeviceGetMemoryInfo\0"),
                _lib: lib,
            })
        }
    }

    fn read(&self) -> Option<Gpu> {
        let (mut load, mut temp, mut milliwatts, mut memory) = ([0; 2], 0, 0, [0; 3]);
        unsafe {
            if (self.load)(self.device, &mut load) != 0 {
                return None;
            }
            let ok = |code: i32| code == 0;
            Some(Gpu {
                name: self.name.clone(),
                load: load[0],
                temp: ok((self.temp)(self.device, 0, &mut temp)).then_some(temp),
                watts: ok((self.power)(self.device, &mut milliwatts)).then_some(milliwatts / 1000),
                ram: ok((self.memory)(self.device, &mut memory)).then_some([memory[2], memory[0]]),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_programs() {
        let all = [("zen.exe", 2.0, 10), ("zen.exe", 3.0, 20), ("obs64.exe", 4.0, 5), ("idle", 0.0, 1)];
        let t = top(all.into_iter().map(|(n, c, r)| (n.to_string(), c, r)));
        assert_eq!(t[0], Program { name: "zen".into(), cpu: 5.0, ram: 30 });
        assert_eq!(t[1].name, "obs64");
    }

    #[test]
    #[ignore = "braucht eine NVIDIA-Karte"]
    fn reads_gpu() {
        let g = Nvml::open().expect("NVML");
        let s = g.read().expect("Messung");
        assert!(s.name.contains("GTX"), "{}", s.name);
        assert!(s.load <= 100 && s.ram.is_some_and(|[used, total]| used <= total && total > 0));
    }

    #[test]
    fn reads_this_pc() {
        let mut m = Meter::new().unwrap();
        let s = m.read();
        assert!((0.0..=100.0).contains(&s.cpu.load) && s.ram[0] > 0 && s.ram[0] < s.ram[1]);
        assert!(!s.disks.is_empty() && s.uptime > 0);
        println!("{}", serde_json::to_string(&s).unwrap());
    }
}
