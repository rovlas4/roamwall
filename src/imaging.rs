use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::{FilterType, overlay};
use image::{DynamicImage, GenericImageView, ImageReader, RgbImage, RgbaImage};

use crate::config::Config;

const SUPPORTED_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp"];

/// Synchronize processed 16:9 blurred-backdrop wallpapers from `personal_dir` into `cache_dir`.
/// Images smaller than `min_width x min_height` use `upscaler_bin` if configured, falling back to Lanczos3.
/// Images at or above `min_width x min_height` keep their native foreground pixels untouched.
pub fn sync_16x9(cfg: &Config, force: bool) -> Result<usize, String> {
    if cfg.personal_dir.trim().is_empty() || cfg.cache_dir.trim().is_empty() {
        return Err("personal_dir and cache_dir must be set in config.toml".into());
    }

    let src_dir = Path::new(&cfg.personal_dir);
    let out_dir = Path::new(&cfg.cache_dir);
    if !src_dir.is_dir() {
        return Err(format!("personal_dir not found: {}", src_dir.display()));
    }
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("failed to create cache_dir {}: {e}", out_dir.display()))?;

    let mut expected = HashSet::new();
    let mut built = 0usize;

    let entries =
        fs::read_dir(src_dir).map_err(|e| format!("failed to read {}: {e}", src_dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !is_supported_image(&path) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let dst_name = format!("{stem}.jpg");
        let dst = out_dir.join(&dst_name);
        expected.insert(dst_name);

        if force || needs_rebuild(&path, &dst) {
            process_one(&path, &dst, cfg)?;
            built += 1;
        }
    }

    if let Ok(cache_entries) = fs::read_dir(out_dir) {
        for entry in cache_entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("jpg")
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !expected.contains(name)
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    Ok(built)
}

fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| SUPPORTED_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn needs_rebuild(src: &Path, dst: &Path) -> bool {
    let Ok(dst_meta) = fs::metadata(dst) else {
        return true;
    };
    let Ok(src_meta) = fs::metadata(src) else {
        return true;
    };
    let dst_mtime = dst_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let src_mtime = src_meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    dst_mtime < src_mtime
}

fn process_one(src: &Path, dst: &Path, cfg: &Config) -> Result<(), String> {
    let mut img = ImageReader::open(src)
        .map_err(|e| format!("failed to open {}: {e}", src.display()))?
        .with_guessed_format()
        .map_err(|e| format!("failed to detect format for {}: {e}", src.display()))?
        .decode()
        .map_err(|e| format!("failed to decode {}: {e}", src.display()))?;

    let min_w = cfg.min_width.max(16);
    let min_h = cfg.min_height.max(9);
    let max_w = cfg.max_width.max(min_w);
    let max_h = cfg.max_height.max(min_h);
    let target_aspect = min_w as f64 / min_h as f64;
    let (w, h) = img.dimensions();
    let scale = (min_w as f64 / w as f64).min(min_h as f64 / h as f64);

    let (fg, cw, ch) = if scale > 1.0 {
        if let Some(upscaled) = try_upscale(&img, cfg.upscaler_bin.as_deref()) {
            img = upscaled;
        }
        let contained = img.resize(min_w, min_h, FilterType::Lanczos3);
        (contained, min_w, min_h)
    } else {
        let aspect = w as f64 / h as f64;
        let (cw, ch) = if (aspect - target_aspect).abs() < 0.01 {
            (w, h)
        } else if aspect > target_aspect {
            (
                w,
                ((w as f64) * (min_h as f64) / (min_w as f64)).round() as u32,
            )
        } else {
            (
                ((h as f64) * (min_w as f64) / (min_h as f64)).round() as u32,
                h,
            )
        };
        let down_scale = (max_w as f64 / cw as f64).min(max_h as f64 / ch as f64);
        if down_scale < 1.0 {
            let capped_w = ((cw as f64) * down_scale).round().max(1.0) as u32;
            let capped_h = ((ch as f64) * down_scale).round().max(1.0) as u32;
            let contained = img.resize(capped_w, capped_h, FilterType::Lanczos3);
            (contained, capped_w, capped_h)
        } else {
            (img, cw, ch)
        }
    };

    let (fw, fh) = fg.dimensions();
    let canvas_rgb: RgbImage = if fw == cw && fh == ch && !fg.color().has_alpha() {
        fg.to_rgb8()
    } else {
        let mut bg = fg
            .resize_to_fill(min_w, min_h, FilterType::Lanczos3)
            .blur(cfg.blur_radius as f32)
            .to_rgba8();
        darken_rgba(&mut bg, cfg.bg_brightness);

        let mut bg_dyn = DynamicImage::ImageRgba8(bg);
        if cw != min_w || ch != min_h {
            bg_dyn = bg_dyn.resize_exact(cw, ch, FilterType::Triangle);
        }
        let mut canvas = bg_dyn.to_rgba8();
        let fg_rgba = fg.to_rgba8();
        let x = ((cw.saturating_sub(fw)) / 2) as i64;
        let y = ((ch.saturating_sub(fh)) / 2) as i64;
        overlay(&mut canvas, &fg_rgba, x, y);
        DynamicImage::ImageRgba8(canvas).to_rgb8()
    };

    let file = File::create(dst).map_err(|e| format!("failed to create {}: {e}", dst.display()))?;
    let mut writer = BufWriter::new(file);
    let mut encoder = JpegEncoder::new_with_quality(&mut writer, 95);
    encoder
        .encode_image(&canvas_rgb)
        .map_err(|e| format!("failed to encode {}: {e}", dst.display()))
}

fn darken_rgba(img: &mut RgbaImage, factor: f32) {
    let f = factor.clamp(0.0, 2.0);
    for px in img.pixels_mut() {
        px.0[0] = ((px.0[0] as f32) * f).clamp(0.0, 255.0) as u8;
        px.0[1] = ((px.0[1] as f32) * f).clamp(0.0, 255.0) as u8;
        px.0[2] = ((px.0[2] as f32) * f).clamp(0.0, 255.0) as u8;
    }
}

fn try_upscale(img: &DynamicImage, upscaler_bin: Option<&str>) -> Option<DynamicImage> {
    let bin = upscaler_bin.map(str::trim).filter(|s| !s.is_empty())?;
    let bin_path = Path::new(bin);
    if !bin_path.is_file() {
        return None;
    }

    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let work_dir: PathBuf = std::env::temp_dir().join(format!("roamwall_up_{stamp}"));
    fs::create_dir_all(&work_dir).ok()?;

    let inp = work_dir.join("in.png");
    let out = work_dir.join("out.png");
    let result = (|| -> Option<DynamicImage> {
        img.save(&inp).ok()?;
        let mut cmd = Command::new(bin_path);
        cmd.args([
            "-i",
            inp.to_str()?,
            "-o",
            out.to_str()?,
            "-n",
            "realesrgan-x4plus-anime",
            "-s",
            "4",
            "-f",
            "png",
        ]);
        if let Some(parent) = bin_path.parent() {
            cmd.current_dir(parent);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let status = cmd.output().ok()?.status;
        if status.success() && out.is_file() {
            ImageReader::open(&out).ok()?.decode().ok()
        } else {
            None
        }
    })();

    let _ = fs::remove_dir_all(&work_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("roamwall_test_{label}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn preserves_native_height_for_large_portrait_and_upscales_small() {
        let root = make_temp_dir("sync");
        let src = root.join("src");
        let cache = root.join("cache");
        fs::create_dir_all(&src).unwrap();

        // Large portrait (>= min 160x90): 120x180 -> enclosing 16:9 canvas must be 320x180.
        let large = RgbImage::from_pixel(120, 180, Rgb([200, 80, 40]));
        large.save(src.join("large_portrait.png")).unwrap();

        // Small image (< min 160x90): 80x40 -> scaled up to 160x90.
        let small = RgbImage::from_pixel(80, 40, Rgb([40, 120, 220]));
        small.save(src.join("small_wide.png")).unwrap();

        // Orphan in cache should be cleaned.
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("orphan.jpg"), b"stale").unwrap();

        let cfg = Config {
            personal_dir: src.to_string_lossy().into_owned(),
            cache_dir: cache.to_string_lossy().into_owned(),
            min_width: 160,
            min_height: 90,
            blur_radius: 4,
            bg_brightness: 0.85,
            ..Config::default()
        };

        let count1 = sync_16x9(&cfg, false).expect("first sync should succeed");
        assert_eq!(count1, 2);
        assert!(!cache.join("orphan.jpg").exists());

        let large_out = ImageReader::open(cache.join("large_portrait.jpg"))
            .unwrap()
            .decode()
            .unwrap();
        assert_eq!(large_out.dimensions(), (320, 180));

        let small_out = ImageReader::open(cache.join("small_wide.jpg"))
            .unwrap()
            .decode()
            .unwrap();
        assert_eq!(small_out.dimensions(), (160, 90));

        // Second sync without --force should skip both unchanged images.
        let count2 = sync_16x9(&cfg, false).expect("second sync should succeed");
        assert_eq!(count2, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn caps_oversized_canvas_to_max_resolution() {
        let root = make_temp_dir("cap");
        let src = root.join("src");
        let cache = root.join("cache");
        fs::create_dir_all(&src).unwrap();

        // Portrait 300x500 -> uncapped 16:9 canvas would be 889x500, exceeding max 320x180.
        let huge = RgbImage::from_pixel(300, 500, Rgb([90, 140, 210]));
        huge.save(src.join("huge_portrait.png")).unwrap();

        let cfg = Config {
            personal_dir: src.to_string_lossy().into_owned(),
            cache_dir: cache.to_string_lossy().into_owned(),
            min_width: 160,
            min_height: 90,
            max_width: 320,
            max_height: 180,
            blur_radius: 4,
            ..Config::default()
        };

        let count = sync_16x9(&cfg, false).expect("sync should succeed");
        assert_eq!(count, 1);

        let out = ImageReader::open(cache.join("huge_portrait.jpg"))
            .unwrap()
            .decode()
            .unwrap();
        assert_eq!(out.dimensions(), (320, 180));

        let _ = fs::remove_dir_all(&root);
    }
}
