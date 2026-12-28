//! Unit tests for the thumbnail cache's file side (#788). The App-level
//! behaviour (render hit/miss, incognito, privacy hooks, /clearcache) is in
//! `app_tests.rs`, `thumb_cache_788`.

use super::*;
use crate::test_support::test_tempdir;

/// A `w`x`h` gradient JPEG at `dir/name`; returns its path.
fn write_jpeg(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
    let path = dir.join(name);
    image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
    })
    .save(&path)
    .expect("write jpeg");
    path
}

fn row(key: &str, bytes: u64, last_used_ms: i64) -> ThumbRow {
    ThumbRow {
        key: key.to_string(),
        src_path: format!("/src/{key}.jpg"),
        bytes,
        last_used_ms,
    }
}

#[test]
fn thumb_dims_fit_caps_times_cell_pixels_and_never_upscale() {
    // fit(2000x1500, 10*8=80, 5*16=80): width-bound, 80x60.
    assert_eq!(thumb_dims(2000, 1500, 10, 5), (80, 60));
    // Portrait, height-bound: fit(1500x2000, 80, 80) = 60x80.
    assert_eq!(thumb_dims(1500, 2000, 10, 5), (60, 80));
    // Already within the box: unchanged, never upscaled.
    assert_eq!(thumb_dims(50, 40, 10, 5), (50, 40));
    // Default caps (40 x 30 cells) on a 12 MP photo: fit(4000x3000, 320, 480).
    assert_eq!(thumb_dims(4000, 3000, 40, 30), (320, 240));
}

#[test]
fn key_is_stable_and_changes_with_caps_and_content() {
    let dir = test_tempdir();
    let src = write_jpeg(&dir, "a.jpg", 64, 48);
    let k1 = thumb_key(&src, 10, 5).unwrap();
    assert_eq!(k1.len(), 32);
    assert_eq!(thumb_key(&src, 10, 5).unwrap(), k1, "stable");
    assert_ne!(thumb_key(&src, 11, 5).unwrap(), k1, "cap_w is in the key");
    assert_ne!(thumb_key(&src, 10, 6).unwrap(), k1, "cap_h is in the key");
    // New content of a different size: a new key.
    write_jpeg(&dir, "a.jpg", 32, 24);
    assert_ne!(thumb_key(&src, 10, 5).unwrap(), k1, "edited original");
    assert!(thumb_key(&dir.join("missing.jpg"), 10, 5).is_none());
}

#[test]
fn account_dir_is_per_db_and_never_contains_the_db_path() {
    let root = Path::new("cache-root");
    let a = account_dir(
        root,
        Path::new("/home/u/.local/share/siggy/+15551234567.db"),
    );
    let b = account_dir(
        root,
        Path::new("/home/u/.local/share/siggy/+15559999999.db"),
    );
    assert_ne!(a, b);
    assert!(a.starts_with(root.join("siggy").join("thumbs")));
    let scope = a.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(scope.len(), 16);
    assert!(scope.chars().all(|c| c.is_ascii_hexdigit()), "{scope}");
    assert!(
        !a.to_string_lossy().contains("1555"),
        "no phone number in the path"
    );
}

#[test]
fn lru_victims_drop_oldest_first_down_to_ninety_percent() {
    // Total 1000 over a cap of 900: trim to <= 810, oldest first.
    let rows = vec![
        row("oldest", 100, 1),
        row("older", 100, 2),
        row("mid", 300, 3),
        row("newest", 500, 4),
    ];
    assert_eq!(lru_victims(&rows, 900), vec!["oldest", "older"]);
    // Within the cap: nothing.
    assert!(lru_victims(&rows, 1000).is_empty());
    // A cap of 0 empties the cache.
    assert_eq!(lru_victims(&rows, 0).len(), 4);
}

#[test]
fn lru_victims_stop_at_the_ninety_percent_target_not_the_cap() {
    // Cap 1000, total 1100: dropping "a" (100) gets to the cap, but the
    // target is 900, so "b" goes too.
    let rows = vec![row("a", 100, 1), row("b", 100, 2), row("c", 900, 3)];
    assert_eq!(lru_victims(&rows, 1000), vec!["a", "b"]);
}

