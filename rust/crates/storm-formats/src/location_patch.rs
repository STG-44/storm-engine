//! Native PTC walk meshes, following src/libs/location/include/ptc.h.
use crate::{FormatError, word};

#[derive(Clone, Debug)]
pub struct Triangle {
    pub vertices: [u16; 3],
    pub normal: u16,
    pub neighbors: [i16; 3],
    pub material: u8,
    pub flags: u8,
}

#[derive(Clone, Debug)]
pub struct LocationPatch {
    pub bounds: [[f32; 3]; 2],
    pub triangles: Vec<Triangle>,
    pub vertices: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub grid_size: [usize; 2],
    pub cells: Vec<[u32; 2]>,
    pub cell_triangles: Vec<u16>,
    pub route_stride: usize,
    pub routes: Vec<u8>,
    pub materials: Vec<[u8; 16]>,
}

impl LocationPatch {
    /// Find the surface nearest the supplied Y in the native X/Z map cell.
    /// The cell can contain several overlapping decks.
    pub fn find_node(&self, [x, y, z]: [f32; 3]) -> Option<(usize, f32)> {
        if ![x, y, z].into_iter().all(f32::is_finite) {
            return None;
        }
        let [[min_x, _, min_z], [max_x, _, max_z]] = self.bounds;
        let [rows, cols] = self.grid_size;
        let col = ((x - min_x) / ((max_x - min_x) / cols as f32)).trunc();
        let row = ((z - min_z) / ((max_z - min_z) / rows as f32)).trunc();
        if col < 0.0 || col >= cols as f32 || row < 0.0 || row >= rows as f32 {
            return None;
        }
        let [start, size] = self.cells[row as usize * cols + col as usize];
        let mut nearest = None;
        let mut distance = f32::INFINITY;
        for &index in &self.cell_triangles[start as usize..(start + size) as usize] {
            let triangle = &self.triangles[usize::from(index)];
            let points = triangle
                .vertices
                .map(|vertex| self.vertices[usize::from(vertex)]);
            let inside = (0..3).all(|i| {
                let [sx, _, sz] = points[i];
                let [ex, _, ez] = points[(i + 1) % 3];
                let nx = -(ez - sz);
                let nz = ex - sx;
                x * nx + z * nz <= sx * nx + sz * nz
            });
            if !inside {
                continue;
            }
            let Some(height) = self.floor(usize::from(index), x, z) else {
                continue;
            };
            let difference = (y - height).abs();
            if difference < distance {
                distance = difference;
                nearest = Some((usize::from(index), height));
            }
        }
        nearest
    }

    /// Height of an already selected triangle, including the native bearing offset.
    pub fn floor(&self, node: usize, x: f32, z: f32) -> Option<f32> {
        let triangle = self.triangles.get(node)?;
        let [nx, ny, nz] = self.normals[usize::from(triangle.normal)];
        if ny == 0.0 {
            return None;
        }
        let [sx, sy, sz] = self.vertices[usize::from(triangle.vertices[0])];
        let plane = nx * sx + ny * sy + nz * sz;
        let height = (f64::from(plane - nx * x - nz * z) / f64::from(ny) + 0.0001) as f32;
        height.is_finite().then_some(height)
    }

    pub fn vertex_center(&self) -> [f32; 3] {
        let mut center = [0.0; 3];
        for vertex in &self.vertices {
            for (sum, value) in center.iter_mut().zip(vertex) {
                *sum += value;
            }
        }
        let scale = 1.0 / self.vertices.len().max(1) as f32;
        center.map(|sum| sum * scale)
    }

