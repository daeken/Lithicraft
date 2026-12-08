//! Pixel output for the smoke slice: PNG encoding and a marker check that is
//! derived from scene data.
//!
//! Nothing here knows about magenta, slabs, or the shader's light direction.
//! [`MarkerSignature`] is built from a marker color, so recoloring the marker in
//! the scene changes what the oracle looks for and nothing else.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::{Context, Result};

use crate::render::OffscreenImage;

/// Allowed deviation in channel ratios between a pixel and the marker color.
///
/// Shading multiplies all channels by one scalar and the ratios are compared in
/// linear light, so the marker's faces land well inside this bound; the nearest
/// non-marker scene color is far outside it (see the
/// `rejection_margin_is_wide_compared_to_the_tolerance` test), so this value
/// sits in a wide gap rather than on a knife edge.
pub const RATIO_TOLERANCE: f32 = 0.08;

/// Writes RGBA8 pixels as a PNG, creating parent directories as needed.
pub fn write_png(path: &Path, image: &OffscreenImage) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let file = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().context("writing PNG header")?;
    writer
        .write_image_data(&image.rgba)
        .context("writing PNG pixels")?;
    writer.finish().context("finishing PNG")?;
    Ok(())
}

/// Converts one linear-light channel to an sRGB-encoded value in `0..=1`.
pub fn srgb_encode(linear: f32) -> f32 {
    let linear = linear.clamp(0.0, 1.0);
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Converts one sRGB-encoded channel in `0..=1` back to linear light.
pub fn srgb_decode(encoded: f32) -> f32 {
    let encoded = encoded.clamp(0.0, 1.0);
    if encoded <= 0.040_45 {
        encoded / 12.92
    } else {
        ((encoded + 0.055) / 1.055).powf(2.4)
    }
}

/// How a scene color looks on an sRGB target, independent of which face of the
/// marker a pixel belongs to.
///
/// Every marker face is drawn with the scene color times one scalar (the
/// lighting term), so in linear light the channel *ratios* survive shading
/// exactly. Matching decodes each pixel back to linear light and compares those
/// ratios plus a brightness floor, which keeps the check independent of the
/// exact light direction and of the marker's face colors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkerSignature {
    ratios: [f32; 3],
    min_peak: u8,
}

impl MarkerSignature {
    /// Derives the signature from a linear-light marker color.
    pub fn new(color: [f32; 4]) -> Self {
        let linear = [color[0], color[1], color[2]];
        let peak = linear[0].max(linear[1]).max(linear[2]);
        if peak < 1e-4 {
            // A black marker cannot be told apart from the background; make the
            // signature match nothing rather than everything.
            return Self {
                ratios: [0.0; 3],
                min_peak: u8::MAX,
            };
        }
        // The darkest possible marker pixel is the ambient term times the
        // darkest face shade, 0.35 * 0.7 = 0.245 in linear light. Using 0.2 of
        // the color's peak gives the floor some slack.
        let min_peak = (srgb_encode(peak * 0.2) * 255.0).round() as u8;
        Self {
            ratios: [linear[0] / peak, linear[1] / peak, linear[2] / peak],
            min_peak,
        }
    }

    /// Expected channel ratios; exposed for the tests that pin the margin
    /// between the marker and every other scene color.
    #[cfg(test)]
    pub fn ratios(&self) -> [f32; 3] {
        self.ratios
    }

    #[cfg(test)]
    pub fn min_peak(&self) -> u8 {
        self.min_peak
    }

    /// Whether a pixel plausibly belongs to a marker of this color.
    pub fn matches(&self, pixel: [u8; 4]) -> bool {
        let [r, g, b, _] = pixel;
        if r.max(g).max(b) < self.min_peak {
            return false;
        }
        let linear = [
            srgb_decode(r as f32 / 255.0),
            srgb_decode(g as f32 / 255.0),
            srgb_decode(b as f32 / 255.0),
        ];
        let peak = linear[0].max(linear[1]).max(linear[2]);
        if peak < 1e-6 {
            return false;
        }
        linear
            .iter()
            .zip(self.ratios.iter())
            .all(|(got, want)| (got / peak - want).abs() <= RATIO_TOLERANCE)
    }

    /// Whether two signatures describe distinguishable marker colors.
    #[cfg(test)]
    pub fn differs_from(&self, other: &Self) -> bool {
        self.ratios
            .iter()
            .zip(other.ratios.iter())
            .any(|(a, b)| (a - b).abs() > 4.0 * RATIO_TOLERANCE)
    }
}

/// Axis-aligned bounding box in pixel coordinates, inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BBox {
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

impl BBox {
    pub fn width(&self) -> u32 {
        self.max_x - self.min_x + 1
    }

    pub fn height(&self) -> u32 {
        self.max_y - self.min_y + 1
    }

