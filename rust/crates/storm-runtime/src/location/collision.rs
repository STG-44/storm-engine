//! Nearest segment hits on the native GM collision faces.
use glam::{Mat4, Vec3};
use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc};
use storm_core::EntityId;
use storm_formats::geometry::CollisionMesh;
use storm_render::model::native_model_matrix;

#[derive(Clone, Default)]
pub(crate) struct LocationCollisions(Rc<RefCell<BTreeMap<u64, Vec<ModelCollider>>>>);

impl LocationCollisions {
    pub(crate) fn add(&self, location: EntityId, model: EntityId, mesh: CollisionMesh) {
        self.0
            .borrow_mut()
            .entry(location.raw())
            .or_default()
            .push(ModelCollider {
                id: model,
                world_to_local: crate::model::IDENTITY,
                mesh: TraceMesh::new(mesh),
            });
    }

    pub(super) fn place(
        &self,
        location: EntityId,
        model: EntityId,
        pose: [f32; 16],
    ) -> anyhow::Result<()> {
        if let Some(colliders) = self.0.borrow_mut().get_mut(&location.raw())
            && let Some(collider) = colliders.iter_mut().find(|collider| collider.id == model)
        {
            // Conjugate the inverse back to the original GM coordinates.
            let mut inverse = native_model_matrix(pose)?.inverse().to_cols_array();
            for (index, coordinate) in inverse.iter_mut().enumerate() {
                if (index / 4 == 2) != (index % 4 == 2) {
                    *coordinate = -*coordinate;
                }
            }
            collider.world_to_local = inverse;
        }
        Ok(())
    }

    pub(super) fn remove(&self, location: EntityId) {
        self.0.borrow_mut().remove(&location.raw());
    }

    pub(crate) fn retain(&self, location: EntityId, live: impl Fn(EntityId) -> bool) {
        if let Some(models) = self.0.borrow_mut().get_mut(&location.raw()) {
            models.retain(|model| live(model.id));
        }
    }

    pub(crate) fn trace(&self, location: EntityId, start: [f32; 3], end: [f32; 3]) -> Option<f32> {
        let colliders = self.0.borrow();
        let models = colliders.get(&location.raw())?;
        let mut nearest = 1.0;
        let mut hit = false;
        for model in models {
            let start = transform(&model.world_to_local, start);
            let end = transform(&model.world_to_local, end);
            hit |= model.mesh.trace_nearest(start, end, &mut nearest);
        }
        hit.then_some(nearest)
    }

    /// Visit the world-space faces in a local collision volume.
    pub(crate) fn nearby_faces(
        &self,
        location: EntityId,
        center: Vec3,
        radius: f32,
        mut visit: impl FnMut([Vec3; 3]),
    ) {
        let locations = self.0.borrow();
        let Some(models) = locations.get(&location.raw()) else {
            return;
        };
        for model in models {
            let world_to_local = Mat4::from_cols_array(&model.world_to_local);
            let local_to_world = world_to_local.inverse();
            let local_center = world_to_local.transform_point3(center);
            let squared_enclosure = world_to_local.x_axis.truncate().length_squared()
                + world_to_local.y_axis.truncate().length_squared()
                + world_to_local.z_axis.truncate().length_squared();
            if let Some(tree) = &model.mesh.tree {
                tree.nearby(
                    &model.mesh.faces,
                    local_center,
                    radius * radius * squared_enclosure,
                    &mut |face| {
                        visit(
                            face.points.map(|point| {
                                local_to_world.transform_point3(Vec3::from_array(point))
                            }),
                        )
                    },
                );
            }
        }
    }
}

struct ModelCollider {
    id: EntityId,
    world_to_local: [f32; 16],
    mesh: TraceMesh,
}

#[derive(Default)]
pub(crate) struct TraceMesh {
    faces: Vec<Face>,
    tree: Option<Node>,
}

impl TraceMesh {
    pub(super) fn new(mesh: CollisionMesh) -> Self {
        let mut faces = mesh
            .triangles
            .into_iter()
            .map(|face| Face::new(face.map(|index| mesh.vertices[index])))
            .collect::<Vec<_>>();
        let count = faces.len();
        let tree = (count > 0).then(|| Node::build(&mut faces, 0..count));
        Self { faces, tree }
    }

    pub(crate) fn trace(&self, start: Vec3, end: Vec3) -> Option<f32> {
        let mut nearest = 1.0;
        self.trace_nearest(start.to_array(), end.to_array(), &mut nearest)
            .then_some(nearest)
    }

    fn trace_nearest(&self, start: [f32; 3], end: [f32; 3], nearest: &mut f32) -> bool {
        self.tree
            .as_ref()
            .is_some_and(|tree| tree.trace(&self.faces, start, sub(end, start), nearest))
    }
}

#[derive(Clone, Copy)]
struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
}

impl Bounds {
    fn union(self, rhs: Self) -> Self {
        Self {
            min: std::array::from_fn(|axis| self.min[axis].min(rhs.min[axis])),
            max: std::array::from_fn(|axis| self.max[axis].max(rhs.max[axis])),
        }
    }