#[test]
fn decode_for_render_writes_a_thumb_then_hits_it() {
    let dir = test_tempdir();
    let cache = dir.join("cache");
    let src = write_jpeg(&dir, "photo.jpg", 2000, 1500);
    let path = src.to_string_lossy().into_owned();

    let miss = decode_for_render(&path, Some(&cache), 10, 5).unwrap();
    assert!(!miss.from_cache);
    assert_eq!(miss.src_dims, (2000, 1500));
    assert_eq!(
        miss.img.dimensions(),
        (80, 60),
        "renders from the thumbnail"
    );
    let rec = miss.record.expect("a thumbnail was written");
    let file = thumb_file(&cache, &rec.key);
    assert_eq!(rec.bytes, std::fs::metadata(&file).unwrap().len());
    assert_eq!(rec.src_path, path);
    assert_eq!(
        image::image_dimensions(&file).unwrap(),
        (80, 60),
        "thumb = fit(src, cap_w*8, cap_h*16)"
    );

    let hit = decode_for_render(&path, Some(&cache), 10, 5).unwrap();
    assert!(hit.from_cache);
    assert_eq!(hit.src_dims, (2000, 1500), "geometry from the original");
    assert_eq!(hit.record.unwrap().key, rec.key);
}

#[test]
fn decode_for_render_without_a_cache_dir_writes_nothing() {
    let dir = test_tempdir();
    let src = write_jpeg(&dir, "photo.jpg", 200, 100);
    let d = decode_for_render(&src.to_string_lossy(), None, 10, 5).unwrap();
    assert!(!d.from_cache && d.record.is_none());
    assert_eq!(d.img.dimensions(), (200, 100), "the full original");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

#[test]
fn small_original_is_cached_at_its_own_size() {
    let dir = test_tempdir();
    let cache = dir.join("cache");
    let src = write_jpeg(&dir, "small.jpg", 40, 30);
    let d = decode_for_render(&src.to_string_lossy(), Some(&cache), 10, 5).unwrap();
    let file = thumb_file(&cache, &d.record.unwrap().key);
    assert_eq!(
        image::image_dimensions(file).unwrap(),
        (40, 30),
        "not upscaled"
    );
}

#[test]
fn exif_rotated_original_gives_a_portrait_thumb() {
    // #792: 2000x1000 landscape pixels tagged Orientation=6 display as
    // 1000x2000 portrait; the thumbnail stores the oriented image.
    let dir = test_tempdir();
    let cache = dir.join("cache");
    let src = dir.join("rotated.jpg");
    std::fs::write(
        &src,
        crate::image_render::test_jpeg_with_orientation(2000, 1000, 6),
    )
    .unwrap();
    let d = decode_for_render(&src.to_string_lossy(), Some(&cache), 10, 5).unwrap();
    assert_eq!(d.src_dims, (1000, 2000));
    let file = thumb_file(&cache, &d.record.unwrap().key);
    // fit(1000x2000, 80, 80) = 40x80.
    assert_eq!(image::image_dimensions(&file).unwrap(), (40, 80));
    // And the hit path reads it back the same way up.
    let hit = decode_for_render(&src.to_string_lossy(), Some(&cache), 10, 5).unwrap();
    assert!(hit.from_cache);
    assert_eq!(hit.img.dimensions(), (40, 80));
    assert_eq!(hit.src_dims, (1000, 2000));
}

#[test]
fn unreadable_thumb_falls_back_to_the_original_and_is_rewritten() {
    let dir = test_tempdir();
    let cache = dir.join("cache");
    let src = write_jpeg(&dir, "photo.jpg", 400, 300);
    let path = src.to_string_lossy().into_owned();
    let key = decode_for_render(&path, Some(&cache), 10, 5)
        .unwrap()
        .record
        .unwrap()
        .key;
    std::fs::write(thumb_file(&cache, &key), b"not a png").unwrap();

    let d = decode_for_render(&path, Some(&cache), 10, 5).unwrap();
    assert!(!d.from_cache, "corrupt thumb is a miss");
    assert!(
        image::image_dimensions(thumb_file(&cache, &key)).is_ok(),
        "rewritten"
    );
}

#[test]
fn sweep_removes_missing_file_rows_stray_files_and_orphans() {
    let dir = test_tempdir();
    let cache = dir.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let src = write_jpeg(&dir, "kept.jpg", 10, 10);
    let src_s = src.to_string_lossy().into_owned();
    let gone_src = dir
        .join("deleted-original.jpg")
        .to_string_lossy()
        .into_owned();
    std::fs::write(thumb_file(&cache, "live"), b"x").unwrap();
    std::fs::write(thumb_file(&cache, "orphan"), b"x").unwrap();
    std::fs::write(thumb_file(&cache, "stray"), b"x").unwrap();
    std::fs::write(cache.join("crashed.123-456.tmp"), b"x").unwrap();
    std::fs::write(cache.join("not-ours.txt"), b"x").unwrap();
    let rows = vec![
        ("live".to_string(), src_s.clone()),
        ("nofile".to_string(), src_s),
        ("orphan".to_string(), gone_src),
        // Not a path on this computer (here: not even an absolute one).
        ("elsewhere".to_string(), "Cargo.toml".to_string()),
    ];
    std::fs::write(thumb_file(&cache, "elsewhere"), b"x").unwrap();
    assert!(Path::new("Cargo.toml").exists());

    let received = ReceivedDirs::new(Path::new(""));
    let mut stale = sweep_files(&cache, &rows, SystemTime::now(), &received);
    stale.sort();

    assert_eq!(stale, vec!["elsewhere", "nofile", "orphan"]);
    assert!(!thumb_file(&cache, "elsewhere").exists());
    assert!(thumb_file(&cache, "live").exists());
    assert!(!thumb_file(&cache, "orphan").exists(), "original is gone");
    assert!(!thumb_file(&cache, "stray").exists(), "no index row");
    assert!(!cache.join("crashed.123-456.tmp").exists());
    assert!(cache.join("not-ours.txt").exists(), "only our own files");
}

#[test]
fn sweep_keeps_stray_files_newer_than_its_snapshot() {
    // A render may write a file between the row snapshot and the scan.
    let dir = test_tempdir();
    std::fs::write(thumb_file(&dir, "fresh"), b"x").unwrap();
    let before = SystemTime::UNIX_EPOCH;
    let received = ReceivedDirs::new(Path::new(""));
    assert!(sweep_files(&dir, &[], before, &received).is_empty());
    assert!(thumb_file(&dir, "fresh").exists());
}

#[test]
fn clear_dir_and_remove_files_report_freed_bytes() {
    let dir = test_tempdir();
    std::fs::write(thumb_file(&dir, "a"), [0u8; 100]).unwrap();
    std::fs::write(thumb_file(&dir, "b"), [0u8; 50]).unwrap();
    std::fs::write(thumb_file(&dir, "c"), [0u8; 25]).unwrap();
    assert_eq!(
        remove_files(&dir, &["a".to_string(), "zz".to_string()]),
        100
    );
    assert_eq!(clear_dir(&dir), 75);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn cache_dir_is_0700_and_files_are_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = test_tempdir();
    let cache = dir.join("thumbs").join("scope");
    let img = DynamicImage::new_rgb8(4, 4);
    write_thumb(&cache, "k", &img).unwrap();
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&cache), 0o700);
    assert_eq!(mode(&dir.join("thumbs")), 0o700, "created parents too");
    assert_eq!(mode(&thumb_file(&cache, "k")), 0o600);
}

#[test]
fn format_mb_has_one_decimal() {
    assert_eq!(format_mb(0), "0.0 MB");
    assert_eq!(format_mb(12_897_484), "12.3 MB");
    assert_eq!(mb_to_bytes(200), 200 * 1024 * 1024);
}
