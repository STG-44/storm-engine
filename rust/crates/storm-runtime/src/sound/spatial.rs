use glam::Vec3;
use rodio::{Source, source::ChannelVolume};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

pub(super) struct Listener {
    pub(super) position: Vec3,
    pub(super) right: Vec3,
}

impl Default for Listener {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            right: Vec3::X,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Emitter {
    pub(super) position: Vec3,
    pub(super) min_distance: f32,
    pub(super) max_distance: f32,
}

pub(super) struct SpatialVoice {
    pub(super) emitter: Emitter,
    gains: Arc<AtomicU64>,
}

impl SpatialVoice {
    pub(super) fn new(emitter: Emitter, listener: &Listener) -> Self {
        let voice = Self {
            emitter,
            gains: Arc::new(AtomicU64::new(0)),
        };
        voice.update(listener);
        voice
    }

    pub(super) fn update(&self, listener: &Listener) {
        let offset = self.emitter.position - listener.position;
        let distance = offset.length();
        let min = self.emitter.min_distance.max(0.0);
        let max = self.emitter.max_distance;
        // A usable authored range follows the original linear rolloff.
        let volume = if max.is_finite() && max > min {
            ((max - distance) / (max - min)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pan = offset
            .normalize_or_zero()
            .dot(listener.right)
            .clamp(-1.0, 1.0);
        let left = volume * (0.5 * (1.0 - pan)).sqrt();
        let right = volume * (0.5 * (1.0 + pan)).sqrt();
        self.gains.store(
            u64::from(left.to_bits()) | (u64::from(right.to_bits()) << 32),
            Ordering::Relaxed,
        );
    }

    pub(super) fn source<S: Source>(&self, input: S) -> impl Source + use<S> {
        let gains = Arc::clone(&self.gains);
        // Apply both channels from one snapshot on the device thread. The
        // uniform adapter keeps span lengths valid after the mono downmix.
        let channels = input.channels();
        let rate = input.sample_rate();
        let input = rodio::source::UniformSourceIterator::new(input, channels, rate);
        ChannelVolume::new(input, vec![0.0; 2]).periodic_access(
            Duration::from_millis(5),
            move |source| {
                let packed = gains.load(Ordering::Relaxed);
                source.set_volume(0, f32::from_bits(packed as u32));
                source.set_volume(1, f32::from_bits((packed >> 32) as u32));
            },
        )
    }
}
