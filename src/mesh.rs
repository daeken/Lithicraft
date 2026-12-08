//! Synthetic, original geometry for the rendering smoke test.
//!
//! The scene is generated in code from a handful of constants: four flat-topped
//! opaque chunk slabs on a 2x2 grid, plus a high-contrast marker (a pole with a
//! cube on top) sitting on the tallest slab. There are no textures, no asset
//! files, and nothing here depends on the Bedrock protocol layer, so the
//! renderer can be exercised and verified on its own.
//!
//! `Vertex` is deliberately free of `wgpu` types: the matching vertex buffer
//! layout lives in [`crate::render`], and every test in this module runs without
//! a GPU.

use std::ops::Range;

use bytemuck::{Pod, Zeroable};

/// Width and depth of a single chunk slab, in world units.
pub const CHUNK_SIZE: f32 = 16.0;

/// Y coordinate of the bottom of every slab.
pub const SLAB_BOTTOM_Y: f32 = -2.0;

/// A single interleaved vertex, uploaded straight to the GPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub color: [f32; 4],
}

/// One flat-topped opaque chunk slab, identified by its corner and top height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChunkSpec {
    pub origin_x: f32,
    pub origin_z: f32,
    pub top_y: f32,
    pub top_color: [f32; 4],
}

impl ChunkSpec {
    /// Minimum corner of the slab's bounding box.
    pub fn min(&self) -> [f32; 3] {
        [self.origin_x, SLAB_BOTTOM_Y, self.origin_z]
    }

    /// Maximum corner of the slab's bounding box; the top face lies at `max()[1]`.
    pub fn max(&self) -> [f32; 3] {
        [
            self.origin_x + CHUNK_SIZE,
            self.top_y,
            self.origin_z + CHUNK_SIZE,
        ]
    }

    /// Center of the slab in the XZ plane.
    #[allow(dead_code)] // used by the camera framing test in `render`
    pub fn center_xz(&self) -> [f32; 2] {
        [
            self.origin_x + CHUNK_SIZE * 0.5,
            self.origin_z + CHUNK_SIZE * 0.5,
        ]
    }

    /// Whether a world-space XZ position lies within this slab's footprint.
    pub fn contains_xz(&self, x: f32, z: f32) -> bool {
        (self.origin_x..self.origin_x + CHUNK_SIZE).contains(&x)
            && (self.origin_z..self.origin_z + CHUNK_SIZE).contains(&z)
    }
}

/// The four chunk slabs of the smoke scene: a 2x2 grid with flat tops at
/// different heights and slightly different colors, so the render shows depth
/// and per-chunk identity at a glance.
pub const CHUNKS: [ChunkSpec; 4] = [
    ChunkSpec {
        origin_x: 0.0,
        origin_z: 0.0,
        top_y: 0.0,
        top_color: [0.42, 0.52, 0.33, 1.0],
    },
    ChunkSpec {
        origin_x: CHUNK_SIZE,
        origin_z: 0.0,
        top_y: 2.0,
        top_color: [0.55, 0.47, 0.35, 1.0],
    },
    ChunkSpec {
        origin_x: 0.0,
        origin_z: CHUNK_SIZE,
        top_y: 1.0,
        top_color: [0.33, 0.45, 0.42, 1.0],
    },
    ChunkSpec {
        origin_x: CHUNK_SIZE,
        origin_z: CHUNK_SIZE,
        top_y: 4.0,
        top_color: [0.50, 0.50, 0.53, 1.0],
    },
];

/// XZ position of the marker, at the center of the tallest slab.
pub const MARKER_XZ: [f32; 2] = [24.0, 24.0];

/// Height of the marker pole above the slab top, in world units.
pub const MARKER_POLE_HEIGHT: f32 = 6.0;

/// Half width of the square marker pole, in world units.
pub const MARKER_POLE_HALF_WIDTH: f32 = 0.25;

/// Edge length of the marker cube, in world units.
pub const MARKER_CUBE_SIZE: f32 = 2.4;

/// Marker color: saturated magenta in linear space, chosen to contrast with
/// every slab color and with the dark blue clear color.
pub const MARKER_COLOR: [f32; 4] = [1.0, 0.08, 0.62, 1.0];

/// The slab whose footprint contains `(x, z)`, if any.
pub fn chunk_at(x: f32, z: f32) -> Option<&'static ChunkSpec> {
    CHUNKS.iter().find(|chunk| chunk.contains_xz(x, z))
}

