//! Captures one app's sound (Windows application loopback, including its child
//! processes), encodes it and hands the Opus frames to the network task.

use crate::core::Shared;
use crate::encoder::{peak, OpusEnc, Pacer, CHANNELS, FRAME};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

pub const BITRATE: i32 = 128_000;

pub struct Capture {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Capture {
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Why a capture ended by itself.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Ended {
    Stopped,
    /// The app's process is gone.
    Closed,
    /// WASAPI refused (old Windows, device lost...).
    Failed,
}

/// Starts capturing `pid` (u32::MAX = test tone). `on_end` runs on the capture thread
/// when it ends by itself.
pub fn start(core: Shared, pid: u32, on_end: impl FnOnce(Ended) + Send + 'static) -> Capture {
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let handle = std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || {
            let ended = run(&core, pid, &s2);
            core.st.lock().unwrap().level = 0.0;
            if ended != Ended::Stopped {
                on_end(ended);
            }
        })
        .ok();
    Capture { stop, handle }
}

/// Sends encoded frames and keeps level / rate up to date.
struct Out<'a> {
    core: &'a Shared,
    enc: OpusEnc,
    pacer: Pacer,
    level: f32,
    bytes: usize,
    since: Instant,
}

impl<'a> Out<'a> {
    fn new(core: &'a Shared) -> Result<Self, String> {
        let now = Instant::now();
        Ok(Out { core, enc: OpusEnc::new(BITRATE)?, pacer: Pacer::new(now), level: 0.0, bytes: 0, since: now })
    }

    fn feed(&mut self, samples: &[f32]) {
        self.pacer.push(samples);
    }

    fn flush(&mut self) {
        for frame in self.pacer.take_due(Instant::now()) {
            let p = peak(&frame);
            // Fast attack, slow release, like a level meter.
            self.level = if p > self.level { p } else { self.level * 0.85 + p * 0.15 };
            match self.enc.encode(&frame) {
                Ok(pkt) => {
                    self.bytes += pkt.len() + 6; // + WebSocket framing
                    let _ = self.core.audio_tx.try_send(pkt);
                }
                Err(e) => log::warn!("opus: {e}"),
            }
        }
        let el = self.since.elapsed().as_secs_f32();
        let mut st = self.core.st.lock().unwrap();
        st.level = self.level;
        if el >= 2.0 {
            st.kbps = ((self.bytes as f32 * 8.0 / 1000.0) / el).round() as u32;
            self.bytes = 0;
            self.since = Instant::now();
        }
    }
}

fn run(core: &Shared, pid: u32, stop: &AtomicBool) -> Ended {
    let mut out = match Out::new(core) {
        Ok(o) => o,
        Err(e) => {
            log::error!("encoder: {e}");
            return Ended::Failed;
        }
    };
    if pid == u32::MAX {
        return run_tone(&mut out, stop);
    }
    run_app(&mut out, pid, stop)
}

/// Development source: a 440 Hz tone that pulses.
fn run_tone(out: &mut Out, stop: &AtomicBool) -> Ended {
    let mut ph = 0f32;
    let mut n = 0u64;
    let chunk = FRAME / 2; // 10 ms
    let start = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let mut buf = vec![0f32; chunk * CHANNELS];
        for i in 0..chunk {
            let env = if (n / 48_000) % 2 == 0 { 0.25 } else { 0.08 };
            let v = ph.sin() * env;
            ph = (ph + 2.0 * std::f32::consts::PI * 440.0 / 48_000.0) % (2.0 * std::f32::consts::PI);
            buf[2 * i] = v;
            buf[2 * i + 1] = v;
            n += 1;
        }
        out.feed(&buf);
        out.flush();
        // Keep generating in real time.
        let target = start + std::time::Duration::from_micros(n * 1_000_000 / 48_000);
        if let Some(d) = target.checked_duration_since(Instant::now()) {
            std::thread::sleep(d);
        }
    }
    Ended::Stopped
}