    pub fn read(bytes: &[u8]) -> Result<Self, FormatError> {
        const HEADER: usize = 76;
        if bytes.len() < HEADER || &bytes[..4] != b"PTC " {
            return Err(FormatError("invalid PTC header"));
        }
        let material_bytes = match &bytes[8..12] {
            b"1.00" => 0,
            b"1.01" => 260,
            _ => return Err(FormatError("unsupported PTC version")),
        };
        let [
            triangles,
            vertices,
            normals,
            rows,
            columns,
            indices,
            route_stride,
        ] = std::array::from_fn(|i| word(bytes, i + 6) as i32 as usize);
        let bounds = [vector(bytes, 13), vector(bytes, 16)];
        if triangles == 0
            || vertices < 3
            || [normals, rows, columns, indices, route_stride].contains(&0)
            || bounds.iter().flatten().any(|v| !v.is_finite())
            || bounds[0][0] >= bounds[1][0]
            || bounds[0][1] > bounds[1][1]
            || bounds[0][2] >= bounds[1][2]
        {
            return Err(FormatError("invalid PTC dimensions"));
        }

        let mut rest = &bytes[HEADER..];
        let mut block = |count: usize, width: usize| {
            let size = count
                .checked_mul(width)
                .ok_or(FormatError("PTC block size overflow"))?;
            let (data, tail) = rest
                .split_at_checked(size)
                .ok_or(FormatError("truncated PTC block"))?;
            rest = tail;
            Ok::<_, FormatError>(data)
        };
        let triangle_bytes = block(triangles, 16)?;
        let vertex_bytes = block(vertices, 12)?;
        let normal_bytes = block(normals, 12)?;
        let cells = block(
            rows.checked_mul(columns)
                .ok_or(FormatError("PTC grid size overflow"))?,
            8,
        )?;
        let cell_triangles = block(indices, 2)?;
        let routes = block(triangles, route_stride)?;
        let material_data = block(material_bytes, 1)?;
        if !rest.is_empty() {
            return Err(FormatError("trailing PTC data"));
        }

        let triangle_list = triangle_bytes
            .chunks_exact(16)
            .map(|data| {
                let values: [u16; 7] = std::array::from_fn(|i| half(data, i));
                let [a, b, c, normal, ab, bc, ca] = values;
                let neighbors = [ab as i16, bc as i16, ca as i16];
                if [a, b, c].iter().any(|&i| usize::from(i) >= vertices)
                    || usize::from(normal) >= normals
                    || neighbors.iter().any(|&i| i >= 0 && i as usize >= triangles)
                {
                    return Err(FormatError("PTC triangle index out of bounds"));
                }
                Ok(Triangle {
                    vertices: [a, b, c],
                    normal,
                    neighbors,
                    material: data[14],
                    flags: data[15],
                })
            })
            .collect::<Result<_, _>>()?;
        let cells = cells
            .chunks_exact(8)
            .map(|data| {
                let [start, count] = [word(data, 0), word(data, 1)];
                if start
                    .checked_add(count)
                    .is_none_or(|end| end as usize > indices)
                {
                    return Err(FormatError("PTC cell index range out of bounds"));
                }
                Ok([start, count])
            })
            .collect::<Result<_, _>>()?;
        let cell_triangles = cell_triangles
            .chunks_exact(2)
            .map(|data| {
                let index = half(data, 0);
                if usize::from(index) >= triangles {
                    return Err(FormatError("PTC cell triangle out of bounds"));
                }
                Ok(index)
            })
            .collect::<Result<_, _>>()?;
        let materials = if material_data.is_empty() {
            Vec::new()
        } else {
            let count = word(material_data, 0) as usize;
            if count > 16 {
                return Err(FormatError("invalid PTC material count"));
            }
            material_data[4..][..count * 16]
                .chunks_exact(16)
                .map(|data| data.try_into().expect("PTC material name"))
                .collect()
        };
        Ok(Self {
            bounds,
            triangles: triangle_list,
            vertices: vectors(vertex_bytes)?,
            normals: vectors(normal_bytes)?,
            grid_size: [rows, columns],
            cells,
            cell_triangles,
            route_stride,
            routes: routes.to_vec(),
            materials,
        })
    }
}

fn half(bytes: &[u8], index: usize) -> u16 {
    u16::from_le_bytes(bytes[index * 2..][..2].try_into().expect("PTC halfword"))
}

fn vector(bytes: &[u8], index: usize) -> [f32; 3] {
    std::array::from_fn(|i| f32::from_bits(word(bytes, index + i)))
}

fn vectors(bytes: &[u8]) -> Result<Vec<[f32; 3]>, FormatError> {
    bytes
        .chunks_exact(12)
        .map(|data| {
            let value = vector(data, 0);
            if value.iter().all(|v| v.is_finite()) {
                Ok(value)
            } else {
                Err(FormatError("nonfinite PTC vector"))
            }
        })
        .collect()
}
