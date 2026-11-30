//! SEA::BuildVolumeTexture and the independent Realize bump animation.
use super::{CELLS, FRAMES, Frames, SIDE, frame_normal, normalize};
use anyhow::{Result, ensure};
use std::sync::Arc;

pub const BUMP_MIPS: usize = 4;

#[derive(Debug)]
pub struct BumpVolume {
    pub mips: [Vec<u8>; BUMP_MIPS],
}

#[derive(Clone, Debug)]
pub struct Bump {
    pub scale: f32,
    pub speed: f32,
    pub phase: f32,
    pub simple: bool,
    frames: Arc<Frames>,
}

impl Bump {
    pub(super) fn new(frames: Arc<Frames>) -> Self {
        Self {
            scale: 0.1,
            speed: 1.0,
            phase: 0.0,
            simple: false,
            frames,
        }
    }

    pub fn volume(&self) -> &Arc<BumpVolume> {
        self.frames.bump[usize::from(self.simple)]
            .get_or_init(|| Arc::new(build_volume(&self.frames, self.simple)))
    }

    pub(super) fn next_phase(&self, elapsed: f32) -> Result<f32> {
        let next = self.phase + elapsed * self.speed;
        ensure!(next.is_finite(), "SEA bump animation overflow");
        // The volume wraps along its frame axis just as it does in X/Z.
        Ok(if next < 1.0 { next } else { next.fract() })
    }
}

fn build_volume(frames: &Frames, simple: bool) -> BumpVolume {
    let vectors = frames
        .heights
        .iter()
        .flat_map(|frame| {
            (0..CELLS).map(move |index| {
                let [x, y, z] = frame_normal(frame, index);
                if simple {
                    normalize([100.0 * x, y, 100.0 * z])
                } else {
                    [x, y, z]
                }
            })
        })
        .collect::<Vec<_>>();
    let mips = std::array::from_fn(|level| {
        let block = 1 << level;
        let side = SIDE >> level;
        let depth = FRAMES >> level;
        let mut bytes = Vec::with_capacity(side * side * depth * 4);
        for frame in 0..depth {
            for row in 0..side {
                for col in 0..side {
                    let mut average = [0.0; 3];
                    for k in frame * block..(frame + 1) * block {
                        for z in row * block..(row + 1) * block {
                            for x in col * block..(col + 1) * block {
                                for (sum, value) in
                                    average.iter_mut().zip(vectors[k * CELLS + z * SIDE + x])
                                {
                                    *sum += value;
                                }
                            }
                        }
                    }
                    let pack =
                        |v: f32| ((v / (block * block * block) as f32 * 0.5 + 0.5) * 255.0) as u8;
                    let [x, y, z] = average.map(pack);
                    // C++ ARGB(0x80, blue, green, red), with blue repeated in simple mode.
                    bytes.extend([z, if simple { z } else { y }, x, 128]);
                }
            }
        }
        bytes
    });
    BumpVolume { mips }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bump_volume_packs_both_modes_and_mip_extents() -> Result<()> {
        let mut heights = vec![vec![0; CELLS]; FRAMES];
        heights[0][0] = 255;
        let mut bump = Bump::new(Arc::new(Frames::new(heights)?));
        let full = bump.volume().clone();
        assert_eq!(&full.mips[0][4..8], &[127, 241, 184, 128]);
        for (level, bytes) in full.mips.iter().enumerate() {
            assert_eq!(bytes.len(), (SIDE >> level).pow(2) * (FRAMES >> level) * 4);
            assert_eq!(&bytes[bytes.len() - 4..], &[127, 255, 127, 128]);
        }
        bump.simple = true;
        assert_eq!(&bump.volume().mips[0][4..8], &[127, 127, 254, 128]);
        bump.simple = false;
        assert!(Arc::ptr_eq(&full, bump.volume()));
        Ok(())
    }
}
