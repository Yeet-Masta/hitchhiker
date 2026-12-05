//! Playback at another speed without the chipmunk voice: WSOLA (waveform
//! similarity overlap-add). Sound is cut into overlapping windows taken from
//! the input `rate` times faster than they are laid down in the output; each
//! window is nudged to where it lines up best with the sound before it, so
//! the seams do not warble.

/// Window length in frames (about 32 ms at 48 kHz).
const WINDOW: usize = 1536;
/// Output advance per window: half of it, for Hann windows that sum to one.
const HOP: usize = WINDOW / 2;
/// How far a window may move, either way, to line up with the last one.
const SEEK: usize = 384;
/// The similarity search looks at every this-many-th frame, which is plenty
/// to find the alignment and keeps the cost negligible.
const STRIDE: usize = 4;

pub(super) struct Stretch {
    channels: usize,
    /// Interleaved input not consumed yet; its first frame plays at
    /// `start_us` of the media.
    input: Vec<f32>,
    start_us: i64,
    /// Where the next window is meant to start, in frames into `input`.
    target: f64,
    /// Where the sound the last window leads into starts (the last window's
    /// start plus `HOP`), in frames into `input`.
    natural: Option<usize>,
    /// The second half of the last window, already weighted, to be added to
    /// the first half of the next.
    overlap: Vec<f32>,
    /// Finished output and how much of it was handed out.
    output: Vec<f32>,
    handed: usize,
    /// Media time of `output[0]`.
    output_us: i64,
    window: Vec<f32>,
}

impl Stretch {
    pub fn new(channels: u16) -> Self {
        let channels = usize::from(channels.max(1));
        let window = (0..WINDOW)
            .map(|i| {
                let phase = std::f32::consts::PI * 2.0 * i as f32 / WINDOW as f32;
                0.5 - 0.5 * phase.cos()
            })
            .collect();
        Self {
            channels,
            input: Vec::new(),
            start_us: 0,
            target: 0.0,
            natural: None,
            overlap: vec![0.0; HOP * channels],
            output: Vec::new(),
            handed: 0,
            output_us: 0,
            window,
        }
    }

    /// Forgets everything: after a seek, or when the stream changes.
    pub fn reset(&mut self) {
        self.input.clear();
        self.target = 0.0;
        self.natural = None;
        self.overlap.fill(0.0);
        self.output.clear();
        self.handed = 0;
    }

    /// Frames of input still wanted before the next window can be made.
    pub fn wants(&self) -> usize {
        let needed = self.target as usize + SEEK + WINDOW;
        needed.saturating_sub(self.input.len() / self.channels)
    }

    /// Adds decoded input whose first frame plays at `pts_us`.
    pub fn push(&mut self, samples: &[f32], pts_us: i64) {
        if self.input.is_empty() && self.output.len() == self.handed {
            self.start_us = pts_us;
        }
        self.input.extend_from_slice(samples);
    }

    /// Copies output into `out` (times `volume`), making more as the input
    /// allows. Returns how many samples were written and the media time the
    /// first of them belongs to.
    pub fn pull(
        &mut self,
        out: &mut [f32],
        volume: f32,
        rate: f64,
        sample_rate: u32,
    ) -> (usize, Option<i64>) {
        let mut written = 0;
        let mut first = None;
        while written < out.len() {
            if self.handed == self.output.len() && !self.step(rate, sample_rate) {
                break;
            }
            if first.is_none() {
                let frames = (self.handed / self.channels) as f64;
                first = Some(
                    self.output_us + (frames * rate * 1e6 / f64::from(sample_rate)) as i64,
                );
            }
            let n = (self.output.len() - self.handed).min(out.len() - written);
            for (o, s) in out[written..written + n]
                .iter_mut()
                .zip(&self.output[self.handed..self.handed + n])
            {
                *o = s * volume;
            }
            self.handed += n;
            written += n;
        }
        (written, first)
    }

    /// Makes `HOP` more frames of output, if there is input enough.
    fn step(&mut self, rate: f64, sample_rate: u32) -> bool {
        let channels = self.channels;
        let frames = self.input.len() / channels;
        let target = self.target as usize;
        if target + SEEK + WINDOW > frames {
            return false;
        }

        // Where the window lines up best with what the last one leads into.
        let start = match self.natural {
            None => target,
            Some(natural) => {
                let low = target.saturating_sub(SEEK);
                let high = target + SEEK;
                let mut best = (f32::MIN, target);
                for candidate in (low..=high).step_by(STRIDE / 2) {
                    let score = self.similarity(natural, candidate);
                    if score > best.0 {
                        best = (score, candidate);
                    }
                }
                best.1
            }
        };

        self.output.clear();
        self.handed = 0;
        self.output_us =
            self.start_us + (start as f64 * 1e6 / f64::from(sample_rate)) as i64;
        for i in 0..HOP {
            let rise = self.window[i];
            let fall = self.window[i + HOP];
            for c in 0..channels {
                let head = self.input[(start + i) * channels + c] * rise;
                self.output.push(self.overlap[i * channels + c] + head);
                self.overlap[i * channels + c] =
                    self.input[(start + HOP + i) * channels + c] * fall;
            }
        }
        self.natural = Some(start + HOP);
        self.target += HOP as f64 * rate;

        // Drop input no later window can reach.
        let keep_from = (self.target as usize)
            .saturating_sub(SEEK)
            .min(start + HOP);
        if keep_from > 0 {
            self.input.drain(..keep_from * channels);
            self.start_us += (keep_from as f64 * 1e6 / f64::from(sample_rate)) as i64;
            self.target -= keep_from as f64;
            self.natural = Some(start + HOP - keep_from);
        }
        true
    }

    /// Cross-correlation of the first channel over half a window.
    fn similarity(&self, a: usize, b: usize) -> f32 {
        let channels = self.channels;
        let frames = self.input.len() / channels;
        let length = HOP.min(frames.saturating_sub(a.max(b)));
        (0..length)
            .step_by(STRIDE)
            .map(|i| self.input[(a + i) * channels] * self.input[(b + i) * channels])
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A steady tone comes out at the same pitch, in `1 / rate` the time.
    #[test]
    fn keeps_pitch_and_shortens() {
        let rate = 1.5;
        let sample_rate = 48_000;
        let tone: Vec<f32> = (0..sample_rate * 2)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32).sin())
            .collect();
        let mut stretch = Stretch::new(1);
        stretch.push(&tone, 0);
        let mut out = vec![0.0; sample_rate as usize];
        let (written, first) = stretch.pull(&mut out, 1.0, rate, sample_rate);
        assert_eq!(first, Some(0));
        // About (2 s - the lookahead) / 1.5 of output.
        assert!(written > 40_000, "{written}");
        // Zero crossings per second stay those of 440 Hz.
        let body = &out[4_000..written - 4_000];
        let crossings = body.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        let hz = crossings as f32 * sample_rate as f32 / body.len() as f32;
        assert!((hz - 440.0).abs() < 15.0, "{hz} Hz");
    }
}
