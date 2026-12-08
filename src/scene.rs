//! Small, explicit scene data for the rendering smoke test.
//!
//! This module is plain data: a handful of flat-topped slabs and one marker.
//! It does not build geometry, touch the GPU, or know what a chunk is. Two
//! consumers read it — [`crate::mesh::Mesh::from_scene`] turns it into
//! triangles, and [`crate::pixels::MarkerSignature`] derives the offline marker
//! check from the same marker color — so changing the data moves the picture
//! and the verification together instead of leaving stale constants behind.
//!
//! The default scene is the original smoke image: four slabs on a 2x2 grid with
//! flat tops at four heights, and a magenta marker on the tallest slab. No game
//! assets, no Bedrock parsing, no scene graph.

/// Width and depth of one slab of the default 2x2 grid, in world units.
pub const CHUNK_SIZE: f32 = 16.0;

/// Y coordinate of the bottom of the default slabs.
pub const SLAB_BOTTOM_Y: f32 = -2.0;

/// A flat-topped opaque slab: an XZ footprint between two heights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Slab {
    /// Minimum corner in the XZ plane.
    pub min_xz: [f32; 2],
    /// Maximum corner in the XZ plane.
    pub max_xz: [f32; 2],
    pub bottom_y: f32,
    pub top_y: f32,
    /// Color of the top face, linear RGB. Side faces are shaded derived from it.
    pub top_color: [f32; 4],
}

impl Slab {
    /// The slab as an axis-aligned box, minimum corner.
    pub fn min(&self) -> [f32; 3] {
        [self.min_xz[0], self.bottom_y, self.min_xz[1]]
    }

    /// The slab as an axis-aligned box, maximum corner.
    pub fn max(&self) -> [f32; 3] {
        [self.max_xz[0], self.top_y, self.max_xz[1]]
    }

    pub fn center_xz(&self) -> [f32; 2] {
        [
            (self.min_xz[0] + self.max_xz[0]) * 0.5,
            (self.min_xz[1] + self.max_xz[1]) * 0.5,
        ]
    }

    /// Whether a world-space XZ position lies within this slab's footprint.
    pub fn contains_xz(&self, x: f32, z: f32) -> bool {
        (self.min_xz[0]..self.max_xz[0]).contains(&x)
            && (self.min_xz[1]..self.max_xz[1]).contains(&z)
    }
}

/// A square pole with a cube on top, standing on `base_y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub x: f32,
    pub z: f32,
    /// Height of the bottom of the pole.
    pub base_y: f32,
    pub pole_height: f32,
    pub pole_half_width: f32,
    pub cube_size: f32,
    /// Linear RGB, opaque.
    pub color: [f32; 4],
}

impl Marker {
    pub fn cube_bottom_y(&self) -> f32 {
        self.base_y + self.pole_height
    }

    /// Y of the top of the cube; the marker never reaches higher than this.
    pub fn top_y(&self) -> f32 {
        self.cube_bottom_y() + self.cube_size
    }

    /// Half width of the widest part of the marker in the XZ plane.
    pub fn footprint_half(&self) -> f32 {
        (self.cube_size * 0.5).max(self.pole_half_width)
    }

    /// Bounding box of the whole marker, minimum corner.
    pub fn min(&self) -> [f32; 3] {
        let half = self.footprint_half();
        [self.x - half, self.base_y, self.z - half]
    }

    /// Bounding box of the whole marker, maximum corner.
    pub fn max(&self) -> [f32; 3] {
        let half = self.footprint_half();
        [self.x + half, self.top_y(), self.z + half]
    }
}

/// Everything the smoke renderer draws.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub slabs: Vec<Slab>,
    pub marker: Marker,
}

impl Scene {
    /// The default smoke scene: four slabs, four heights, four colors, and a
    /// magenta marker on the tallest slab.
    pub fn default_smoke() -> Self {
        let slab = |origin_x: f32, origin_z: f32, top_y: f32, top_color: [f32; 4]| Slab {
            min_xz: [origin_x, origin_z],
            max_xz: [origin_x + CHUNK_SIZE, origin_z + CHUNK_SIZE],
            bottom_y: SLAB_BOTTOM_Y,
            top_y,
            top_color,
        };
        let slabs = vec![
            slab(0.0, 0.0, 0.0, [0.42, 0.52, 0.33, 1.0]),
            slab(CHUNK_SIZE, 0.0, 2.0, [0.55, 0.47, 0.35, 1.0]),
            slab(0.0, CHUNK_SIZE, 1.0, [0.33, 0.45, 0.42, 1.0]),
            slab(CHUNK_SIZE, CHUNK_SIZE, 4.0, [0.50, 0.50, 0.53, 1.0]),
        ];
        let tallest =
            slabs.iter().copied().fold(
                slabs[0],
                |best, slab| if slab.top_y > best.top_y { slab } else { best },
            );
        let [x, z] = tallest.center_xz();
        Self {
            slabs,
            marker: Marker {
                x,
                z,
                base_y: tallest.top_y,
                pole_height: 6.0,
                pole_half_width: 0.25,
                cube_size: 2.4,
                color: [1.0, 0.08, 0.62, 1.0],
            },
        }
    }

    /// A different scene built from the same data: the marker moves onto the
    /// lowest slab and is recolored cyan.
    ///
    /// This exists so tests and the `--scene marker-moved` run can prove the
    /// mesh and the pixel check follow the data instead of the old constants.
    pub fn moved_marker_fixture() -> Self {
        let mut scene = Self::default_smoke();
        let lowest = scene
            .slabs
            .iter()
            .copied()
            .fold(scene.slabs[0], |best, slab| {
                if slab.top_y < best.top_y { slab } else { best }
            })
            .center_xz();
        scene.place_marker_on_slab(lowest[0], lowest[1]);
        scene.marker.color = [0.05, 0.85, 0.90, 1.0];
        scene
    }