    /// Center in pixels, as floats for distance comparisons.
    #[cfg(test)]
    pub fn center(&self) -> (f32, f32) {
        (
            (self.min_x as f32 + self.max_x as f32) * 0.5,
            (self.min_y as f32 + self.max_y as f32) * 0.5,
        )
    }
}

/// Summary of the marker pixels found in a rendered image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerStats {
    pub count: usize,
    pub bbox: Option<BBox>,
}

impl MarkerStats {
    /// Whether the marker is present in a substantial, not-thin patch.
    pub fn looks_like_marker(&self, min_pixels: usize) -> bool {
        self.count >= min_pixels
            && self.bbox.is_some_and(|bbox| {
                let (w, h) = (bbox.width(), bbox.height());
                w >= 6 && h >= 6 && w <= 6 * h && h <= 6 * w
            })
    }
}

/// Counts pixels matching `signature` and their bounding box.
pub fn marker_stats(image: &OffscreenImage, signature: &MarkerSignature) -> MarkerStats {
    let mut count = 0;
    let mut bbox: Option<BBox> = None;
    for y in 0..image.height {
        for x in 0..image.width {
            if !signature.matches(image.pixel(x, y)) {
                continue;
            }
            count += 1;
            bbox = Some(match bbox {
                None => BBox {
                    min_x: x,
                    min_y: y,
                    max_x: x,
                    max_y: y,
                },
                Some(b) => BBox {
                    min_x: b.min_x.min(x),
                    min_y: b.min_y.min(y),
                    max_x: b.max_x.max(x),
                    max_y: b.max_y.max(y),
                },
            });
        }
    }
    MarkerStats { count, bbox }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default scene's marker color, kept here only as a fixture.
    const MAGENTA: [f32; 4] = [1.0, 0.08, 0.62, 1.0];
    /// The moved-marker fixture's color.
    const CYAN: [f32; 4] = [0.05, 0.85, 0.90, 1.0];
    /// Top colors of the default scene's slabs.
    const SLAB_TOPS: [[f32; 4]; 4] = [
        [0.42, 0.52, 0.33, 1.0],
        [0.55, 0.47, 0.35, 1.0],
        [0.33, 0.45, 0.42, 1.0],
        [0.50, 0.50, 0.53, 1.0],
    ];
    /// The clear color behind everything.
    const BACKGROUND: [f32; 4] = [0.035, 0.05, 0.09, 1.0];

    fn image(width: u32, height: u32, pixels: &[[u8; 4]]) -> OffscreenImage {
        assert_eq!(pixels.len(), (width * height) as usize);
        OffscreenImage {
            width,
            height,
            rgba: pixels.iter().flatten().copied().collect(),
        }
    }

    /// The sRGB bytes a color produces at a given linear light level, the same
    /// arithmetic the GPU's sRGB target applies.
    fn shaded(color: [f32; 4], light: f32) -> [u8; 4] {
        let encode = |value: f32| (srgb_encode(value * light) * 255.0).round() as u8;
        [encode(color[0]), encode(color[1]), encode(color[2]), 255]
    }

    #[test]
    fn srgb_encode_follows_the_standard_curve() {
        assert!((srgb_encode(0.0) - 0.0).abs() < 1e-6);
        assert!((srgb_encode(1.0) - 1.0).abs() < 1e-6);
        assert!((srgb_encode(0.5) - 0.735_357).abs() < 1e-4);
        assert!((srgb_encode(0.003_130_8) - 0.040_45).abs() < 1e-3);
    }

    #[test]
    fn marker_signature_matches_the_marker_at_every_light_level() {
        let signature = MarkerSignature::new(MAGENTA);
        assert!(signature.matches(shaded(MAGENTA, 1.0)), "lit top face");
        assert!(signature.matches(shaded(MAGENTA, 0.62)), "side face");
        assert!(
            signature.matches(shaded(MAGENTA, 0.35)),
            "ambient-only face"
        );
        assert!(signature.matches(shaded(MAGENTA, 0.245)), "darkest face");
    }

    /// Largest per-channel ratio difference between a pixel and a signature,
    /// measured in linear light the way `MarkerSignature::matches` does.
    fn ratio_distance(signature: &MarkerSignature, pixel: [u8; 4]) -> f32 {
        let linear: Vec<f32> = pixel[..3]
            .iter()
            .map(|&channel| srgb_decode(channel as f32 / 255.0))
            .collect();
        let peak = linear.iter().fold(0.0, |a: f32, b| a.max(*b));
        let wanted = signature.ratios();
        linear
            .iter()
            .zip(wanted.iter())
            .map(|(got, want)| (got / peak - want).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn marker_signature_rejects_every_other_scene_color() {
        let signature = MarkerSignature::new(MAGENTA);
        for slab in SLAB_TOPS {
            for light in [1.0, 0.62, 0.35] {
                assert!(
                    !signature.matches(shaded(slab, light)),
                    "slab color {slab:?} at light {light} looked like the marker"
                );
                assert!(
                    !signature.matches(shaded(slab, light * 0.62)),
                    "slab side color {slab:?} at light {light} looked like the marker"
                );
            }
        }
        assert!(!signature.matches(shaded(BACKGROUND, 1.0)));
        assert!(!signature.matches([0, 0, 0, 255]));
        assert!(!signature.matches([255, 255, 255, 255]));
    }

    #[test]
    fn rejection_margin_is_wide_compared_to_the_tolerance() {
        // Every non-marker color must miss the marker by much more than the
        // tolerance, so a few bytes of GPU rounding can never flip a decision.
        let signature = MarkerSignature::new(MAGENTA);
        let mut closest: f32 = f32::INFINITY;
        for slab in SLAB_TOPS {
            for light in [1.0, 0.62, 0.35, 0.245] {
                closest = closest.min(ratio_distance(&signature, shaded(slab, light)));
                closest = closest.min(ratio_distance(&signature, shaded(slab, light * 0.62)));
            }
        }
        closest = closest.min(ratio_distance(&signature, shaded(BACKGROUND, 1.0)));
        assert!(
            closest > 3.0 * RATIO_TOLERANCE,
            "a scene color sits within {closest} of the marker signature"
        );

        // Marker pixels themselves stay well inside the tolerance.
        for light in [1.0, 0.8, 0.7, 0.62, 0.35, 0.245] {
            for shade in [1.0, 0.8, 0.7] {
                let drift = ratio_distance(&signature, shaded(MAGENTA, light * shade));
                assert!(
                    drift < RATIO_TOLERANCE / 2.0,
                    "marker pixel drift {drift} at light {light} shade {shade}"
                );
            }
        }
    }

    #[test]
    fn brightness_floor_admits_dim_marker_faces_but_rejects_the_background() {
        // The floor sits above the dark background so background pixels never
        // pretend to be a marker, and below the dimmest shaded marker face so
        // ambient-only surfaces are still counted.
        for color in [MAGENTA, CYAN] {
            let signature = MarkerSignature::new(color);
            let background = shaded(BACKGROUND, 1.0);
            assert!(
                signature.min_peak() > background[0].max(background[1]).max(background[2]),
                "floor {} is not above the background",
                signature.min_peak()
            );

            let dimmest = shaded(color, 0.245);
            assert!(
                signature.min_peak() <= dimmest[0].max(dimmest[1]).max(dimmest[2]),
                "floor {} is above the dimmest marker face",
                signature.min_peak()
            );
        }
    }

    #[test]
    fn signature_follows_the_scene_color_instead_of_a_hardcoded_one() {
        let magenta = MarkerSignature::new(MAGENTA);
        let cyan = MarkerSignature::new(CYAN);
        assert!(magenta.differs_from(&cyan));

        assert!(cyan.matches(shaded(CYAN, 1.0)));
        assert!(cyan.matches(shaded(CYAN, 0.245)));
        assert!(
            !cyan.matches(shaded(MAGENTA, 1.0)),
            "cyan lookalike check still matches magenta"
        );
        assert!(
            !magenta.matches(shaded(CYAN, 1.0)),
            "magenta lookalike check still matches cyan"
        );
    }

    #[test]
    fn marker_stats_locate_the_patch() {
        let mut pixels = vec![[0u8, 0, 0, 255]; 4 * 4];
        for y in 1..3 {
            for x in 1..4 {
                pixels[y * 4 + x] = shaded(MAGENTA, 1.0);
            }
        }
        let stats = marker_stats(&image(4, 4, &pixels), &MarkerSignature::new(MAGENTA));
        assert_eq!(stats.count, 6);
        assert_eq!(
            stats.bbox,
            Some(BBox {
                min_x: 1,
                min_y: 1,
                max_x: 3,
                max_y: 2
            })
        );
        assert_eq!(stats.bbox.unwrap().width(), 3);
        assert_eq!(stats.bbox.unwrap().height(), 2);
        assert_eq!(stats.bbox.unwrap().center(), (2.0, 1.5));
    }

    #[test]
    fn missing_marker_is_reported() {
        let pixels = vec![shaded(BACKGROUND, 1.0); 4];
        let stats = marker_stats(&image(2, 2, &pixels), &MarkerSignature::new(MAGENTA));
        assert_eq!(stats.count, 0);
        assert_eq!(stats.bbox, None);
        assert!(!stats.looks_like_marker(1));
    }

    #[test]
    fn marker_elongated_patch_is_rejected() {
        let stats = MarkerStats {
            count: 400,
            bbox: Some(BBox {
                min_x: 0,
                min_y: 0,
                max_x: 3,
                max_y: 120,
            }),
        };
        assert!(!stats.looks_like_marker(100));
    }
}