/// Surface height that the marker stands on.
pub fn marker_foot_y() -> f32 {
    chunk_at(MARKER_XZ[0], MARKER_XZ[1])
        .map(|chunk| chunk.top_y)
        .unwrap_or(SLAB_BOTTOM_Y)
}

/// An indexed triangle mesh ready to upload.
#[derive(Clone, Debug)]
pub struct Mesh {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
    /// Vertex range occupied by the marker geometry.
    pub marker_vertices: Range<usize>,
}

impl Mesh {
    /// Builds the smoke scene: chunk slabs first, then the marker.
    pub fn build() -> Self {
        let mut builder = MeshBuilder::default();
        for chunk in &CHUNKS {
            builder.push_chunk(chunk);
        }
        let marker_start = builder.vertices.len();
        builder.push_marker();
        let marker_end = builder.vertices.len();
        Self {
            vertices: builder.vertices,
            indices: builder.indices,
            marker_vertices: marker_start..marker_end,
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Incremental mesh assembly shared by the scene builders.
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

    fn push_chunk(&mut self, chunk: &ChunkSpec) {
        self.push_box(
            chunk.min(),
            chunk.max(),
            chunk.top_color,
            shade(chunk.top_color, 0.62),
        );
    }

    fn push_marker(&mut self) {
        let [cx, cz] = MARKER_XZ;
        let foot = marker_foot_y();
        let half = MARKER_POLE_HALF_WIDTH;
        let cube_half = MARKER_CUBE_SIZE * 0.5;
        let cube_bottom = foot + MARKER_POLE_HEIGHT;

        self.push_box(
            [cx - half, foot, cz - half],
            [cx + half, cube_bottom, cz + half],
            MARKER_COLOR,
            shade(MARKER_COLOR, 0.7),
        );
        self.push_box(
            [cx - cube_half, cube_bottom, cz - cube_half],
            [
                cx + cube_half,
                cube_bottom + MARKER_CUBE_SIZE,
                cz + cube_half,
            ],
            MARKER_COLOR,
            shade(MARKER_COLOR, 0.8),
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

    fn marker_vertices(mesh: &Mesh) -> &[Vertex] {
        &mesh.vertices[mesh.marker_vertices.clone()]
    }

    #[test]
    fn vertex_is_ten_packed_floats() {
        // The render pipeline's vertex layout assumes this exact size.
        assert_eq!(std::mem::size_of::<Vertex>(), 40);
        assert_eq!(std::mem::align_of::<Vertex>(), 4);
    }

    #[test]
    fn indices_are_in_range_and_triangles_are_whole() {
        let mesh = Mesh::build();
        assert!(!mesh.vertices.is_empty());
        assert_eq!(mesh.indices.len() % 3, 0);
        for &index in &mesh.indices {
            assert!(
                (index as usize) < mesh.vertices.len(),
                "index {index} out of range"
            );
        }
        // Five quads per box (bottom omitted), two triangles per quad: the four
        // slabs plus the pole and the cube.
        assert_eq!(mesh.triangle_count(), 6 * 5 * 2);
        assert_eq!(mesh.vertices.len(), 6 * 5 * 4);
    }

    #[test]
    fn every_triangle_has_area_and_agrees_with_its_normals() {
        let mesh = Mesh::build();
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
                "degenerate triangle {triangle:?} (area {area})"
            );

            let vertex_normal = normalize(add(add(a.normal, b.normal), c.normal));
            let agreement = dot(normalize(geometric), vertex_normal);
            assert!(
                agreement > 0.99,
                "winding disagrees with normals for {triangle:?} (dot {agreement})"
            );
        }
    }

    #[test]
    fn all_vertices_are_opaque_and_normals_are_unit() {
        let mesh = Mesh::build();
        for vertex in &mesh.vertices {
            assert_eq!(vertex.color[3], 1.0, "non-opaque vertex color");
            for channel in &vertex.color[..3] {
                assert!((0.0..=1.0).contains(channel), "color out of range");
            }
            let len = length(vertex.normal);
            assert!((len - 1.0).abs() < 1e-5, "normal length {len}");
            assert!(vertex.position.iter().all(|c| c.is_finite()));
        }
    }

    #[test]
    fn chunk_tops_are_flat_quads_at_the_spec_height() {
        let mesh = Mesh::build();
        let chunk_range = 0..mesh.marker_vertices.start;
        let chunk_vertices = &mesh.vertices[chunk_range];

        for chunk in &CHUNKS {
            let [x0, _, z0] = chunk.min();
            let [x1, top, z1] = chunk.max();
            let top_vertices: Vec<&Vertex> = chunk_vertices
                .iter()
                .filter(|v| v.color == chunk.top_color)
                .collect();
            assert_eq!(top_vertices.len(), 4, "top quad vertex count");
            for vertex in top_vertices {
                assert_eq!(vertex.normal, [0.0, 1.0, 0.0], "top normal points up");
                assert_eq!(vertex.position[1], top, "top face is flat");
                let [x, _, z] = vertex.position;
                assert!(x == x0 || x == x1, "top corner x {x} outside slab");
                assert!(z == z0 || z == z1, "top corner z {z} outside slab");
            }
        }
    }

    #[test]
    fn slabs_have_distinct_top_heights() {
        let heights: Vec<f32> = CHUNKS.iter().map(|c| c.top_y).collect();
        assert_eq!(heights.len(), 4);
        for (i, a) in heights.iter().enumerate() {
            for b in &heights[i + 1..] {
                assert_ne!(a, b, "expected distinct slab heights for parallax cues");
            }
        }
    }

    #[test]
    fn marker_sits_on_the_tallest_slab_and_is_painted_marker_color() {
        let mesh = Mesh::build();
        let tallest = CHUNKS.iter().map(|c| c.top_y).fold(f32::MIN, f32::max);
        assert_eq!(marker_foot_y(), tallest);
        assert!(chunk_at(MARKER_XZ[0], MARKER_XZ[1]).is_some());

        let marker = marker_vertices(&mesh);
        assert!(!marker.is_empty());
        let top = tallest + MARKER_POLE_HEIGHT + MARKER_CUBE_SIZE;
        for vertex in marker {
            let [x, y, z] = vertex.position;
            let [mx, mz] = MARKER_XZ;
            let reach = MARKER_CUBE_SIZE * 0.5 + 1e-4;
            assert!((x - mx).abs() <= reach, "marker x {x} outside footprint");
            assert!((z - mz).abs() <= reach, "marker z {z} outside footprint");
            assert!((tallest..=top).contains(&y), "marker y {y} outside height");
            assert!(vertex.color[0] > 0.6, "marker should stay red-dominant");
            assert!(vertex.color[1] < 0.1, "marker should stay low-green");
        }
    }

    #[test]
    fn marker_is_disjoint_from_chunk_geometry() {
        let mesh = Mesh::build();
        assert!(mesh.marker_vertices.start > 0);
        assert_eq!(mesh.marker_vertices.end, mesh.vertices.len());
        let tallest = CHUNKS.iter().map(|c| c.top_y).fold(f32::MIN, f32::max);
        let lowest_marker_y = marker_vertices(&mesh)
            .iter()
            .map(|v| v.position[1])
            .fold(f32::INFINITY, f32::min);
        assert!(
            lowest_marker_y >= tallest,
            "marker must not sink into chunks"
        );
    }

    #[test]
    fn scene_bounds_are_stable() {
        let mesh = Mesh::build();
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for vertex in &mesh.vertices {
            for axis in 0..3 {
                min[axis] = min[axis].min(vertex.position[axis]);
                max[axis] = max[axis].max(vertex.position[axis]);
            }
        }
        assert_eq!(min, [0.0, SLAB_BOTTOM_Y, 0.0]);
        assert_eq!(max[0], CHUNK_SIZE * 2.0);
        assert_eq!(max[2], CHUNK_SIZE * 2.0);
        assert_eq!(
            max[1],
            marker_foot_y() + MARKER_POLE_HEIGHT + MARKER_CUBE_SIZE
        );
    }

    #[test]
    fn chunk_at_covers_each_footprint_once() {
        for chunk in &CHUNKS {
            let [cx, cz] = chunk.center_xz();
            let hit = chunk_at(cx, cz).expect("center of a slab is inside it");
            assert_eq!(hit, chunk);
        }
        // Points outside the 2x2 grid belong to no slab.
        assert!(chunk_at(-1.0, 4.0).is_none());
        assert!(chunk_at(4.0, -1.0).is_none());
        assert!(chunk_at(CHUNK_SIZE * 2.0, 4.0).is_none());
    }
}