#[cfg(windows)]
fn run_app(out: &mut Out, pid: u32, stop: &AtomicBool) -> Ended {
    use wasapi::{initialize_mta, AudioClient, Direction, SampleType, StreamMode, WaveFormat};
    let _ = initialize_mta();
    let fmt = WaveFormat::new(32, 32, SampleType::Float, 48_000, CHANNELS, None);
    let setup = || -> Result<_, wasapi::WasapiError> {
        let mut client = AudioClient::new_application_loopback_client(pid, true)?;
        client.initialize_client(&fmt, Direction::Capture, StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }, None)?;
        let event = client.set_get_eventhandle()?;
        let cap = client.get_audiocaptureclient()?;
        client.start_stream()?;
        Ok((client, event, cap))
    };
    let (client, event, cap) = match setup() {
        Ok(x) => x,
        Err(e) => {
            log::error!("capture setup for pid {pid}: {e}");
            return Ended::Failed;
        }
    };
    let bytes_per_frame = 4 * CHANNELS;
    let mut raw = vec![0u8; 48_000 * bytes_per_frame]; // 1 s, more than any packet
    let mut samples: Vec<f32> = Vec::with_capacity(48_000 * CHANNELS);
    let mut alive_check = Instant::now();
    let mut gain_check = Instant::now() - std::time::Duration::from_secs(1);
    let mut target_gain = 1.0f32;
    let mut gain = 1.0f32;
    let ended = loop {
        if gain_check.elapsed().as_millis() >= 200 {
            gain_check = Instant::now();
            target_gain = mixer_gain(out.core, pid);
        }
        if stop.load(Ordering::Relaxed) {
            break Ended::Stopped;
        }
        // Wakes on new audio, or every 10 ms to keep the pacer (and silence) going.
        let _ = event.wait_for_event(10);
        loop {
            match cap.get_next_packet_size() {
                Ok(Some(n)) if n > 0 => {}
                Ok(_) => break,
                Err(e) => {
                    log::warn!("capture: {e}");
                    break;
                }
            }
            match cap.read_from_device(&mut raw) {
                Ok((frames, _info)) => {
                    let n = frames as usize * CHANNELS;
                    samples.clear();
                    samples.extend(raw[..n * 4].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                    // Glide to a new mixer volume instead of jumping (no clicks).
                    gain += (target_gain - gain) * 0.3;
                    if gain != 1.0 {
                        for x in samples.iter_mut() {
                            *x = (*x * gain).clamp(-1.0, 1.0);
                        }
                    }
                    out.feed(&samples);
                }
                Err(e) => {
                    log::warn!("capture read: {e}");
                    break;
                }
            }
        }
        out.flush();
        if alive_check.elapsed().as_secs() >= 2 {
            alive_check = Instant::now();
            if !process_alive(pid) {
                break Ended::Closed;
            }
        }
    };
    let _ = client.stop_stream();
    ended
}

/// Application loopback hands over the sound after the app's volume-mixer slider.
/// Listeners should not depend on how loud the host listens, so undo it: an app at
/// 25 % is sent 4x louder (what it plays at 100 %). Capped so a nearly silent slider
/// doesn't turn noise into a roar.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn gain_for_volume(volume: f32) -> f32 {
    if !(volume > 0.0) {
        return 1.0; // muted / unknown: nothing to restore
    }
    (1.0 / volume).clamp(1.0, 20.0)
}

#[cfg(windows)]
fn mixer_gain(core: &Shared, pid: u32) -> f32 {
    let st = core.st.lock().unwrap();
    st.apps.iter().find(|a| a.pid == pid).map(|a| gain_for_volume(a.volume)).unwrap_or(1.0)
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let mut sys = sysinfo::System::new();
    let p = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[p]), true, sysinfo::ProcessRefreshKind::nothing());
    sys.process(p).is_some()
}

#[cfg(not(windows))]
fn run_app(_out: &mut Out, pid: u32, _stop: &AtomicBool) -> Ended {
    log::error!("capturing app {pid} is only supported on Windows");
    Ended::Failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_volume_is_undone() {
        assert_eq!(gain_for_volume(1.0), 1.0);
        assert_eq!(gain_for_volume(0.5), 2.0);
        assert!((gain_for_volume(0.06) - 16.666).abs() < 0.01);
        assert_eq!(gain_for_volume(0.01), 20.0);
        assert_eq!(gain_for_volume(0.0), 1.0);
        assert_eq!(gain_for_volume(f32::NAN), 1.0);
    }
}
