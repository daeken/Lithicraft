//! Triangle geometry for the rendering smoke test.
//!
//! [`Mesh::from_scene`] is the only constructor: every position, normal and
//! color is derived from [`crate::scene::Scene`] data, so changing the scene
//! changes the mesh and nothing here falls back to a hardcoded layout.
//!
//! `Vertex` is deliberately free of `wgpu` types: the matching vertex buffer
//! layout lives in [`crate::render`], and every test in this module runs without
//! a GPU.

use std::ops::Range;

use bytemuck::{Pod, Zeroable};

use crate::scene::{Marker, Scene, Slab};

/// How much of the top color the slab side faces keep.
pub const SLAB_SIDE_SHADE: f32 = 0.62;
/// How much of the marker color the pole side faces keep.
pub const MARKER_POLE_SIDE_SHADE: f32 = 0.70;
/// How much of the marker color the cube side faces keep.
pub const MARKER_CUBE_SIDE_SHADE: f32 = 0.80;

/// A single interleaved vertex, uploaded straight to the GPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
}

/// One of the six axis-aligned directions a cube face can point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceDir {
    NegX,
    NegY,
    NegZ,
    PosX,
    PosY,
    PosZ,
}

impl FaceDir {
    /// Every direction, in a fixed order so callers emit geometry predictably.
    pub const ALL: [Self; 6] = [
        Self::NegX,
        Self::NegY,
        Self::NegZ,
        Self::PosX,
        Self::PosY,
        Self::PosZ,
    ];

    /// Integer step from a cell to the neighbour this face points at.
    pub fn step(self) -> [i32; 3] {
        match self {
            Self::NegX => [-1, 0, 0],
            Self::PosX => [1, 0, 0],
            Self::NegY => [0, -1, 0],
            Self::PosY => [0, 1, 0],
            Self::NegZ => [0, 0, -1],
            Self::PosZ => [0, 0, 1],
        }
    }

    /// Unit outward normal of a face in this direction.
    ///
    /// The mesher derives normals from the quad edges; this is for tests and
    /// callers that need the direction as a vector.
    #[cfg(test)]
    pub fn normal(self) -> [f32; 3] {
        let [x, y, z] = self.step();
        [x as f32, y as f32, z as f32]
    }