    fn contains_segment(self, start: [f32; 3], direction: [f32; 3], distance: f32) -> bool {
        let mut near: f32 = 0.0;
        let mut far = distance;
        for axis in 0..3 {
            if direction[axis] == 0.0 {
                if start[axis] < self.min[axis] || start[axis] > self.max[axis] {
                    return false;
                }
            } else {
                let low = (self.min[axis] - start[axis]) / direction[axis];
                let high = (self.max[axis] - start[axis]) / direction[axis];
                near = near.max(low.min(high));
                far = far.min(low.max(high));
                if near > far {
                    return false;
                }
            }
        }
        true
    }

    fn near(self, center: Vec3, squared_radius: f32) -> bool {
        let nearest = center.clamp(Vec3::from_array(self.min), Vec3::from_array(self.max));
        center.distance_squared(nearest) <= squared_radius
    }
}

struct Face {
    points: [[f32; 3]; 3],
    bounds: Bounds,
}

impl Face {
    fn new(points: [[f32; 3]; 3]) -> Self {
        let bounds = points
            .into_iter()
            .map(|v| Bounds { min: v, max: v })
            .reduce(Bounds::union)
            .expect("triangle vertices");
        Self { points, bounds }
    }

    fn segment_distance(&self, origin: [f32; 3], direction: [f32; 3]) -> Option<f32> {
        let [a, b, c] = self.points.map(|point| point.map(f64::from));
        let origin = origin.map(f64::from);
        let direction = direction.map(f64::from);
        let a_to_b = sub(b, a);
        let a_to_c = sub(c, a);
        let p = cross(direction, a_to_c);
        let determinant = dot(a_to_b, p);
        if determinant.abs() <= f64::EPSILON {
            return None;
        }
        let from_a = sub(origin, a);
        let u = dot(from_a, p) / determinant;
        let q = cross(from_a, a_to_b);
        let v = dot(direction, q) / determinant;
        let distance = dot(a_to_c, q) / determinant;
        if (0.0..=1.0).contains(&u) && v >= 0.0 && u + v <= 1.0 && distance > 0.0 && distance <= 1.0
        {
            Some(distance as f32)
        } else {
            None
        }
    }
}

struct Node {
    bounds: Bounds,
    contents: Contents,
}

enum Contents {
    Leaf(Range<usize>),
    Branch(Box<[Node; 2]>),
}

impl Node {
    fn build(faces: &mut [Face], indices: Range<usize>) -> Self {
        let bounds = faces[indices.clone()]
            .iter()
            .map(|face| face.bounds)
            .reduce(Bounds::union)
            .expect("nonempty collider");
        let contents = if indices.len() <= 8 {
            Contents::Leaf(indices)
        } else {
            let extent = sub(bounds.max, bounds.min);
            let axis = (0..3)
                .max_by(|&a, &b| extent[a].total_cmp(&extent[b]))
                .expect("bounds axes");
            let half = indices.len() / 2;
            let center = |face: &Face| 0.5 * face.bounds.min[axis] + 0.5 * face.bounds.max[axis];
            faces[indices.clone()]
                .select_nth_unstable_by(half, |lhs, rhs| center(lhs).total_cmp(&center(rhs)));
            let middle = indices.start + half;
            Contents::Branch(Box::new([
                Self::build(faces, indices.start..middle),
                Self::build(faces, middle..indices.end),
            ]))
        };
        Self { bounds, contents }
    }

    fn trace(
        &self,
        faces: &[Face],
        start: [f32; 3],
        direction: [f32; 3],
        nearest: &mut f32,
    ) -> bool {
        if !self.bounds.contains_segment(start, direction, *nearest) {
            return false;
        }
        match &self.contents {
            Contents::Leaf(indices) => {
                let mut hit = false;
                for face in &faces[indices.clone()] {
                    if let Some(distance) = face.segment_distance(start, direction)
                        && distance <= *nearest
                    {
                        *nearest = distance;
                        hit = true;
                    }
                }
                hit
            }
            Contents::Branch(children) => {
                let left = children[0].trace(faces, start, direction, nearest);
                children[1].trace(faces, start, direction, nearest) || left
            }
        }
    }

    fn nearby(
        &self,
        faces: &[Face],
        center: Vec3,
        squared_radius: f32,
        visit: &mut impl FnMut(&Face),
    ) {
        if !self.bounds.near(center, squared_radius) {
            return;
        }
        match &self.contents {
            Contents::Leaf(indices) => {
                for face in &faces[indices.clone()] {
                    if face.bounds.near(center, squared_radius) {
                        visit(face);
                    }
                }
            }
            Contents::Branch(children) => {
                for child in children.iter() {
                    child.nearby(faces, center, squared_radius, visit);
                }
            }
        }
    }
}

fn sub<T: Copy + std::ops::Sub<Output = T>>(lhs: [T; 3], rhs: [T; 3]) -> [T; 3] {
    std::array::from_fn(|axis| lhs[axis] - rhs[axis])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn transform(matrix: &[f32; 16], point: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| {
        point[0] * matrix[axis]
            + point[1] * matrix[4 + axis]
            + point[2] * matrix[8 + axis]
            + matrix[12 + axis]
    })
}
