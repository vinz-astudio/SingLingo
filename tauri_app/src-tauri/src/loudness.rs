use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, Deserialize, Serialize)]
struct Measurement {
    bytes: u64,
    modified: SystemTime,
    gain: f64,
}

type Cache = HashMap<String, Measurement>;

pub struct Loudness {
    cache: Arc<Mutex<Cache>>,
    queue: mpsc::Sender<(PathBuf, bool)>,
}

impl Loudness {
    pub fn new(media_dir: &Path) -> Self {
        let cache_file = media_dir.join("loudness-cache.v1.json");
        let entries = fs::read(&cache_file)
            .ok()
            .and_then(|json| serde_json::from_slice::<Cache>(&json).ok())
            .unwrap_or_default();
        let cache = Arc::new(Mutex::new(entries));
        let worker_cache = Arc::clone(&cache);
        let (queue, jobs) = mpsc::channel::<(PathBuf, bool)>();
        std::thread::spawn(move || {
            let mut pending = VecDeque::new();
            loop {
                if pending.is_empty() {
                    let Ok((path, _)) = jobs.recv() else { break };
                    pending.push_back(path);
                }
                for (path, priority) in jobs.try_iter() {
                    if priority {
                        pending.push_front(path);
                    } else {
                        pending.push_back(path);
                    }
                }
                let Some(path) = pending.pop_front() else {
                    continue;
                };
                if cached_gain(&worker_cache, &path).is_some() {
                    continue;
                }
                let Some((name, bytes, modified)) = file_stamp(&path) else {
                    continue;
                };
                let gain = match measure(&path) {
                    Ok(Some(gain)) => gain,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                    _ => continue,
                };
                if file_stamp(&path) != Some((name.clone(), bytes, modified)) {
                    continue;
                }
                let json_opt = {
                    let mut cache = worker_cache
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    cache.insert(
                        name,
                        Measurement {
                            bytes,
                            modified,
                            gain,
                        },
                    );
                    serde_json::to_vec(&*cache).ok()
                };
                if let Some(json) = json_opt {
                    let pending = cache_file.with_extension(format!("{}.tmp", std::process::id()));
                    if fs::write(&pending, json).is_ok() {
                        let _ = fs::rename(pending, &cache_file);
                    }
                }
            }
        });
        Self { cache, queue }
    }

    pub fn prepare(&self, path: &Path, priority: bool) {
        if cached_gain(&self.cache, path).is_none() {
            let _ = self.queue.send((path.to_owned(), priority));
        }
    }

    pub fn gain(&self, path: &Path) -> f64 {
        if let Some(gain) = cached_gain(&self.cache, path) {
            return gain;
        }
        let cache = self.cache.lock().unwrap_or_else(|error| error.into_inner());
        let mut measured: Vec<f64> = cache
            .values()
            .map(|entry| entry.gain)
            .filter(|gain| (0.1..=2.0).contains(gain))
            .collect();
        measured.sort_by(f64::total_cmp);
        measured
            .get(measured.len() / 2)
            .copied()
            .unwrap_or(1.0)
            .min(1.0)
    }
}

fn file_stamp(path: &Path) -> Option<(String, u64, SystemTime)> {
    let metadata = fs::metadata(path).ok()?;
    Some((
        path.file_name()?.to_string_lossy().into_owned(),
        metadata.len(),
        metadata.modified().ok()?,
    ))
}

fn cached_gain(cache: &Mutex<Cache>, path: &Path) -> Option<f64> {
    let (name, bytes, modified) = file_stamp(path)?;
    let cache = cache.lock().unwrap_or_else(|error| error.into_inner());
    let entry = cache.get(&name)?;
    (entry.bytes == bytes && entry.modified == modified && (0.1..=2.0).contains(&entry.gain))
        .then_some(entry.gain)
}

fn measure(path: &Path) -> std::io::Result<Option<f64>> {
    let mut child = Command::new("ffmpeg")
        .args(["-hide_banner", "-nostdin", "-nostats", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:a:0",
            "-af",
            "ebur128=peak=true:framelog=verbose",
            "-f",
            "null",
            "NUL",
        ])
        .creation_flags(0x0800_4000) // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    crate::assign_child_to_job(&child);
    let mut stderr_pipe = child.stderr.take();
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut r, &mut buf);
        }
        buf
    });
    let deadline = Instant::now() + Duration::from_secs(12);
    let ok = loop {
        match child.try_wait()? {
            Some(st) => break st.success(),
            None => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = err_handle.join();
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
    };
    let stderr = err_handle.join().unwrap_or_default();
    Ok(ok
        .then(|| String::from_utf8_lossy(&stderr))
        .and_then(|text| gain_from_report(&text)))
}

fn gain_from_report(report: &str) -> Option<f64> {
    let (_, summary) = report.rsplit_once("Integrated loudness:")?;
    let read = |label| {
        summary.lines().find_map(|line| {
            line.trim_start()
                .strip_prefix(label)?
                .split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
        })
    };
    let loudness = read("I:")?;
    let peak = read("Peak:")?;
    if !loudness.is_finite() || loudness <= -70.0 || !peak.is_finite() {
        return None;
    }
    let gain_db = (-20.0 - loudness).min(-1.0 - peak).clamp(-20.0, 6.0);
    Some(10_f64.powf(gain_db / 20.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_gain_reduces_track_differences_and_limits_peak() {
        let report = |lufs, peak| {
            format!("Integrated loudness:\n I: {lufs} LUFS\nTrue peak:\n Peak: {peak} dBFS")
        };
        assert!(gain_from_report(&report(-11.4, -0.8)).unwrap() < 0.4);
        assert!(gain_from_report(&report(-23.2, -12.2)).unwrap() > 1.4);
        assert_eq!(gain_from_report(&report(-30.0, -1.0)), Some(1.0));
        assert_eq!(gain_from_report(&report(-70.0, -100.0)), None);
        assert_eq!(gain_from_report("invalid"), None);
    }
}