    /// Origin corner and two edge vectors of the unit face of `cell` in this
    /// direction, chosen so `u x v` is the outward normal and the triangles
    /// wind counter-clockwise seen from outside.
    fn quad(self, cell: [i32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let [x, y, z] = [cell[0] as f32, cell[1] as f32, cell[2] as f32];
        match self {
            Self::PosY => ([x, y + 1.0, z], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Self::NegY => ([x, y, z], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            Self::NegZ => ([x, y, z], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
            Self::PosZ => ([x, y, z + 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Self::NegX => ([x, y, z], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
            Self::PosX => ([x + 1.0, y, z], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
        }
    }
}

/// One exposed unit face of a voxel, ready to become two triangles.
///
/// The caller decides which faces are exposed; this type only carries the cell,
/// the direction and the final shaded color.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoxelFace {
    /// Integer cell the face belongs to; the face lies on that cell's boundary.
    pub cell: [i32; 3],
    pub dir: FaceDir,
    /// Linear RGBA color with any shading already applied.
    pub color: [f32; 4],
}

/// An indexed triangle mesh ready to upload.
#[derive(Clone, Debug)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Vertex range occupied by the marker geometry. Empty for meshes built
    /// from voxel faces, which carry no marker range.
    pub marker_vertices: Range<usize>,
}

impl Mesh {
    /// Builds geometry for `scene`: one box per slab, then the marker.
    pub fn from_scene(scene: &Scene) -> Self {
        let mut builder = MeshBuilder::default();
        for slab in &scene.slabs {
            builder.push_slab(slab);
        }
        let marker_start = builder.vertices.len();
        builder.push_marker(&scene.marker);
        let marker_end = builder.vertices.len();
        Self {
            vertices: builder.vertices,
            indices: builder.indices,
            marker_vertices: marker_start..marker_end,
        }
    }

    /// Triangulates exposed voxel faces: one quad, two triangles, per face.
    ///
    /// This is the voxel-face counterpart of [`Mesh::from_scene`]. It makes no
    /// decision about which faces are visible and has no marker range; the
    /// caller supplies exactly the faces to draw.
    pub fn from_voxel_faces(faces: &[VoxelFace]) -> Self {
        let mut builder = MeshBuilder::default();
        for face in faces {
            let (origin, u, v) = face.dir.quad(face.cell);
            builder.push_quad(origin, u, v, face.color);
        }
        Self {
            vertices: builder.vertices,
            indices: builder.indices,
            marker_vertices: 0..0,
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Bounding box of the mesh, minimum and maximum corner.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut vertices = self.vertices.iter();
        let first = vertices.next()?.position;
        let mut min = first;
        let mut max = first;
        for vertex in vertices {
            for axis in 0..3 {
                min[axis] = min[axis].min(vertex.position[axis]);
                max[axis] = max[axis].max(vertex.position[axis]);
            }
        }
        Some((min, max))
    }
}

/// Incremental mesh assembly.
#[derive(Default, Debug)]
struct MeshBuilder {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
}

impl MeshBuilder {
    /// Adds a quad given an origin corner and two edge vectors. The face normal
    /// is `u x v`, and the triangles wind counter-clockwise when seen from the
    /// side the normal points to, which is what the render pipeline's
    /// `FrontFace::Ccw` / `CullMode::Back` state expects.
    fn push_quad(&mut self, origin: [f32; 3], u: [f32; 3], v: [f32; 3], color: [f32; 4]) {
        let normal = normalize(cross(u, v));
        let base = self.vertices.len() as u32;
        let corners = [
            origin,
            add(origin, u),
            add(origin, add(u, v)),
            add(origin, v),
        ];
        for position in corners {
            self.vertices.push(Vertex {
                position,
                normal,
                color,
            });
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// Adds an axis-aligned box with a top color and a side color; the bottom
    /// face is omitted because it can never be seen from the smoke camera.
    fn push_box(
        &mut self,
        min: [f32; 3],
        max: [f32; 3],
        top_color: [f32; 4],
        side_color: [f32; 4],
    ) {
        let [x0, y0, z0] = min;
        let [x1, y1, z1] = max;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let dz = z1 - z0;

        // Top (+Y): u = +Z, v = +X, so u x v = +Y.
        self.push_quad([x0, y1, z0], [0.0, 0.0, dz], [dx, 0.0, 0.0], top_color);
        // North (-Z): u = +Y, v = +X, so u x v = -Z.
        self.push_quad([x0, y0, z0], [0.0, dy, 0.0], [dx, 0.0, 0.0], side_color);
        // South (+Z): u = +X, v = +Y, so u x v = +Z.
        self.push_quad([x0, y0, z1], [dx, 0.0, 0.0], [0.0, dy, 0.0], side_color);
        // West (-X): u = +Z, v = +Y, so u x v = -X.
        self.push_quad([x0, y0, z0], [0.0, 0.0, dz], [0.0, dy, 0.0], side_color);
        // East (+X): u = +Y, v = +Z, so u x v = +X.
        self.push_quad([x1, y0, z0], [0.0, dy, 0.0], [0.0, 0.0, dz], side_color);
    }

    fn push_slab(&mut self, slab: &Slab) {
        self.push_box(
            slab.min(),
            slab.max(),
            slab.top_color,
            shade(slab.top_color, SLAB_SIDE_SHADE),
        );
    }

    fn push_marker(&mut self, marker: &Marker) {
        let [cx, cz] = [marker.x, marker.z];
        let foot = marker.base_y;
        let half = marker.pole_half_width;
        let cube_half = marker.cube_size * 0.5;
        let cube_bottom = marker.cube_bottom_y();

        self.push_box(
            [cx - half, foot, cz - half],
            [cx + half, cube_bottom, cz + half],
            marker.color,
            shade(marker.color, MARKER_POLE_SIDE_SHADE),
        );
        self.push_box(
            [cx - cube_half, cube_bottom, cz - cube_half],
            [
                cx + cube_half,
                cube_bottom + marker.cube_size,
                cz + cube_half,
            ],
            marker.color,
            shade(marker.color, MARKER_CUBE_SIDE_SHADE),
        );
    }
}

/// Multiplies a color's RGB channels, keeping it opaque.
fn shade(color: [f32; 4], factor: f32) -> [f32; 4] {
    [color[0] * factor, color[1] * factor, color[2] * factor, 1.0]
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[cfg(test)]
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

fn normalize(a: [f32; 3]) -> [f32; 3] {
    let len = length(a);
    assert!(len > 1e-6, "cannot normalize a zero-length vector");
    [a[0] / len, a[1] / len, a[2] / len]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene;

    /// Five quads per box (bottom omitted), four vertices and two triangles each.
    const VERTICES_PER_BOX: usize = 5 * 4;
    const TRIANGLES_PER_BOX: usize = 5 * 2;

    fn scenes() -> Vec<(&'static str, Scene)> {
        vec![
            ("default", scene::Scene::default_smoke()),
            ("moved-marker", scene::Scene::moved_marker_fixture()),
        ]
    }

    fn marker_vertices(mesh: &Mesh) -> &[Vertex] {
        &mesh.vertices[mesh.marker_vertices.clone()]
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn vertex_is_ten_packed_floats() {
        // The render pipeline's vertex layout assumes this exact size.
        assert_eq!(std::mem::size_of::<Vertex>(), 40);
        assert_eq!(std::mem::align_of::<Vertex>(), 4);
    }

    #[test]
    fn default_mesh_shape_is_unchanged() {
        let mesh = Mesh::from_scene(&scene::Scene::default_smoke());
        // Four slabs plus the marker's pole and cube.
        assert_eq!(mesh.vertices.len(), 6 * VERTICES_PER_BOX);
        assert_eq!(mesh.triangle_count(), 6 * TRIANGLES_PER_BOX);
        assert_eq!(mesh.indices.len() % 3, 0);
        for &index in &mesh.indices {
            assert!(
                (index as usize) < mesh.vertices.len(),
                "index {index} out of range"
            );
        }
    }

    #[test]
    fn slab_count_and_layout_follow_scene_data() {
        let mut scene = scene::Scene::default_smoke();
        // Remove and add slabs: the mesh tracks the data both ways.
        scene.slabs.pop();
        let three = Mesh::from_scene(&scene);
        assert_eq!(
            three.triangle_count(),
            3 * TRIANGLES_PER_BOX + 2 * TRIANGLES_PER_BOX,
            "three slabs plus pole and cube"
        );
        assert_eq!(three.vertices.len(), (3 + 2) * VERTICES_PER_BOX);

        scene.slabs.push(scene::Slab {
            min_xz: [40.0, 40.0],
            max_xz: [44.0, 44.0],
            bottom_y: -8.0,
            top_y: -4.0,
            top_color: [0.2, 0.3, 0.4, 1.0],
        });
        let four = Mesh::from_scene(&scene);
        assert_eq!(four.triangle_count(), 6 * TRIANGLES_PER_BOX);
        let (min, max) = four.bounds().expect("non-empty mesh");
        assert_eq!(min[0], 0.0);
        assert_eq!(max[0], 44.0);
        assert_eq!(min[1], -8.0);
    }

    #[test]
    fn changing_a_slab_top_moves_that_top_face() {
        let mut scene = scene::Scene::default_smoke();
        let index = 1;
        scene.slabs[index].top_y += 3.5;
        scene.slabs[index].top_color = [0.9, 0.1, 0.1, 1.0];

        let mesh = Mesh::from_scene(&scene);
        let slab = scene.slabs[index];
        // Slabs are emitted in order, five quads each, top quad first.
        let start = index * VERTICES_PER_BOX;
        let top_quad = &mesh.vertices[start..start + 4];
        for vertex in top_quad {
            assert!(
                close(vertex.position[1], slab.top_y),
                "top height follows data"
            );
            assert_eq!(vertex.normal, [0.0, 1.0, 0.0]);
            assert_eq!(vertex.color, slab.top_color, "top color follows data");
            assert!(vertex.position[0] >= slab.min_xz[0] && vertex.position[0] <= slab.max_xz[0]);
            assert!(vertex.position[2] >= slab.min_xz[1] && vertex.position[2] <= slab.max_xz[1]);
        }
    }

    #[test]
    fn every_triangle_has_area_and_agrees_with_its_normals() {
        for (name, scene) in scenes() {
            let mesh = Mesh::from_scene(&scene);
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = [
                    mesh.vertices[triangle[0] as usize],
                    mesh.vertices[triangle[1] as usize],
                    mesh.vertices[triangle[2] as usize],
                ];
                let geometric = cross(sub(b.position, a.position), sub(c.position, a.position));
                let area = length(geometric) * 0.5;
                assert!(
                    area > 1e-4,
                    "{name}: degenerate triangle {triangle:?} (area {area})"
                );

                let vertex_normal = normalize(add(add(a.normal, b.normal), c.normal));
                let agreement = dot(normalize(geometric), vertex_normal);
                assert!(
                    agreement > 0.99,
                    "{name}: winding disagrees with normals for {triangle:?} (dot {agreement})"
                );
            }
        }
    }

    #[test]
    fn all_vertices_are_opaque_and_normals_are_unit() {
        for (name, scene) in scenes() {
            let mesh = Mesh::from_scene(&scene);
            for vertex in &mesh.vertices {
                assert_eq!(vertex.color[3], 1.0, "{name}: non-opaque vertex color");
                for channel in &vertex.color[..3] {
                    assert!((0.0..=1.0).contains(channel), "{name}: color out of range");
                }
                let len = length(vertex.normal);
                assert!((len - 1.0).abs() < 1e-5, "{name}: normal length {len}");
                assert!(vertex.position.iter().all(|c| c.is_finite()));
            }
        }
    }

    #[test]
    fn mesh_bounds_match_scene_bounds() {
        for (name, scene) in scenes() {
            let mesh = Mesh::from_scene(&scene);
            let (min, max) = mesh.bounds().expect("non-empty mesh");
            assert_eq!(min, scene.min(), "{name}: minimum corner");
            assert_eq!(max, scene.max(), "{name}: maximum corner");
        }
    }

    #[test]
    fn marker_geometry_follows_marker_data() {
        let default = scene::Scene::default_smoke();
        let fixture = scene::Scene::moved_marker_fixture();
        let default_mesh = Mesh::from_scene(&default);

        // The default scene still paints the original magenta marker where the
        // original scene put it; nothing about the refactor changed the image.
        let magenta = default.marker.color;
        assert!(
            marker_vertices(&default_mesh)
                .iter()
                .any(|v| v.color == magenta),
            "default marker keeps its scene color"
        );

        let mesh = Mesh::from_scene(&fixture);
        let (min, max) = (fixture.marker.min(), fixture.marker.max());
        let marker = marker_vertices(&mesh);
        assert!(!marker.is_empty());
        for vertex in marker {
            let position = vertex.position;
            for axis in 0..3 {
                assert!(
                    position[axis] >= min[axis] - 1e-4 && position[axis] <= max[axis] + 1e-4,
                    "marker vertex {position:?} outside fixture marker bounds"
                );
            }
            // Marker colors are the scene color and its shading multiples.
            let shares_hue = (0..3).all(|channel| {
                let ratio = if marker_color_channel_is_zero(fixture.marker.color, channel) {
                    0.0
                } else {
                    vertex.color[channel] / fixture.marker.color[channel]
                };
                (0.0..=1.0 + 1e-4).contains(&ratio)
            });
            assert!(
                shares_hue,
                "marker vertex color {:?} not derived from data",
                vertex.color
            );
            assert_ne!(
                vertex.color, default.marker.color,
                "marker still painted with the old hardcoded color"
            );
        }
        assert!(
            marker.iter().any(|v| v.color == fixture.marker.color),
            "marker top faces use the scene color"
        );

        // And nothing of the old marker position survives: the moved marker does
        // not overlap the default marker's box at all.
        let (dmin, dmax) = (default.marker.min(), default.marker.max());
        for vertex in marker {
            let inside_default = (0..3).all(|axis| {
                vertex.position[axis] >= dmin[axis] - 1e-4
                    && vertex.position[axis] <= dmax[axis] + 1e-4
            });
            assert!(
                !inside_default,
                "marker vertex {:?} is still at the default marker location",
                vertex.position
            );
        }
    }

    fn marker_color_channel_is_zero(color: [f32; 4], channel: usize) -> bool {
        color[channel].abs() < 1e-6
    }

    #[test]
    fn marker_stands_on_the_slab_beneath_it() {
        for (name, scene) in scenes() {
            let mesh = Mesh::from_scene(&scene);
            let lowest_marker_y = marker_vertices(&mesh)
                .iter()
                .map(|vertex| vertex.position[1])
                .fold(f32::INFINITY, f32::min);
            assert!(
                close(lowest_marker_y, scene.marker.base_y),
                "{name}: marker base is {lowest_marker_y}, data says {}",
                scene.marker.base_y
            );
            if let Some(slab) = scene.slab_under(scene.marker.x, scene.marker.z) {
                assert!(
                    lowest_marker_y >= slab.top_y - 1e-4,
                    "{name}: marker sinks into the slab under it"
                );
            }
        }
    }

    #[test]
    fn voxel_face_mesh_is_one_quad_per_face_with_outward_winding() {
        let cell = [3, 4, 5];
        let color = [0.2, 0.4, 0.6, 1.0];
        let faces: Vec<VoxelFace> = FaceDir::ALL
            .iter()
            .map(|&dir| VoxelFace { cell, dir, color })
            .collect();

        let mesh = Mesh::from_voxel_faces(&faces);
        assert_eq!(mesh.vertices.len(), 6 * 4, "one quad per face");
        assert_eq!(mesh.triangle_count(), 6 * 2);
        assert_eq!(
            mesh.marker_vertices,
            0..0,
            "voxel meshes carry no marker range"
        );
        for &index in &mesh.indices {
            assert!((index as usize) < mesh.vertices.len());
        }

        // The lone cube's mesh covers exactly its unit cell.
        let (min, max) = mesh.bounds().expect("non-empty mesh");
        assert_eq!(min, [3.0, 4.0, 5.0]);
        assert_eq!(max, [4.0, 5.0, 6.0]);

        // Every vertex uses its face's normal and the face's color, and every
        // quad sits on the boundary its direction names.
        let cube_center = [3.5, 4.5, 5.5];
        for (quad, dir) in mesh.vertices.as_chunks::<4>().0.iter().zip(FaceDir::ALL) {
            let mut face_center = [0.0f32; 3];
            for vertex in quad {
                assert_eq!(vertex.normal, dir.normal(), "{dir:?}: vertex normal");
                assert_eq!(vertex.color, color, "{dir:?}: vertex color");
                for (slot, &coordinate) in face_center.iter_mut().zip(&vertex.position) {
                    *slot += coordinate / 4.0;
                }
            }
            // The face center is half a cell away from the cube center along
            // its own direction, and coplanar in the other two axes.
            let offset = sub(face_center, cube_center);
            assert!(
                dot(offset, dir.normal()) > 0.49,
                "{dir:?}: face does not point away from the cell"
            );
            for (axis, normal) in dir.normal().iter().enumerate() {
                if *normal == 0.0 {
                    assert!(offset[axis].abs() < 1e-5, "{dir:?}: face is slanted");
                }
            }
        }

        for triangle in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = [
                mesh.vertices[triangle[0] as usize],
                mesh.vertices[triangle[1] as usize],
                mesh.vertices[triangle[2] as usize],
            ];
            let geometric = normalize(cross(
                sub(b.position, a.position),
                sub(c.position, a.position),
            ));
            let agreement = dot(geometric, a.normal);
            assert!(
                agreement > 0.99,
                "winding disagrees with the face normal for {triangle:?} (dot {agreement})"
            );
        }
    }

    #[test]
    fn voxel_faces_keep_the_order_and_colors_they_are_given() {
        let faces = [
            VoxelFace {
                cell: [0, 0, 0],
                dir: FaceDir::PosY,
                color: [1.0, 0.0, 0.0, 1.0],
            },
            VoxelFace {
                cell: [2, 1, 3],
                dir: FaceDir::NegX,
                color: [0.0, 0.0, 1.0, 1.0],
            },
        ];
        let mesh = Mesh::from_voxel_faces(&faces);
        assert_eq!(mesh.vertices.len(), 8);
        assert_eq!(mesh.vertices[0].color, faces[0].color);
        assert_eq!(mesh.vertices[4].color, faces[1].color);
        assert_eq!(mesh.vertices[0].normal, [0.0, 1.0, 0.0]);
        assert_eq!(mesh.vertices[4].normal, [-1.0, 0.0, 0.0]);
        assert_eq!(mesh.indices[..6], [0, 1, 2, 0, 2, 3]);
        assert_eq!(mesh.indices[6..], [4, 5, 6, 4, 6, 7]);

        let empty = Mesh::from_voxel_faces(&[]);
        assert!(empty.vertices.is_empty());
        assert!(empty.indices.is_empty());
        assert_eq!(empty.bounds(), None);
    }
}