    /// Moves the marker to `(x, z)` and stands it on whatever slab is there,
    /// or on the default slab bottom when nothing is.
    pub fn place_marker_on_slab(&mut self, x: f32, z: f32) {
        self.marker.x = x;
        self.marker.z = z;
        self.marker.base_y = self
            .slab_under(x, z)
            .map(|slab| slab.top_y)
            .unwrap_or(SLAB_BOTTOM_Y);
    }

    /// The first slab whose footprint contains `(x, z)`.
    pub fn slab_under(&self, x: f32, z: f32) -> Option<&Slab> {
        self.slabs.iter().find(|slab| slab.contains_xz(x, z))
    }

    /// The slab with the highest top, or `None` for an empty scene.
    pub fn tallest_slab(&self) -> Option<&Slab> {
        self.slabs
            .iter()
            .reduce(|best, slab| if slab.top_y > best.top_y { slab } else { best })
    }

    /// Bounding box of every slab and the marker, minimum corner.
    pub fn min(&self) -> [f32; 3] {
        let mut min = self.marker.min();
        for slab in &self.slabs {
            let slab_min = slab.min();
            for (axis, value) in min.iter_mut().enumerate() {
                *value = value.min(slab_min[axis]);
            }
        }
        min
    }

    /// Bounding box of every slab and the marker, maximum corner.
    pub fn max(&self) -> [f32; 3] {
        let mut max = self.marker.max();
        for slab in &self.slabs {
            let slab_max = slab.max();
            for (axis, value) in max.iter_mut().enumerate() {
                *value = value.max(slab_max[axis]);
            }
        }
        max
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scene_is_the_documented_smoke_image() {
        let scene = Scene::default_smoke();
        assert_eq!(scene.slabs.len(), 4);
        let heights: Vec<f32> = scene.slabs.iter().map(|slab| slab.top_y).collect();
        assert_eq!(heights, [0.0, 2.0, 1.0, 4.0]);
        for (i, a) in heights.iter().enumerate() {
            for b in &heights[i + 1..] {
                assert_ne!(a, b, "slab heights should stay distinct");
            }
        }
        // The marker stands on the tallest slab, at its center.
        let tallest = scene.tallest_slab().expect("slabs");
        assert_eq!(scene.marker.base_y, tallest.top_y);
        let [cx, cz] = tallest.center_xz();
        assert_eq!([scene.marker.x, scene.marker.z], [cx, cz]);
        assert!(scene.slab_under(cx, cz).is_some());
        assert_eq!(scene.marker.color, [1.0, 0.08, 0.62, 1.0]);
    }

    #[test]
    fn slabs_cover_the_grid_without_gaps_or_overlap() {
        let scene = Scene::default_smoke();
        for slab in &scene.slabs {
            let [cx, cz] = slab.center_xz();
            let hit = scene.slab_under(cx, cz).expect("center is inside a slab");
            assert_eq!(hit, slab);
        }
        assert!(scene.slab_under(-1.0, 4.0).is_none());
        assert!(scene.slab_under(4.0, -1.0).is_none());
        assert!(scene.slab_under(CHUNK_SIZE * 2.0, 4.0).is_none());
    }

    #[test]
    fn placing_the_marker_on_a_slab_derives_its_base_height() {
        let mut scene = Scene::default_smoke();
        let [x, z] = scene.slabs[1].center_xz();
        scene.place_marker_on_slab(x, z);
        assert_eq!(scene.marker.base_y, scene.slabs[1].top_y);
        assert_eq!([scene.marker.x, scene.marker.z], [x, z]);

        // Off the grid the marker falls back to the slab bottom, not a stale height.
        scene.place_marker_on_slab(-8.0, -8.0);
        assert_eq!(scene.marker.base_y, SLAB_BOTTOM_Y);
    }

    #[test]
    fn moved_marker_fixture_moves_and_recolors_only_the_marker() {
        let default = Scene::default_smoke();
        let fixture = Scene::moved_marker_fixture();
        assert_eq!(fixture.slabs, default.slabs, "slabs must be untouched");
        assert_ne!(fixture.marker.color, default.marker.color);
        assert_ne!(
            [fixture.marker.x, fixture.marker.z],
            [default.marker.x, default.marker.z]
        );
        let lowest = fixture
            .slabs
            .iter()
            .copied()
            .fold(fixture.slabs[0], |best, slab| {
                if slab.top_y < best.top_y { slab } else { best }
            });
        assert_eq!(fixture.marker.base_y, lowest.top_y);
        assert_eq!([fixture.marker.x, fixture.marker.z], lowest.center_xz());
        assert!(fixture.marker.color[2] > fixture.marker.color[0]);
    }

    #[test]
    fn scene_bounds_span_slabs_and_marker() {
        let scene = Scene::default_smoke();
        assert_eq!(scene.min(), [0.0, SLAB_BOTTOM_Y, 0.0]);
        assert_eq!(scene.max()[0], CHUNK_SIZE * 2.0);
        assert_eq!(scene.max()[2], CHUNK_SIZE * 2.0);
        assert_eq!(scene.max()[1], scene.marker.top_y());
        assert!(scene.marker.top_y() > scene.tallest_slab().unwrap().top_y);
    }
}
