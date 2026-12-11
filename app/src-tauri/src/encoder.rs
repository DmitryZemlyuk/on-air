//! Turns captured samples into 20 ms frames for Opus.
//!
//! The sound card's clock, not the PC's, sets the pace: every full frame is sent as
//! soon as it is captured. (Pacing by the PC clock meant the two clocks slowly drifted
//! apart, and every few minutes a bit of audio was cut or a bit of silence was
//! inserted – a short stutter for listeners.) Listeners' browsers absorb small bursts
//! and drift on their own.
//!
//! Application loopback delivers nothing at all while an app is silent, so when no
//! audio has come for a while, silent frames keep the stream going at the PC's pace.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

pub const RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Samples per channel in one 20 ms frame.
pub const FRAME: usize = 960;
const FRAME_LEN: usize = FRAME * CHANNELS;
/// No audio for this long: the app is silent, send silence.
const SILENCE_AFTER: Duration = Duration::from_millis(200);
/// A backlog this large means something stalled for a long time: keep only the newest.
const MAX_BUFFERED: usize = FRAME_LEN * 50; // 1 s
const KEEP_BUFFERED: usize = FRAME_LEN * 5; // 100 ms

pub struct Pacer {
    buf: VecDeque<f32>,
    /// When the last frame was sent.
    last_out: Instant,
    /// Silent frames sent since `last_out` was set by real audio.
    idle_sent: u64,
}

impl Pacer {
    pub fn new(now: Instant) -> Self {
        Pacer { buf: VecDeque::with_capacity(FRAME_LEN * 8), last_out: now, idle_sent: 0 }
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

    /// Frames ready to send (each FRAME_LEN interleaved samples).
    pub fn take_due(&mut self, now: Instant) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        while self.buf.len() >= FRAME_LEN {
            out.push(self.buf.drain(..FRAME_LEN).collect());
        }
        if !out.is_empty() {
            self.last_out = now;
            self.idle_sent = 0;
            return out;
        }
        let idle = now.saturating_duration_since(self.last_out);
        if idle < SILENCE_AFTER {
            return out;
        }
        // Silence at the PC's pace from the last real frame on (the first ones in a
        // burst, so the timeline has no hole).
        let due = idle.as_millis() as u64 / 20;
        if due > self.idle_sent + 50 {
            self.idle_sent = due - 1; // after a long stall don't burst seconds of silence
        }
        while self.idle_sent < due {
            let mut f: Vec<f32> = self.buf.drain(..).collect(); // a partial frame, if any
            f.resize(FRAME_LEN, 0.0);
            out.push(f);
            self.idle_sent += 1;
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
    fn captured_audio_passes_through_whatever_the_timing() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        let mut total = 0;
        // Irregular delivery: 10 ms, 30 ms, 70 ms chunks, checked at odd moments.
        for (i, ms) in [10usize, 30, 70, 10, 10, 50, 20].iter().cycle().take(70).enumerate() {
            p.push(&vec![0.5; FRAME_LEN * ms / 20]);
            let f = p.take_due(t0 + Duration::from_millis(i as u64 * 13));
            assert!(f.iter().all(|f| f.len() == FRAME_LEN && peak(f) > 0.0));
            total += f.len();
        }
        let pushed: usize = [10usize, 30, 70, 10, 10, 50, 20].iter().cycle().take(70).sum::<usize>() / 20;
        assert_eq!(total, pushed, "nothing cut, no silence inserted");
    }

    #[test]
    fn silence_only_when_the_app_is_quiet() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        p.push(&vec![0.5; FRAME_LEN]);
        assert_eq!(p.take_due(t0).len(), 1);
        // A late delivery (150 ms) is not silence.
        assert!(p.take_due(t0 + Duration::from_millis(150)).is_empty());
        // 300 ms without audio: 15 silent frames, keeping the timeline whole.
        let f = p.take_due(t0 + Duration::from_millis(300));
        assert_eq!(f.len(), 15);
        assert!(f.iter().all(|f| peak(f) == 0.0));
        // Then one more every 20 ms.
        assert_eq!(p.take_due(t0 + Duration::from_millis(340)).len(), 2);
        // Audio is back: sent right away, silence stops.
        p.push(&vec![0.5; FRAME_LEN]);
        assert_eq!(p.take_due(t0 + Duration::from_millis(345)).len(), 1);
        assert!(p.take_due(t0 + Duration::from_millis(400)).is_empty());
    }

    #[test]
    fn huge_backlog_is_trimmed() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        p.push(&vec![0.1; FRAME_LEN * 200]);
        assert!(p.buf.len() <= KEEP_BUFFERED);
        assert_eq!(p.take_due(t0).len(), 5);
    }

    #[test]
    fn long_stall_does_not_burst() {
        let t0 = Instant::now();
        let mut p = Pacer::new(t0);
        let f = p.take_due(t0 + Duration::from_secs(10));
        assert!(f.len() <= 1, "{}", f.len());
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
