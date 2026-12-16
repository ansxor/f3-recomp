//! `runtime/frontend/audio_pacer.{hpp,cpp}`: SDL audio-stream queue pacing.
//!
//! The pacer keeps the queued audio lead near the target frame count, drops a backlog above the
//! configured cap, and returns a frequency ratio that nudges the resampler.

/// `AudioPacer::Config`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPacerConfig {
    pub rate: u32,
    pub target_frames: usize,
    pub max_queue_ms: u32,
    pub throttle: bool,
}

impl AudioPacerConfig {
    /// C++ default member initialisers: `max_queue_ms = 50`, `throttle = true`.
    pub fn new(rate: u32, target_frames: usize) -> AudioPacerConfig {
        AudioPacerConfig {
            rate,
            target_frames,
            max_queue_ms: 50,
            throttle: true,
        }
    }
}

/// `AudioPacer::Action`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPacerAction {
    pub drop_backlog: bool,
    pub lead_silence_frames: usize,
}

/// `AudioPacer::Stats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPacerStats {
    pub drops: u64,
    pub queue_sum: u64,
    pub queue_samples: u64,
    pub queue_max: u64,
}

/// `AudioPacer`.
#[derive(Clone, Copy, Debug)]
pub struct AudioPacer {
    config: AudioPacerConfig,
    stats: AudioPacerStats,
    average: f64,
}

impl AudioPacer {
    pub fn new(config: AudioPacerConfig) -> AudioPacer {
        AudioPacer {
            config,
            stats: AudioPacerStats::default(),
            average: config.target_frames as f64,
        }
    }

    fn cap_frames(&self) -> usize {
        let extra = u64::from(self.config.rate) * u64::from(self.config.max_queue_ms) / 1000;
        self.config
            .target_frames
            .saturating_add(usize::try_from(extra).unwrap_or(usize::MAX))
    }

    pub fn before_push(
        &mut self,
        mut queued_frames: usize,
        chunk_frames: usize,
    ) -> AudioPacerAction {
        let mut action = AudioPacerAction::default();
        if !self.config.throttle {
            return action;
        }
        if queued_frames > self.cap_frames() {
            action.drop_backlog = true;
            self.stats.drops += 1;
            queued_frames = 0;
        }
        if queued_frames == 0 {
            self.average = self.config.target_frames as f64;
            if chunk_frames < self.config.target_frames {
                action.lead_silence_frames = self.config.target_frames - chunk_frames;
            }
        }
        action
    }

    pub fn after_push(&mut self, queued_frames: usize) -> f64 {
        self.stats.queue_sum += queued_frames as u64;
        self.stats.queue_samples += 1;
        self.stats.queue_max = self.stats.queue_max.max(queued_frames as u64);
        if !self.config.throttle || self.config.target_frames == 0 {
            return 1.0;
        }
        self.average += (queued_frames as f64 - self.average) / 64.0;
        let error = ((self.average - self.config.target_frames as f64)
            / self.config.target_frames as f64)
            .clamp(-1.0, 1.0);
        1.0 + 0.005 * error
    }

    pub fn reset(&mut self) {
        self.average = self.config.target_frames as f64;
    }

    pub fn stats(&self) -> &AudioPacerStats {
        &self.stats
    }

    pub fn target_frames(&self) -> usize {
        self.config.target_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pacer() -> AudioPacer {
        AudioPacer::new(AudioPacerConfig::new(48_000, 960))
    }

    #[test]
    fn unthrottled_pacer_never_acts_or_smooths() {
        let mut config = AudioPacerConfig::new(48_000, 960);
        config.throttle = false;
        let mut pacer = AudioPacer::new(config);
        let action = pacer.before_push(1_000_000, 0);
        assert_eq!(action, AudioPacerAction::default());
        assert_eq!(pacer.after_push(1_000_000), 1.0);
        assert_eq!(pacer.stats().queue_samples, 1);
        assert_eq!(pacer.stats().queue_max, 1_000_000);
        assert_eq!(pacer.stats().drops, 0);
    }

    #[test]
    fn empty_queue_leads_with_silence_up_to_the_target() {
        let mut pacer = pacer();
        let action = pacer.before_push(0, 100);
        assert!(!action.drop_backlog);
        assert_eq!(action.lead_silence_frames, 860);
        let action = pacer.before_push(0, 960);
        assert_eq!(action.lead_silence_frames, 0);
        let action = pacer.before_push(0, 1000);
        assert_eq!(action.lead_silence_frames, 0);
    }

    #[test]
    fn backlog_above_cap_drops_and_counts() {
        let mut pacer = pacer();
        // 960 + 48000 * 50 / 1000 = 3360 frames.
        assert!(!pacer.before_push(3360, 960).drop_backlog);
        let action = pacer.before_push(3361, 960);
        assert!(action.drop_backlog);
        assert_eq!(action.lead_silence_frames, 0);
        assert_eq!(pacer.stats().drops, 1);
    }

    #[test]
    fn queue_below_target_is_kept_when_the_cap_exceeds_usize() {
        let mut pacer = AudioPacer::new(AudioPacerConfig {
            rate: 1000,
            target_frames: usize::MAX,
            max_queue_ms: 1,
            throttle: true,
        });
        assert_eq!(pacer.before_push(1, 1), AudioPacerAction::default());
    }

    #[test]
    fn ratio_tracks_average_queue_error() {
        let mut pacer = pacer();
        // Empty queue resets the average to the target: no correction yet.
        assert_eq!(pacer.after_push(960), 1.0);
        // One sample above the target moves the average by delta/64.
        let ratio = pacer.after_push(960 + 64 * 960);
        let average: f64 = 960.0 + (960.0 * 64.0) / 64.0;
        let expected = 1.0 + 0.005 * ((average - 960.0) / 960.0).clamp(-1.0, 1.0);
        assert!((ratio - expected).abs() < 1e-12);
        assert!(ratio > 1.0 && ratio <= 1.005);
        assert_eq!(pacer.stats().queue_samples, 2);
        assert_eq!(pacer.stats().queue_max, 960 + 64 * 960);
        assert_eq!(pacer.stats().queue_sum, 960 + 960 + 64 * 960);
    }

    #[test]
    fn ratio_saturates_at_the_error_limits() {
        let mut pacer = pacer();
        pacer.before_push(0, 0);
        for _ in 0..1_000 {
            pacer.after_push(usize::MAX / 4096);
        }
        assert!((pacer.after_push(usize::MAX / 4096) - 1.005).abs() < 1e-12);
        pacer.reset();
        let ratio = pacer.after_push(0);
        // One empty sample moves the average 1/64 of the way to zero.
        let expected = 1.0 - 0.005 * (15.0 / 960.0);
        assert!((ratio - expected).abs() < 1e-12);
        assert!(ratio < 1.0 && ratio > 0.999);
    }

    #[test]
    fn zero_target_disables_smoothing() {
        let mut pacer = AudioPacer::new(AudioPacerConfig::new(48_000, 0));
        assert_eq!(pacer.after_push(0), 1.0);
        assert_eq!(pacer.target_frames(), 0);
        assert_eq!(pacer.stats().queue_samples, 1);
    }
}
