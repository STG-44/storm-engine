//! Packed Storm GRS 1.00 grass patches.
use crate::{FormatError, word};
use std::ops::Range;

const HEADER: usize = 28;
const BLOCK: usize = 28;
const BLADE: usize = 8;
const MAX_PER_BLOCK: usize = 24;

#[derive(Clone, Copy, Debug)]
pub struct Blade {
    pub position: [f32; 3],
    pub width: u8,
    pub height: u8,
    pub frame: u8,
    pub angle: u8,
}

#[derive(Debug)]
pub struct GrassBlock {
    pub center: [f32; 2],
    pub heights: [f32; 2],
    pub blades: Range<usize>,
    pub counts: [usize; 4],
}

#[derive(Debug)]
pub struct GrassPatch {
    pub blocks: Vec<GrassBlock>,
    pub blades: Vec<Blade>,
}

impl GrassPatch {
    pub fn read(bytes: &[u8]) -> Result<Self, FormatError> {
        if bytes.get(..8) != Some(b"Grss1.00") || bytes.len() < HEADER {
            return Err(FormatError("invalid GRS header"));
        }
        let width = word(bytes, 2) as usize;
        let height = word(bytes, 3) as usize;
        let [x, z] = [4, 5].map(|index| f32::from_bits(word(bytes, index)));
        let count = word(bytes, 6) as usize;
        if !(1..=100_000).contains(&width)
            || !(1..=100_000).contains(&height)
            || !x.is_finite()
            || !z.is_finite()
        {
            return Err(FormatError("invalid GRS minimap bounds"));
        }
        let data_start = width
            .checked_mul(height)
            .and_then(|blocks| blocks.checked_mul(BLOCK))
            .and_then(|size| size.checked_add(HEADER))
            .ok_or(FormatError("GRS minimap size overflow"))?;
        let required = count
            .checked_mul(BLADE)
            .and_then(|size| size.checked_add(data_start))
            .ok_or(FormatError("GRS blade table size overflow"))?;
        if required != bytes.len() {
            return Err(FormatError("GRS file size mismatch"));
        }
        let mut blocks = Vec::new();
        let mut blades = Vec::with_capacity(count);
        for (index, record) in bytes[HEADER..data_start].chunks_exact(BLOCK).enumerate() {
            let start = word(record, 0) as usize;
            let counts = std::array::from_fn(|i| word(record, i + 1) as usize);
            let heights = [5, 6].map(|i| f32::from_bits(word(record, i)));
            if counts[0] > MAX_PER_BLOCK
                || counts.windows(2).any(|lod| lod[0] < lod[1])
                || start != blades.len()
                || start + counts[0] > count
            {
                return Err(FormatError("invalid GRS blade ranges"));
            }
            if counts[0] == 0 {
                continue;
            }
            if !heights.into_iter().all(f32::is_finite) || heights[0] > heights[1] {
                return Err(FormatError("invalid GRS block height"));
            }
            let origin = [x + (index % width) as f32, z + (index / width) as f32];
            let end = start + counts[0];
            for blade in
                bytes[data_start + start * BLADE..data_start + end * BLADE].chunks_exact(BLADE)
            {
                let y = f32::from_bits(word(blade, 1));
                if blade[0] >= 32 || blade[1] >= 32 || !y.is_finite() {
                    return Err(FormatError("invalid GRS blade position"));
                }
                blades.push(Blade {
                    position: [
                        origin[0] + f32::from(blade[0]) / 32.0,
                        y,
                        origin[1] + f32::from(blade[1]) / 32.0,
                    ],
                    width: blade[2] & 15,
                    height: blade[2] >> 4,
                    frame: blade[3] & 15,
                    angle: blade[3] >> 4,
                });
            }
            blocks.push(GrassBlock {
                center: origin.map(|axis| axis + 0.5),
                heights,
                blades: start..end,
                counts,
            });
        }
        if blades.len() != count {
            return Err(FormatError("unreferenced GRS blade data"));
        }
        Ok(Self { blocks, blades })
    }
}
