//! Turns captured samples into a steady stream of 20 ms Opus frames.
//!
//! Application loopback delivers nothing while the app is silent and sometimes delivers
//! in bursts. Listeners need a frame every 20 ms, so the pacer follows a wall clock:
//! it sends captured audio when it has a full frame, fills real gaps with silence, and
//! drops the oldest audio when too much has piled up (keeps the delay low).

use std::collections::VecDeque;
use std::time::Instant;

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Samples per channel in one 20 ms frame.
pub const FRAME: usize = 960;
const FRAME_LEN: usize = FRAME * CHANNELS;
/// Gap (in frames) after which silence is inserted.
const STARVE_FRAMES: u64 = 3;
/// More than this much buffered audio (samples, interleaved) is trimmed...
const MAX_BUFFERED: usize = FRAME_LEN * 6; // 120 ms
/// ...down to this.
const KEEP_BUFFERED: usize = FRAME_LEN * 2; // 40 ms

pub struct Pacer {
    buf: VecDeque<f32>,
    start: Instant,
    sent: u64,
}

impl Pacer {
    pub fn new(now: Instant) -> Self {
        Pacer { buf: VecDeque::with_capacity(MAX_BUFFERED * 2), start: now, sent: 0 }
    }

    /// Adds interleaved stereo samples.
    pub fn push(&mut self, samples: &[f32]) {
        self.buf.extend(samples.iter().copied());
        if self.buf.len() > MAX_BUFFERED {
            let mut drop = self.buf.len() - KEEP_BUFFERED;
            drop -= drop % CHANNELS;
            self.buf.drain(..drop);
        }
    }

    /// Frames due by `now` (each FRAME_LEN interleaved samples).
    pub fn take_due(&mut self, now: Instant) -> Vec<Vec<f32>> {
        let due = now.duration_since(self.start).as_millis() as u64 / 20 + 1;
        // After a long stall (sleep, debugger) don't try to catch up a backlog.
        if due > self.sent + 50 {
            self.sent = due - 1;
        }
        let mut out = Vec::new();
        while self.sent < due {
            if self.buf.len() >= FRAME_LEN {
                out.push(self.buf.drain(..FRAME_LEN).collect());
            } else if self.sent + STARVE_FRAMES <= due {
                // Nothing (or a partial frame) for a while: the app is silent.
                let mut f: Vec<f32> = self.buf.drain(..).collect();
                f.resize(FRAME_LEN, 0.0);
                out.push(f);
            } else {
                break;
            }
            self.sent += 1;
        }
        out
    }
}

pub fn peak(frame: &[f32]) -> f32 {
    frame.iter().fold(0.0f32, |m, s| m.max(s.abs())).min(1.0)
}

pub struct OpusEnc {
    enc: opus::Encoder,
    out: Vec<u8>,
}

impl OpusEnc {
    pub fn new(bitrate: i32) -> Result<Self, String> {
        let mut enc = opus::Encoder::new(RATE, opus::Channels::Stereo, opus::Application::Audio).map_err(|e| e.to_string())?;
        enc.set_bitrate(opus::Bitrate::Bits(bitrate)).map_err(|e| e.to_string())?;
        enc.set_inband_fec(true).map_err(|e| e.to_string())?;
        enc.set_packet_loss_perc(5).map_err(|e| e.to_string())?;
        Ok(OpusEnc { enc, out: vec![0u8; 4000] })
    }

    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>, String> {
        let n = self.enc.encode_float(frame, &mut self.out).map_err(|e| e.to_string())?;
        Ok(self.out[..n].to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn steady_audio_passes_through() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        let mut total = 0;
        for i in 0..50u64 {
            p.push(&vec![0.5; FRAME_LEN / 2]); // 10 ms chunks
            p.push(&vec![0.5; FRAME_LEN / 2]);
            let f = p.take_due(t0 + Duration::from_millis(i * 20 + 5));
            assert!(f.iter().all(|f| f.len() == FRAME_LEN));
            total += f.len();
        }
        assert_eq!(total, 50);
    }

    #[test]
    fn silence_fills_gaps_but_not_jitter() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        // 30 ms late is jitter: wait.
        assert_eq!(p.take_due(t0 + Duration::from_millis(30)).len(), 0);
        // 60 ms with nothing: the frames overdue by 40 ms or more become silence.
        let f = p.take_due(t0 + Duration::from_millis(60));
        assert_eq!(f.len(), 2);
        assert!(f.iter().all(|f| peak(f) == 0.0));
    }

    #[test]
    fn backlog_is_trimmed() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        p.push(&vec![0.1; FRAME_LEN * 20]);
        assert!(p.buf.len() <= KEEP_BUFFERED);
        let f = p.take_due(t0 + Duration::from_millis(5));
        assert_eq!(f.len(), 1);
    }

    #[test]
    fn long_stall_does_not_burst() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        let f = p.take_due(t0 + Duration::from_secs(10));
        assert!(f.len() <= 3, "{}", f.len());
    }

    #[test]
    fn opus_encodes_a_tone() {
        let mut e = OpusEnc::new(128_000).unwrap();
        let mut ph = 0f32;
        let mut frame = vec![0f32; FRAME_LEN];
        for i in 0..FRAME {
            let v = (ph).sin() * 0.3;
            ph += 2.0 * std::f32::consts::PI * 440.0 / 48000.0;
            frame[2 * i] = v;
            frame[2 * i + 1] = v;
        }
        let pkt = e.encode(&frame).unwrap();
        assert!(pkt.len() > 50 && pkt.len() < 1500, "{}", pkt.len());
    }
}
