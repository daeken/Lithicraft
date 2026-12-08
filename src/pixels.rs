//! Pixel output for the smoke slice: PNG encoding and a marker check that
//! lets the offline render verify itself without a human in the loop.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use anyhow::{Context, Result};

use crate::render::OffscreenImage;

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

/// Whether an sRGB pixel looks like the magenta marker.
///
/// The marker is `(1.0, 0.08, 0.62)` in linear space, so after sRGB encoding
/// and lighting it spans roughly `(148..255, 43..77, 120..204)`. The slabs are
/// green, brown, and gray, and the background is dark blue, so requiring red
/// and blue to dominate green picks out the marker without being sensitive to
/// exposure.
pub fn is_marker_like(pixel: [u8; 4]) -> bool {
    let [r, g, b, _] = pixel;
    r >= 130 && b >= 100 && g.saturating_add(60) <= r && g.saturating_add(40) <= b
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
}

/// Summary of the marker pixels found in a rendered image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkerStats {
    pub count: usize,
    pub bbox: Option<BBox>,
}

impl MarkerStats {
    /// Whether the marker is present in a substantial, roughly square patch.
    pub fn looks_like_marker(&self, min_pixels: usize) -> bool {
        self.count >= min_pixels
            && self.bbox.is_some_and(|bbox| {
                let (w, h) = (bbox.width(), bbox.height());
                w >= 6 && h >= 6 && w <= 6 * h && h <= 6 * w
            })
    }
}

/// Counts marker-like pixels and their bounding box.
pub fn marker_stats(image: &OffscreenImage) -> MarkerStats {
    let mut count = 0;
    let mut bbox: Option<BBox> = None;
    for y in 0..image.height {
        for x in 0..image.width {
            if !is_marker_like(image.pixel(x, y)) {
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

    fn image(width: u32, height: u32, pixels: &[[u8; 4]]) -> OffscreenImage {
        assert_eq!(pixels.len(), (width * height) as usize);
        OffscreenImage {
            width,
            height,
            rgba: pixels.iter().flatten().copied().collect(),
        }
    }

    #[test]
    fn marker_detection_separates_marker_from_scene_colors() {
        // Lit and ambient-lit marker magenta, in sRGB bytes.
        assert!(is_marker_like([255, 77, 204, 255]));
        assert!(is_marker_like([148, 43, 120, 255]));
        // Slab colors (green, brown, gray) and the clear color must not match.
        assert!(!is_marker_like([170, 190, 150, 255]));
        assert!(!is_marker_like([190, 176, 158, 255]));
        assert!(!is_marker_like([190, 190, 195, 255]));
        assert!(!is_marker_like([50, 64, 84, 255]));
        assert!(!is_marker_like([0, 0, 0, 255]));
    }

    #[test]
    fn marker_stats_locate_the_patch() {
        let mut pixels = vec![[0u8, 0, 0, 255]; 4 * 4];
        for y in 1..3 {
            for x in 1..4 {
                pixels[y * 4 + x] = [255, 77, 204, 255];
            }
        }
        let stats = marker_stats(&image(4, 4, &pixels));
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
    }

    #[test]
    fn missing_marker_is_reported() {
        let pixels = vec![[10u8, 20, 30, 255]; 4];
        let stats = marker_stats(&image(2, 2, &pixels));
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
