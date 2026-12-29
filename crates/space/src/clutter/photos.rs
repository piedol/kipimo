//! Photos that look alike: the same shot edited, exported or resized, and bursts.
//!
//! Each photo is shrunk to a 17 × 16 thumbnail. Whether each of its pixels is brighter than its
//! neighbour gives 256 bits that survive resizing and recompression; two photos look alike when
//! nearly all of them agree and their colours and shapes are close.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFNumber, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCache, kCGImageSourceThumbnailMaxPixelSize,
};

use super::{Found, Group, Progress, parallel};

const PHOTOS: &[&str] = &[
    "jpg", "jpeg", "heic", "heif", "png", "tif", "tiff", "webp", "avif", "dng", "cr2", "cr3",
    "nef", "arw", "raf", "orf", "rw2",
];

pub fn is_photo(path: &Path) -> bool {
    let ext = path.extension().unwrap_or_default();
    PHOTOS.iter().any(|p| ext.eq_ignore_ascii_case(p))
}

#[derive(Clone, Copy, Debug)]
struct Look {
    bits: [u64; 4],
    /// How many of them are set.
    edges: u32,
    colour: [i32; 3],
    /// Width over height.
    shape: f64,
    pixels: u64,
}

const W: usize = 17;
const H: usize = 16;
/// How many bits may differ, and at most this share (one in N) of those that are set: two forms
/// with little on them agree on all their empty parts.
const MAX_BITS: u32 = 22;
const MAX_SHARE: u32 = 5;
/// Per colour, of 255.
const MAX_COLOUR: i32 = 18;
/// A picture this plain (a blank page, a wall) looks like every other plain one.
const MIN_EDGES: u32 = 24;

impl Look {
    fn like(&self, other: &Look) -> bool {
        let bits: u32 = (self.bits.iter().zip(other.bits))
            .map(|(a, b)| (a ^ b).count_ones())
            .sum();
        let allowed = MAX_BITS.min(self.edges.max(other.edges) / MAX_SHARE);
        let mut colours = self.colour.iter().zip(other.colour);
        bits <= allowed
            && colours.all(|(a, b)| (a - b).abs() <= MAX_COLOUR)
            && (self.shape / other.shape - 1.0).abs() < 0.03
    }
}

/// Groups of photos that look like the best one among them (most pixels, then most bytes).
pub fn alike(
    photos: &[&Found],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Vec<Group> {
    let looks = parallel(photos, cancel, |f| look(&f.path), &mut |done| {
        progress(Progress::Photos(done, photos.len()))
    });
    let mut seen: Vec<(&Found, Look)> = photos
        .iter()
        .zip(looks)
        .filter_map(|(f, look)| Some((*f, look.flatten()?)))
        .collect();
    seen.sort_by_key(|(f, look)| std::cmp::Reverse((look.pixels, f.len)));
    // Compared with the best photo of each group only, so a group can't drift from one scene
    // to another through the photos in between.
    let mut groups: Vec<(Look, Vec<Found>)> = Vec::new();
    for (f, look) in seen {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match groups.iter_mut().find(|(best, _)| best.like(&look)) {
            Some((_, files)) => files.push(f.clone()),
            None => groups.push((look, vec![f.clone()])),
        }
    }
    let several = groups.into_iter().filter(|(_, files)| files.len() > 1);
    several.map(|(_, files)| Group { files }).collect()
}

fn look(path: &Path) -> Option<Look> {
    let url = CFURL::from_file_path(path)?;
    // SAFETY: ImageIO's constant keys, with values of the types it documents.
    let (options, width_key, height_key) = unsafe {
        let small = CFNumber::new_i32(64);
        let (yes, no) = (CFBoolean::new(true), CFBoolean::new(false));
        let keys: [&CFString; 4] = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCache,
            kCGImageSourceThumbnailMaxPixelSize,
        ];
        let values: [&CFType; 4] = [yes, yes, no, &small];
        (
            CFDictionary::from_slices(&keys, &values),
            kCGImagePropertyPixelWidth,
            kCGImagePropertyPixelHeight,
        )
    };
    let options = options.as_opaque();
    // SAFETY: as above; every result is checked.
    let (image, info) = unsafe {
        let source = CGImageSource::with_url(&url, None)?;
        let info = source.properties_at_index(0, None)?;
        (source.thumbnail_at_index(0, Some(options))?, info)
    };
    // SAFETY: ImageIO's properties are keyed by strings.
    let info: &CFDictionary<CFString, CFType> = unsafe { info.cast_unchecked() };
    let number = |key: &CFString| info.get(key)?.downcast_ref::<CFNumber>()?.as_i64();
    let (width, height) = (number(width_key)?, number(height_key)?);
    if width <= 0 || height <= 0 {
        return None;
    }

    let mut pixels = [0u8; W * H * 4];
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the buffer is W × H pixels of 4 bytes and outlives the context.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            W,
            H,
            8,
            W * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    let all = CGRect::new(CGPoint::ZERO, CGSize::new(W as f64, H as f64));
    CGContext::draw_image(Some(&context), all, Some(&image));
    drop(context);

    // The thumbnail is upright; the file's own numbers may be for the photo on its side.
    let thumbnail = (
        objc2_core_graphics::CGImage::width(Some(&image)) as f64,
        objc2_core_graphics::CGImage::height(Some(&image)) as f64,
    );
    let (long, short) = (width.max(height) as f64, width.min(height) as f64);
    let shape = if thumbnail.0 >= thumbnail.1 {
        long / short
    } else {
        short / long
    };
    from_pixels(&pixels, shape, (width * height) as u64)
}

fn from_pixels(pixels: &[u8; W * H * 4], shape: f64, count: u64) -> Option<Look> {
    let grey = |x: usize, y: usize| {
        let p = &pixels[(y * W + x) * 4..];
        i32::from(p[0]) * 3 + i32::from(p[1]) * 6 + i32::from(p[2])
    };
    let mut bits = [0u64; 4];
    for y in 0..H {
        for x in 0..W - 1 {
            // A few levels of difference are noise.
            if grey(x, y) > grey(x + 1, y) + 20 {
                let i = y * (W - 1) + x;
                bits[i / 64] |= 1 << (i % 64);
            }
        }
    }
    let edges = bits.iter().map(|b| b.count_ones()).sum();
    if edges < MIN_EDGES {
        return None;
    }
    let sum = |c: usize| {
        pixels
            .iter()
            .skip(c)
            .step_by(4)
            .map(|v| i32::from(*v))
            .sum::<i32>()
    };
    let mean = |c| sum(c) / (W * H) as i32;
    Some(Look {
        bits,
        edges,
        colour: [mean(0), mean(1), mean(2)],
        shape,
        pixels: count,
    })
}
