use crate::config::{is_valid_folder_segment, AppConfig};
use crate::history::RunHistoryEntry;
use crate::sorter::{
    copy_or_move_file, encode_jpeg_data_url, file_extension_lower, normalized_extensions,
    open_image_any,
};
use chrono::Local;
use image::imageops::{self, FilterType};
use image::{DynamicImage, GenericImageView, Rgb, RgbImage};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as FmtWrite;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

pub const DUPLICATES_FOLDER_NAME: &str = "_duplicates";
const DEDUP_CACHE_VERSION: u32 = 3;
const DEFAULT_VISUAL_THRESHOLD: u8 = 4;
const DEFAULT_AMBIGUOUS_CLOSE_MAX: u8 = 22;
const DEFAULT_AMBIGUOUS_NOMETA_MAX: u8 = 13;
const DEFAULT_AMBIGUOUS_DISTANT_MAX: u8 = 12;
const DEFAULT_CROP_NOMETA_MAX: u8 = 10;
const DEFAULT_CROP_DISTANT_MAX: u8 = 8;
const DEFAULT_DISTANT_HASH_AGREE_MAX: u8 = 22;
const DEFAULT_EXIF_CLOSE_SECS: i64 = 300;
const DEFAULT_SEQ_CLOSE_GAP: u64 = 25;
const DEFAULT_MTIME_CLOSE_SECS: u64 = 120;
const COLOR_VISUAL_MAX: f64 = 0.25;
const COLOR_CLOSE_MAX: f64 = 0.50;
const COLOR_NOMETA_MAX: f64 = 0.34;
const COLOR_NOMETA_CROP_MAX: f64 = 0.30;
const COLOR_DISTANT_MAX: f64 = 0.32;
const COLOR_DISTANT_CROP_MAX: f64 = 0.28;
const DEFAULT_MAX_AI_PAIRS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DedupRequest {
    pub target_dir: String,
    pub include_subfolders: bool,
    pub use_ai_arbiter: bool,
    pub visual_threshold: Option<u8>,
    pub ambiguous_max: Option<u8>,
    #[serde(default)]
    pub ambiguous_distant_max: Option<u8>,
    pub max_ai_pairs: Option<usize>,
}

impl Default for DedupRequest {
    fn default() -> Self {
        Self {
            target_dir: String::new(),
            include_subfolders: true,
            use_ai_arbiter: true,
            visual_threshold: Some(DEFAULT_VISUAL_THRESHOLD),
            ambiguous_max: Some(DEFAULT_AMBIGUOUS_CLOSE_MAX),
            ambiguous_distant_max: Some(DEFAULT_AMBIGUOUS_DISTANT_MAX),
            max_ai_pairs: Some(DEFAULT_MAX_AI_PAIRS),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DedupFileMeta {
    pub path: String,
    pub filename: String,
    pub size_bytes: u64,
    pub mtime_secs: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub blake3: Option<String>,
    pub dhash_hex: Option<String>,
    #[serde(default)]
    pub phash_hex: Option<String>,
    #[serde(default)]
    pub quality_score: Option<f64>,
    pub category: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterMemberScore {
    pub file: DedupFileMeta,
    pub total_score: f64,
    pub ai_score: Option<f64>,
    pub objective_score: f64,
    pub is_best: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateCluster {
    pub id: String,
    pub best: DedupFileMeta,
    pub duplicates: Vec<DedupFileMeta>,
    pub members: Vec<ClusterMemberScore>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExactDuplicateGroup {
    pub blake3: String,
    pub size_bytes: u64,
    pub canonical: DedupFileMeta,
    pub duplicates: Vec<DedupFileMeta>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiVerdictKind {
    Duplicate,
    BurstKeepBest,
    Different,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimilarPairResult {
    pub id: String,
    pub kind: String,
    pub hamming_distance: u8,
    pub file_a: DedupFileMeta,
    pub file_b: DedupFileMeta,
    pub verdict: Option<AiVerdictKind>,
    pub preferred_file: String,
    pub reason: String,
    pub confidence: Option<f64>,
    pub from_cache: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StageStats {
    pub stage1_ms: u64,
    pub stage2_ms: u64,
    pub stage3_ms: u64,
    pub total_ms: u64,
    pub stage1_size_groups: usize,
    pub stage1_hashed_files: usize,
    pub stage1_cache_hits: usize,
    pub stage1_exact_groups: usize,
    pub stage1_exact_duplicates: usize,
    pub stage2_candidates: usize,
    pub stage2_dhash_computed: usize,
    pub stage2_cache_hits: usize,
    pub stage2_decode_errors: usize,
    pub stage2_visual_pairs: usize,
    pub stage2_ambiguous_pairs: usize,
    #[serde(default)]
    pub stage2_close_pairs: usize,
    #[serde(default)]
    pub stage2_distant_pairs: usize,
    #[serde(default)]
    pub stage2_color_rejected: usize,
    pub stage3_ai_evaluated: usize,
    pub stage3_cache_hits: usize,
    pub stage3_duplicates: usize,
    pub stage3_bursts: usize,
    pub stage3_different: usize,
    pub stage3_errors: usize,
    #[serde(default)]
    pub stage3_transitive_skipped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DedupReport {
    pub target_dir: String,
    pub duplicates_dir: String,
    pub total_scanned: usize,
    pub cancelled: bool,
    pub exact_groups: Vec<ExactDuplicateGroup>,
    #[serde(default)]
    pub clusters: Vec<DuplicateCluster>,
    pub similar_pairs: Vec<SimilarPairResult>,
    pub errors: Vec<String>,
    pub stats: StageStats,
}

#[derive(Debug, Clone, Serialize)]
pub struct DedupScanSummary {
    pub dir_exists: bool,
    pub total_files: usize,
    pub valid_count: usize,
    pub ignored_count: usize,
    pub cached_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DedupEvent {
    Stage {
        stage: u8,
        title: String,
        detail: String,
        current: usize,
        total: usize,
    },
    Finished {
        report: Box<DedupReport>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DedupMoveResult {
    pub moved: usize,
    pub skipped: usize,
    pub duplicates_dir: String,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct CachedFileEntry {
    size_bytes: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    blake3: Option<String>,
    dhash: Option<u64>,
    #[serde(default)]
    phash: Option<u64>,
    #[serde(default)]
    center_dhash: Option<u64>,
    #[serde(default)]
    color_hist: Option<[u16; 27]>,
    #[serde(default)]
    exif_timestamp: Option<i64>,
    #[serde(default)]
    exif_checked: bool,
    #[serde(default)]
    sharpness: Option<f64>,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedVerdictEntry {
    verdict: AiVerdictKind,
    preferred_file: String,
    reason: String,
    confidence: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct DedupCache {
    version: u32,
    files: HashMap<String, CachedFileEntry>,
    verdicts: HashMap<String, CachedVerdictEntry>,
    quality_scores: HashMap<String, f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairProximity {
    ExifClose,
    SequenceClose,
    MtimeClose,
    NoMeta,
    Distant,
}

impl PairProximity {
    pub fn is_close(self) -> bool {
        matches!(self, Self::ExifClose | Self::SequenceClose | Self::MtimeClose)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ExifClose => "exif_vicina",
            Self::SequenceClose => "seq_vicina",
            Self::MtimeClose => "mtime_vicina",
            Self::NoMeta => "no_meta",
            Self::Distant => "lontana",
        }
    }
}

#[derive(Debug, Clone)]
struct ScannedFile {
    path: PathBuf,
    path_str: String,
    filename: String,
    size_bytes: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    width: Option<u32>,
    height: Option<u32>,
    blake3: Option<String>,
    dhash: Option<u64>,
    phash: Option<u64>,
    center_dhash: Option<u64>,
    color_hist: Option<[u16; 27]>,
    exif_timestamp: Option<i64>,
    exif_checked: bool,
    seq_key: Option<(String, u64)>,
    sharpness: Option<f64>,
    category: Option<String>,
}

impl ScannedFile {
    fn to_meta(&self) -> DedupFileMeta {
        DedupFileMeta {
            path: self.path_str.clone(),
            filename: self.filename.clone(),
            size_bytes: self.size_bytes,
            mtime_secs: self.mtime_secs,
            width: self.width,
            height: self.height,
            blake3: self.blake3.clone(),
            dhash_hex: self.dhash.map(|h| format!("{h:016x}")),
            phash_hex: self.phash.map(|h| format!("{h:016x}")),
            quality_score: self.sharpness,
            category: self.category.clone(),
        }
    }

    fn fingerprint(&self) -> String {
        if let Some(hash) = &self.blake3 {
            format!("b3:{hash}")
        } else {
            format!(
                "ph:{}|{}|{}|{:016x}|{:016x}",
                normalize_path_key(&self.path_str),
                self.size_bytes,
                self.mtime_secs,
                self.dhash.unwrap_or(0),
                self.phash.unwrap_or(0)
            )
        }
    }
}

#[derive(Debug, Clone)]
struct AmbiguousPairCandidate {
    idx_a: usize,
    idx_b: usize,
    distance: u8,
    dhash_dist: u8,
    phash_dist: u8,
    crop_dist: u8,
    color_dist: f64,
    proximity: PairProximity,
}

struct DisjointSet {
    parent: Vec<usize>,
}

impl DisjointSet {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, x: usize) -> usize {
        if self.parent[x] != x {
            let root = self.find(self.parent[x]);
            self.parent[x] = root;
        }
        self.parent[x]
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.parent[rb] = ra;
        }
    }
}

struct RunningGuard(Arc<AtomicBool>);
impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn normalize_path_key(raw: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        raw.trim().to_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        raw.trim().to_string()
    }
}

fn load_dedup_cache(path: &Path) -> DedupCache {
    let Ok(content) = fs::read_to_string(path) else {
        return DedupCache {
            version: DEDUP_CACHE_VERSION,
            ..Default::default()
        };
    };
    let mut cache = serde_json::from_str::<DedupCache>(&content).unwrap_or_default();
    if cache.version != DEDUP_CACHE_VERSION {
        cache = DedupCache {
            version: DEDUP_CACHE_VERSION,
            ..Default::default()
        };
    }
    cache
}

fn save_dedup_cache(path: &Path, cache: &mut DedupCache) -> Result<(), String> {
    cache.version = DEDUP_CACHE_VERSION;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Impossibile creare cartella cache dedup: {e}"))?;
    }
    let json = serde_json::to_string(cache)
        .map_err(|e| format!("Errore serializzazione cache dedup: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Errore scrittura cache dedup: {e}"))
}

pub fn clear_dedup_cache(path: &Path) -> Result<(), String> {
    if path.exists() {
        fs::remove_file(path)
            .map_err(|e| format!("Impossibile eliminare cache duplicati: {e}"))?;
    }
    Ok(())
}

fn file_mtime(meta: &fs::Metadata) -> (u64, u32) {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0))
}

fn compute_blake3(path: &Path) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Errore apertura file {}: {e}", path.display()))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = blake3::Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Errore lettura file {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Computes a 64-bit horizontal difference hash (`dHash`) from a 9×8 grayscale downsample.
pub fn compute_dhash_64(img: &DynamicImage) -> u64 {
    let gray = img.grayscale();
    let small = imageops::resize(&gray.to_luma8(), 9, 8, FilterType::Triangle);
    let mut hash = 0u64;
    let mut bit_idx = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << bit_idx;
            }
            bit_idx += 1;
        }
    }
    hash
}

/// Computes a 64-bit discrete cosine transform perceptual hash (`pHash`) on a 32×32 grayscale grid.
pub fn compute_phash_64(img: &DynamicImage) -> u64 {
    const N: usize = 32;
    const LOW: usize = 8;

    let gray = img.grayscale();
    let small = imageops::resize(&gray.to_luma8(), N as u32, N as u32, FilterType::Triangle);

    let mut row_dct = [[0.0f64; LOW]; N];
    for (y, row_out) in row_dct.iter_mut().enumerate() {
        for (u, slot) in row_out.iter_mut().enumerate() {
            let mut sum = 0.0;
            for x in 0..N {
                let p = f64::from(small.get_pixel(x as u32, y as u32)[0]);
                let angle = std::f64::consts::PI * (2 * x + 1) as f64 * (u as f64) / (2.0 * N as f64);
                sum += p * angle.cos();
            }
            *slot = sum;
        }
    }

    let mut ac = [0.0f64; 63];
    let mut k = 0usize;
    for u in 0..LOW {
        for v in 0..LOW {
            if u == 0 && v == 0 {
                continue;
            }
            let mut sum = 0.0;
            for (y, row) in row_dct.iter().enumerate() {
                let angle = std::f64::consts::PI * (2 * y + 1) as f64 * (v as f64) / (2.0 * N as f64);
                sum += row[u] * angle.cos();
            }
            ac[k] = sum;
            k += 1;
        }
    }

    let mean = ac.iter().sum::<f64>() / (ac.len() as f64);

    let mut hash = 0u64;
    for (idx, &val) in ac.iter().enumerate() {
        if val > mean {
            hash |= 1u64 << (idx + 1);
        }
    }
    hash
}

/// Computes an objective sharpness/contrast/exposure quality metric on a downsampled frame.
pub fn compute_image_quality_score(img: &DynamicImage) -> f64 {
    let gray = img.grayscale();
    let (w, h) = gray.dimensions();
    let resized = if w > 512 || h > 512 {
        gray.resize(512, 512, FilterType::Triangle)
    } else {
        gray
    };
    let luma = resized.to_luma8();
    let (rw, rh) = luma.dimensions();
    if rw < 3 || rh < 3 {
        return 0.0;
    }

    let mut count = 0.0f64;
    let mut sum_lap = 0.0f64;
    let mut sum_lap2 = 0.0f64;
    let mut sum_luma = 0.0f64;
    let mut sum_luma2 = 0.0f64;
    let mut clipped = 0.0f64;

    for y in 1..(rh - 1) {
        for x in 1..(rw - 1) {
            let center = i32::from(luma.get_pixel(x, y)[0]);
            let lap = i32::from(luma.get_pixel(x - 1, y)[0])
                + i32::from(luma.get_pixel(x + 1, y)[0])
                + i32::from(luma.get_pixel(x, y - 1)[0])
                + i32::from(luma.get_pixel(x, y + 1)[0])
                - 4 * center;
            let lap_f = f64::from(lap);
            let pix_f = f64::from(center);
            sum_lap += lap_f;
            sum_lap2 += lap_f * lap_f;
            sum_luma += pix_f;
            sum_luma2 += pix_f * pix_f;
            if !(8..=247).contains(&center) {
                clipped += 1.0;
            }
            count += 1.0;
        }
    }

    if count <= 0.0 {
        return 0.0;
    }
    let lap_mean = sum_lap / count;
    let lap_var = ((sum_lap2 / count) - lap_mean * lap_mean).max(0.0);
    let luma_mean = sum_luma / count;
    let luma_var = ((sum_luma2 / count) - luma_mean * luma_mean).max(0.0);
    let exposure_factor = 1.0 - 0.5 * (clipped / count).clamp(0.0, 1.0);

    (lap_var.sqrt() * 0.7 + luma_var.sqrt() * 0.3) * exposure_factor
}

/// Computes a 64-bit `dHash` on the central ~70% region to match zoomed or cropped shots.
pub fn compute_center_dhash_64(img: &DynamicImage) -> u64 {
    let (w, h) = img.dimensions();
    if w < 16 || h < 16 {
        return compute_dhash_64(img);
    }
    let x0 = (w * 15) / 100;
    let y0 = (h * 15) / 100;
    let cw = w.saturating_sub(2 * x0).clamp(9, w - x0);
    let ch = h.saturating_sub(2 * y0).clamp(8, h - y0);
    let cropped = img.crop_imm(x0, y0, cw, ch);
    compute_dhash_64(&cropped)
}

fn soft_channel_weights(v: f32) -> [f32; 3] {
    if v <= 42.5 {
        [1.0, 0.0, 0.0]
    } else if v < 127.5 {
        let t = (v - 42.5) / 85.0;
        [1.0 - t, t, 0.0]
    } else if v < 212.5 {
        let t = (v - 127.5) / 85.0;
        [0.0, 1.0 - t, t]
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Computes a compact 27-bin trilinear RGB color histogram normalized to a sum of 1000.
pub fn compute_color_hist(img: &DynamicImage) -> [u16; 27] {
    let small = imageops::resize(&img.to_rgb8(), 48, 48, FilterType::Triangle);
    let mut bins = [0.0f64; 27];
    let total_pixels = f64::from(small.width() * small.height());
    if total_pixels <= 0.0 {
        return [0u16; 27];
    }

    for px in small.pixels() {
        let wr = soft_channel_weights(f32::from(px[0]));
        let wg = soft_channel_weights(f32::from(px[1]));
        let wb = soft_channel_weights(f32::from(px[2]));
        for (r, &vr) in wr.iter().enumerate() {
            if vr <= 0.0 {
                continue;
            }
            for (g, &vg) in wg.iter().enumerate() {
                if vg <= 0.0 {
                    continue;
                }
                let rg = f64::from(vr * vg);
                for (b, &vb) in wb.iter().enumerate() {
                    if vb <= 0.0 {
                        continue;
                    }
                    bins[r * 9 + g * 3 + b] += rg * f64::from(vb);
                }
            }
        }
    }

    let scale = 1000.0 / total_pixels;
    let mut out = [0u16; 27];
    for (slot, val) in out.iter_mut().zip(bins.iter()) {
        *slot = (val * scale).round().clamp(0.0, 1000.0) as u16;
    }
    out
}

/// Returns normalized L1 distance (`0.0..=1.0`) between two 27-bin RGB histograms.
pub fn color_hist_distance(a: &[u16; 27], b: &[u16; 27]) -> f64 {
    let diff_sum: u32 = a.iter().zip(b.iter()).map(|(&x, &y)| u32::from(x.abs_diff(y))).sum();
    (f64::from(diff_sum) / 2000.0).clamp(0.0, 1.0)
}

fn parse_exif_datetime_str(raw: &str) -> Option<i64> {
    let cleaned = raw.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let slice: String = cleaned.chars().take(19).collect();
    if slice.len() < 19 {
        return None;
    }
    chrono::NaiveDateTime::parse_from_str(&slice, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&slice, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|dt| dt.and_utc().timestamp())
}

/// Reads capture timestamp from EXIF (`DateTimeOriginal` -> `DateTimeDigitized` -> `DateTime`).
pub fn read_exif_capture_timestamp(path: &Path) -> Option<i64> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let exif = exif::Reader::new().read_from_container(&mut reader).ok()?;
    for tag in [
        exif::Tag::DateTimeOriginal,
        exif::Tag::DateTimeDigitized,
        exif::Tag::DateTime,
    ] {
        if let Some(field) = exif.get_field(tag, exif::In::PRIMARY) {
            if let exif::Value::Ascii(ref vecs) = field.value {
                for bytes in vecs {
                    if let Ok(text) = std::str::from_utf8(bytes) {
                        if let Some(ts) = parse_exif_datetime_str(text) {
                            return Some(ts);
                        }
                    }
                }
            }
            let disp = field.display_value().to_string();
            if let Some(ts) = parse_exif_datetime_str(&disp) {
                return Some(ts);
            }
        }
    }
    None
}

/// Extracts `(normalized_prefix, trailing_sequence_number)` from camera-style filenames.
pub fn parse_filename_sequence(filename: &str) -> Option<(String, u64)> {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .trim()
        .to_lowercase();
    if stem.is_empty() {
        return None;
    }
    let digit_start = stem
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_digit())
        .map(|(i, _)| i)
        .last()?;
    let digits = &stem[digit_start..];
    if digits.is_empty() || digits.len() > 18 {
        return None;
    }
    let num = digits.parse::<u64>().ok()?;
    let mut prefix = stem[..digit_start].to_string();
    if prefix == "img_e" {
        prefix = "img_".to_string();
    }
    Some((prefix, num))
}

fn compute_mtime_reliability(
    files: &[ScannedFile],
    candidate_indices: &[usize],
) -> (bool, HashMap<usize, usize>) {
    let mut crowd_map = HashMap::with_capacity(candidate_indices.len());
    let valid: Vec<(usize, u64)> = candidate_indices
        .iter()
        .copied()
        .filter_map(|idx| {
            let m = files[idx].mtime_secs;
            if m > 0 {
                Some((idx, m))
            } else {
                None
            }
        })
        .collect();
    if valid.len() < 2 {
        return (false, crowd_map);
    }

    let mut min_m = u64::MAX;
    let mut max_m = 0u64;
    let mut buckets: HashMap<u64, usize> = HashMap::new();
    for &(_, m) in &valid {
        min_m = min_m.min(m);
        max_m = max_m.max(m);
        *buckets.entry(m / 10).or_insert(0) += 1;
    }

    if max_m.saturating_sub(min_m) <= 300 {
        return (false, crowd_map);
    }
    if valid.len() >= 4 {
        let max_bucket = buckets.values().copied().max().unwrap_or(0);
        if (max_bucket as f64 / valid.len() as f64) > 0.50 {
            return (false, crowd_map);
        }
    }

    for &(idx_a, ma) in &valid {
        let crowd = valid
            .iter()
            .filter(|&&(idx_b, mb)| idx_b != idx_a && ma.abs_diff(mb) <= 60)
            .count();
        crowd_map.insert(idx_a, crowd);
    }
    (true, crowd_map)
}

fn classify_pair_proximity(
    a: &ScannedFile,
    b: &ScannedFile,
    mtime_reliable: bool,
    crowd_a: usize,
    crowd_b: usize,
) -> PairProximity {
    if let (Some(ta), Some(tb)) = (a.exif_timestamp, b.exif_timestamp) {
        if ta.abs_diff(tb) <= DEFAULT_EXIF_CLOSE_SECS as u64 {
            return PairProximity::ExifClose;
        }
        return PairProximity::Distant;
    }

    if let (Some((pa, na)), Some((pb, nb))) = (&a.seq_key, &b.seq_key) {
        if pa == pb && na.abs_diff(*nb) <= DEFAULT_SEQ_CLOSE_GAP {
            return PairProximity::SequenceClose;
        }
    }

    if mtime_reliable
        && a.mtime_secs > 0
        && b.mtime_secs > 0
        && crowd_a <= 15
        && crowd_b <= 15
        && a.mtime_secs.abs_diff(b.mtime_secs) <= DEFAULT_MTIME_CLOSE_SECS
    {
        return PairProximity::MtimeClose;
    }

    PairProximity::NoMeta
}

struct Stage2Thresholds {
    visual_threshold: u8,
    close_max: u8,
    nometa_max: u8,
    distant_max: u8,
}

struct PairEvalMetrics {
    eff_dist: u8,
    full_dist: u8,
    dhash_dist: u8,
    phash_dist: u8,
    crop_dist: u8,
    color_dist: f64,
    proximity: PairProximity,
    admitted: bool,
    color_rejected: bool,
}

fn evaluate_stage2_pair(
    a: &ScannedFile,
    b: &ScannedFile,
    proximity: PairProximity,
    thr: &Stage2Thresholds,
) -> PairEvalMetrics {
    let dhash_dist = a
        .dhash
        .zip(b.dhash)
        .map(|(x, y)| hamming_distance(x, y))
        .unwrap_or(64);
    let phash_dist = a
        .phash
        .zip(b.phash)
        .map(|(x, y)| hamming_distance(x, y))
        .unwrap_or(64);
    let full_dist = dhash_dist.min(phash_dist);

    let crop_ab = a
        .center_dhash
        .zip(b.dhash)
        .map(|(x, y)| hamming_distance(x, y))
        .unwrap_or(64);
    let crop_ba = a
        .dhash
        .zip(b.center_dhash)
        .map(|(x, y)| hamming_distance(x, y))
        .unwrap_or(64);
    let crop_asym = crop_ab.min(crop_ba);
    let crop_cc = a
        .center_dhash
        .zip(b.center_dhash)
        .map(|(x, y)| hamming_distance(x, y))
        .unwrap_or(64);
    let crop_dist = if proximity.is_close() {
        crop_asym.min(crop_cc)
    } else {
        crop_asym
    };
    let eff_dist = full_dist.min(crop_dist);

    let color_dist = a
        .color_hist
        .zip(b.color_hist)
        .map(|(ca, cb)| color_hist_distance(&ca, &cb))
        .unwrap_or(0.0);

    let (perceptual_ok, color_ok) = if proximity.is_close() {
        let p_ok =
            eff_dist <= thr.close_max && (eff_dist <= 12 || aspect_ratio_compatible(a, b));
        let c_ok = color_dist <= COLOR_CLOSE_MAX;
        (p_ok, c_ok)
    } else if proximity == PairProximity::NoMeta {
        let hash_agree_max =
            DEFAULT_DISTANT_HASH_AGREE_MAX.max(thr.nometa_max.saturating_add(10));
        let full_ok = full_dist <= thr.nometa_max && dhash_dist.max(phash_dist) <= hash_agree_max;
        let crop_ok = crop_asym <= DEFAULT_CROP_NOMETA_MAX.min(thr.nometa_max);
        let p_ok = (full_ok || crop_ok) && (eff_dist <= 10 || aspect_ratio_compatible(a, b));
        let c_ok = (full_ok && color_dist <= COLOR_NOMETA_MAX)
            || (crop_ok && color_dist <= COLOR_NOMETA_CROP_MAX);
        (p_ok, c_ok)
    } else {
        let hash_agree_max =
            DEFAULT_DISTANT_HASH_AGREE_MAX.max(thr.distant_max.saturating_add(10));
        let full_ok = full_dist <= thr.distant_max && dhash_dist.max(phash_dist) <= hash_agree_max;
        let crop_ok = crop_asym <= DEFAULT_CROP_DISTANT_MAX.min(thr.distant_max);
        let p_ok = (full_ok || crop_ok) && (eff_dist <= 10 || aspect_ratio_compatible(a, b));
        let c_ok = (full_ok && color_dist <= COLOR_DISTANT_MAX)
            || (crop_ok && color_dist <= COLOR_DISTANT_CROP_MAX);
        (p_ok, c_ok)
    };

    PairEvalMetrics {
        eff_dist,
        full_dist,
        dhash_dist,
        phash_dist,
        crop_dist,
        color_dist,
        proximity,
        admitted: perceptual_ok && color_ok,
        color_rejected: perceptual_ok && !color_ok,
    }
}

fn aspect_ratio_compatible(a: &ScannedFile, b: &ScannedFile) -> bool {
    let (Some(wa), Some(ha), Some(wb), Some(hb)) = (a.width, a.height, b.width, b.height) else {
        return true;
    };
    if wa == 0 || ha == 0 || wb == 0 || hb == 0 {
        return true;
    }
    let ar_a = f64::from(wa) / f64::from(ha);
    let ar_b = f64::from(wb) / f64::from(hb);
    (ar_a / ar_b).max(ar_b / ar_a) <= 1.6
}

/// Counts differing bits between two 64-bit perceptual hashes.
pub fn hamming_distance(a: u64, b: u64) -> u8 {
    (a ^ b).count_ones() as u8
}

fn collect_valid_images_skipping_duplicates(
    dir: &Path,
    recursive: bool,
    valid_exts: &HashSet<String>,
    out: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if valid_exts.contains(&file_extension_lower(&path)) {
                out.push(path);
            }
        } else if recursive && path.is_dir() {
            let is_dup_dir = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(DUPLICATES_FOLDER_NAME))
                .unwrap_or(false);
            if is_dup_dir {
                continue;
            }
            collect_valid_images_skipping_duplicates(&path, true, valid_exts, out);
        }
    }
}

fn collect_all_files_skipping_duplicates(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            out.push(path);
        } else if recursive && path.is_dir() {
            let is_dup_dir = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(DUPLICATES_FOLDER_NAME))
                .unwrap_or(false);
            if is_dup_dir {
                continue;
            }
            collect_all_files_skipping_duplicates(&path, true, out);
        }
    }
}

pub fn scan_dedup_folder(
    cfg: &AppConfig,
    target_dir: &str,
    include_subfolders: bool,
    cache_path: &Path,
) -> DedupScanSummary {
    let trimmed = target_dir.trim();
    if trimmed.is_empty() {
        return DedupScanSummary {
            dir_exists: false,
            total_files: 0,
            valid_count: 0,
            ignored_count: 0,
            cached_count: 0,
        };
    }
    let dir = Path::new(trimmed);
    if !dir.exists() || !dir.is_dir() {
        return DedupScanSummary {
            dir_exists: false,
            total_files: 0,
            valid_count: 0,
            ignored_count: 0,
            cached_count: 0,
        };
    }

    let valid_exts = normalized_extensions(cfg);
    let mut all_paths = Vec::new();
    collect_all_files_skipping_duplicates(dir, include_subfolders, &mut all_paths);
    let total_files = all_paths.len();
    let valid_paths: Vec<PathBuf> = all_paths
        .into_iter()
        .filter(|p| valid_exts.contains(&file_extension_lower(p)))
        .collect();
    let valid_count = valid_paths.len();
    let ignored_count = total_files.saturating_sub(valid_count);

    let cache = load_dedup_cache(cache_path);
    let mut cached_count = 0usize;
    for p in valid_paths {
        let Ok(meta) = fs::metadata(&p) else {
            continue;
        };
        let (mtime_secs, mtime_nanos) = file_mtime(&meta);
        let key = normalize_path_key(&p.to_string_lossy());
        if let Some(entry) = cache.files.get(&key) {
            if entry.size_bytes == meta.len()
                && entry.mtime_secs == mtime_secs
                && entry.mtime_nanos == mtime_nanos
                && entry.dhash.is_some()
            {
                cached_count += 1;
            }
        }
    }

    DedupScanSummary {
        dir_exists: true,
        total_files,
        valid_count,
        ignored_count,
        cached_count,
    }
}

fn build_history_category_maps(history: &[RunHistoryEntry]) -> (HashMap<String, String>, HashMap<String, String>) {
    let mut by_path = HashMap::new();
    let mut by_name = HashMap::new();
    for run in history {
        for item in &run.items {
            if item.category == "ERRORE" || item.category == "esclusi" {
                continue;
            }
            by_path
                .entry(normalize_path_key(&item.file_path))
                .or_insert_with(|| item.category.clone());
            by_name
                .entry(item.filename.to_lowercase())
                .or_insert_with(|| item.category.clone());
        }
    }
    (by_path, by_name)
}

fn infer_category_for_file(
    file_path: &Path,
    target_dir: &Path,
    dest_dir: &Path,
    by_path: &HashMap<String, String>,
    by_name: &HashMap<String, String>,
) -> Option<String> {
    let raw_key = normalize_path_key(&file_path.to_string_lossy());
    if let Some(cat) = by_path.get(&raw_key) {
        return Some(cat.clone());
    }

    if let Ok(rel) = file_path.strip_prefix(dest_dir) {
        if let Some(first) = rel.components().next() {
            let seg = first.as_os_str().to_string_lossy().to_string();
            if !seg.is_empty() && !seg.eq_ignore_ascii_case(DUPLICATES_FOLDER_NAME) {
                return Some(seg);
            }
        }
    }

    if target_dir != dest_dir {
        if let Ok(rel) = file_path.strip_prefix(target_dir) {
            let mut comps = rel.components();
            if let (Some(first), Some(_second)) = (comps.next(), comps.next()) {
                let seg = first.as_os_str().to_string_lossy().to_string();
                if !seg.is_empty() && !seg.eq_ignore_ascii_case(DUPLICATES_FOLDER_NAME) {
                    return Some(seg);
                }
            }
        }
    }

    file_path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|name| by_name.get(&name.to_lowercase()))
        .cloned()
}

fn pick_preferred_ab(a: &ScannedFile, b: &ScannedFile) -> &'static str {
    let pixels_a = u64::from(a.width.unwrap_or(0)) * u64::from(a.height.unwrap_or(0));
    let pixels_b = u64::from(b.width.unwrap_or(0)) * u64::from(b.height.unwrap_or(0));
    if pixels_a != pixels_b {
        return if pixels_a > pixels_b { "A" } else { "B" };
    }
    if a.size_bytes != b.size_bytes {
        return if a.size_bytes > b.size_bytes { "A" } else { "B" };
    }
    let key_a = (a.mtime_secs, a.mtime_nanos, a.path_str.len());
    let key_b = (b.mtime_secs, b.mtime_nanos, b.path_str.len());
    if key_a <= key_b {
        "A"
    } else {
        "B"
    }
}

fn symmetric_verdict_key(a: &ScannedFile, b: &ScannedFile, model: &str) -> (String, bool) {
    let fp_a = a.fingerprint();
    let fp_b = b.fingerprint();
    if fp_a <= fp_b {
        (format!("{fp_a}::{fp_b}::{}", model.trim()), false)
    } else {
        (format!("{fp_b}::{fp_a}::{}", model.trim()), true)
    }
}

fn flip_ab(choice: &str) -> String {
    match choice {
        "A" => "B".to_string(),
        "B" => "A".to_string(),
        other => other.to_string(),
    }
}

fn format_resolution(file: &ScannedFile) -> String {
    match (file.width, file.height) {
        (Some(w), Some(h)) => format!("{w}x{h}"),
        _ => "sconosciuta".to_string(),
    }
}

fn format_size_kb(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn build_stage3_payload(
    cfg: &AppConfig,
    file_a: &ScannedFile,
    file_b: &ScannedFile,
    cand: &AmbiguousPairCandidate,
    images: Vec<String>,
    side_by_side_composite: bool,
) -> Value {
    let layout_hint = if side_by_side_composite {
        "L'immagine allegata mostra Foto A a sinistra e Foto B a destra."
    } else {
        "La prima immagine allegata è Foto A, la seconda immagine allegata è Foto B."
    };

    let state = format!(
        "{layout_hint} Confronto similarità visiva (min={} /64, dHash={}, pHash={}, crop70%={}, dist_colore={:.2}, prossimità={}).\n\
        Foto A: nome={}, risoluzione={}, dimensione={}, categoria={}.\n\
        Foto B: nome={}, risoluzione={}, dimensione={}, categoria={}.",
        cand.distance,
        cand.dhash_dist,
        cand.phash_dist,
        cand.crop_dist,
        cand.color_dist,
        cand.proximity.label(),
        file_a.filename,
        format_resolution(file_a),
        format_size_kb(file_a.size_bytes),
        file_a.category.as_deref().unwrap_or("non assegnata"),
        file_b.filename,
        format_resolution(file_b),
        format_size_kb(file_b.size_bytes),
        file_b.category.as_deref().unwrap_or("non assegnata"),
    );

    json!({
        "model": cfg.model.trim(),
        "state": state,
        "images": images,
        "questions": {
            "verdict": {
                "type": "choice",
                "instructions": "Stabilisci se Foto A e Foto B sono duplicati visivi, scatti a raffica della stessa scena da cui scegliere la migliore, oppure immagini chiaramente diverse.",
                "criteria": {
                    "duplicate": "Stessa identica immagine o soggetto equivalente (inclusi compressione, ridimensionamento, lieve ritaglio o filtro colore).",
                    "burst_keep_best": "Scatti a raffica o angolazioni quasi identiche della stessa scena: molto simili ma una è preferibile per nitidezza, esposizione o inquadratura.",
                    "different": "Scene diverse, soggetti differenti o scatti chiaramente non duplicati da conservare entrambi."
                }
            },
            "preferred_file": {
                "type": "choice",
                "instructions": "Tra Foto A e Foto B, quale conviene mantenere come scatto migliore per qualità visiva, nitidezza, composizione e risoluzione?",
                "criteria": {
                    "A": "Mantieni Foto A (qualità, nitidezza, inquadratura o risoluzione migliore).",
                    "B": "Mantieni Foto B (qualità, nitidezza, inquadratura o risoluzione migliore)."
                }
            }
        }
    })
}

fn encode_side_by_side_composite(path_a: &Path, path_b: &Path, quality: u8) -> Result<String, String> {
    let img_a = open_image_any(path_a)?;
    let img_b = open_image_any(path_b)?;

    let thumb_a = img_a.resize(512, 512, FilterType::Triangle).to_rgb8();
    let thumb_b = img_b.resize(512, 512, FilterType::Triangle).to_rgb8();

    let sep = 4u32;
    let total_w = thumb_a.width() + sep + thumb_b.width();
    let total_h = thumb_a.height().max(thumb_b.height());
    let mut canvas = RgbImage::from_pixel(total_w, total_h, Rgb([18, 20, 28]));

    let y_off_a = (total_h - thumb_a.height()) / 2;
    let y_off_b = (total_h - thumb_b.height()) / 2;
    imageops::overlay(&mut canvas, &thumb_a, 0, i64::from(y_off_a));
    imageops::overlay(
        &mut canvas,
        &thumb_b,
        i64::from(thumb_a.width() + sep),
        i64::from(y_off_b),
    );

    let dyn_comp = DynamicImage::ImageRgb8(canvas);
    let (_, data_url) = encode_jpeg_data_url(&dyn_comp, 1040, quality)?;
    Ok(data_url)
}

fn parse_verdict_str(raw: &str) -> Option<AiVerdictKind> {
    match raw.trim().to_lowercase().as_str() {
        "duplicate" | "exact_duplicate" | "visual_duplicate" => Some(AiVerdictKind::Duplicate),
        "burst_keep_best" | "burst" | "similar_keep_best" => Some(AiVerdictKind::BurstKeepBest),
        "different" | "distinct" => Some(AiVerdictKind::Different),
        _ => None,
    }
}

fn parse_preferred_str(raw: &str) -> Option<&'static str> {
    match raw.trim().to_uppercase().as_str() {
        "A" | "FILE_A" | "FOTO_A" => Some("A"),
        "B" | "FILE_B" | "FOTO_B" => Some("B"),
        _ => None,
    }
}

fn parse_stage3_response(
    json_resp: &Value,
    file_a: &ScannedFile,
    file_b: &ScannedFile,
) -> Result<(AiVerdictKind, String, String, Option<f64>), String> {
    // 1. Direct structured JSON schema: { "verdict": "...", "preferred_file": "A|B", "reason": "..." }
    if let Some(raw_verdict) = json_resp.get("verdict").and_then(|v| v.as_str()) {
        if let Some(verdict) = parse_verdict_str(raw_verdict) {
            let preferred = if verdict == AiVerdictKind::Different {
                "NONE".to_string()
            } else {
                json_resp
                    .get("preferred_file")
                    .and_then(|p| p.as_str())
                    .and_then(parse_preferred_str)
                    .unwrap_or_else(|| pick_preferred_ab(file_a, file_b))
                    .to_string()
            };
            let reason = json_resp
                .get("reason")
                .and_then(|r| r.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| match verdict {
                    AiVerdictKind::Duplicate => format!("Duplicato confermato dal modello (preferito: {preferred})."),
                    AiVerdictKind::BurstKeepBest => format!("Scatto a raffica: consigliato mantenere {preferred}."),
                    AiVerdictKind::Different => "Il modello ha valutato le due immagini come diverse.".to_string(),
                });
            let conf = json_resp.get("confidence").and_then(|c| c.as_f64());
            return Ok((verdict, preferred, reason, conf));
        }
    }

    // 2. Standard MinervaAIA `/v1/systemone` response: answers.verdict & answers.preferred_file
    let answers = json_resp
        .get("answers")
        .ok_or_else(|| "Campo 'answers' mancante nella risposta AI.".to_string())?;

    let verdict_ans = answers
        .get("verdict")
        .ok_or_else(|| "Campo 'answers.verdict' mancante nella risposta AI.".to_string())?;

    let raw_choice = verdict_ans
        .get("choice")
        .and_then(|c| c.as_str())
        .ok_or_else(|| "Campo 'answers.verdict.choice' mancante nella risposta AI.".to_string())?;

    let verdict = parse_verdict_str(raw_choice)
        .ok_or_else(|| format!("Verdetto AI non riconosciuto: '{raw_choice}'"))?;

    let verdict_prob = verdict_ans
        .get("probabilities")
        .and_then(|p| p.get(raw_choice))
        .and_then(|v| v.as_f64());

    let (preferred, pref_prob) = if verdict == AiVerdictKind::Different {
        ("NONE".to_string(), None)
    } else if let Some(pref_ans) = answers.get("preferred_file") {
        let raw_pref = pref_ans.get("choice").and_then(|c| c.as_str()).unwrap_or("");
        let pref_choice = parse_preferred_str(raw_pref)
            .unwrap_or_else(|| pick_preferred_ab(file_a, file_b));
        let p_prob = pref_ans
            .get("probabilities")
            .and_then(|p| p.get(pref_choice))
            .and_then(|v| v.as_f64());
        (pref_choice.to_string(), p_prob)
    } else {
        (pick_preferred_ab(file_a, file_b).to_string(), None)
    };

    let reason = verdict_ans
        .get("reason")
        .and_then(|r| r.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let pct = verdict_prob
                .map(|p| format!(" ({:.0}%)", p * 100.0))
                .unwrap_or_default();
            match verdict {
                AiVerdictKind::Duplicate => {
                    let p2 = pref_prob
                        .map(|p| format!(", preferenza {preferred} {:.0}%", p * 100.0))
                        .unwrap_or_default();
                    format!("Decision model: duplicato visivo{pct} — tieni {preferred}{p2}.")
                }
                AiVerdictKind::BurstKeepBest => {
                    let p2 = pref_prob
                        .map(|p| format!(" ({:.0}%)", p * 100.0))
                        .unwrap_or_default();
                    format!("Decision model: scatto a raffica{pct} — migliore {preferred}{p2}.")
                }
                AiVerdictKind::Different => {
                    format!("Decision model: immagini diverse{pct} — mantieni entrambi.")
                }
            }
        });

    Ok((verdict, preferred, reason, verdict_prob))
}

async fn post_stage3_request(
    client: &reqwest::Client,
    cfg: &AppConfig,
    payload: &Value,
) -> Result<(u16, String), String> {
    let mut req = client
        .post(cfg.api_url.trim())
        .header("Content-Type", "application/json")
        .json(payload);

    if !cfg.api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", cfg.api_key.trim()));
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Errore richiesta AI: {e}"))?;

    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    Ok((status, body))
}

async fn arbitrate_pair_with_ai(
    client: &reqwest::Client,
    cfg: &AppConfig,
    file_a: &ScannedFile,
    file_b: &ScannedFile,
    cand: &AmbiguousPairCandidate,
) -> Result<(AiVerdictKind, String, String, Option<f64>), String> {
    let path_a = file_a.path.clone();
    let path_b = file_b.path.clone();
    let max_dim = cfg.max_size.clamp(128, 768);
    let quality = cfg.jpeg_quality;

    let (data_a, data_b) = tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
        let img_a = open_image_any(&path_a)?;
        let (_, da) = encode_jpeg_data_url(&img_a, max_dim, quality)?;
        let img_b = open_image_any(&path_b)?;
        let (_, db) = encode_jpeg_data_url(&img_b, max_dim, quality)?;
        Ok((da, db))
    })
    .await
    .map_err(|e| format!("Errore thread preparazione immagini AI: {e}"))??;

    let payload = build_stage3_payload(
        cfg,
        file_a,
        file_b,
        cand,
        vec![data_a, data_b],
        false,
    );

    let (status, body) = post_stage3_request(client, cfg, &payload).await?;

    // If endpoint rejects multi-image payloads with 400/422, fallback once to a side-by-side composite
    let final_body = if status == 400 || status == 422 {
        let pa = file_a.path.clone();
        let pb = file_b.path.clone();
        let composite = tokio::task::spawn_blocking(move || encode_side_by_side_composite(&pa, &pb, quality))
            .await
            .map_err(|e| format!("Errore thread composizione A|B: {e}"))??;

        let retry_payload = build_stage3_payload(cfg, file_a, file_b, cand, vec![composite], true);
        let (retry_status, retry_body) = post_stage3_request(client, cfg, &retry_payload).await?;
        if !(200..=299).contains(&retry_status) {
            return Err(format!(
                "HTTP {retry_status}: {}",
                retry_body.chars().take(180).collect::<String>()
            ));
        }
        retry_body
    } else if !(200..=299).contains(&status) {
        return Err(format!(
            "HTTP {status}: {}",
            body.chars().take(180).collect::<String>()
        ));
    } else {
        body
    };

    let json_resp: Value = serde_json::from_str(&final_body)
        .map_err(|e| format!("Risposta JSON AI non valida: {e}"))?;
    parse_stage3_response(&json_resp, file_a, file_b)
}

async fn evaluate_photo_quality_ai(
    client: &reqwest::Client,
    cfg: &AppConfig,
    file: &ScannedFile,
    cache: &mut DedupCache,
) -> Option<f64> {
    let cache_key = format!("{}::{}", file.fingerprint(), cfg.model.trim());
    if let Some(&cached_score) = cache.quality_scores.get(&cache_key) {
        return Some(cached_score);
    }

    let path = file.path.clone();
    let max_dim = cfg.max_size.clamp(128, 768);
    let quality = cfg.jpeg_quality;
    let data_url = tokio::task::spawn_blocking(move || -> Result<String, String> {
        let img = open_image_any(&path)?;
        let (_, url) = encode_jpeg_data_url(&img, max_dim, quality)?;
        Ok(url)
    })
    .await
    .ok()?
    .ok()?;

    let payload = json!({
        "model": cfg.model.trim(),
        "state": format!(
            "Valuta la qualità fotografica complessiva di questa immagine (nitidezza, assenza di mosso, esposizione, inquadratura, dettaglio). File: {}, risoluzione: {}.",
            file.filename,
            format_resolution(file)
        ),
        "images": [data_url],
        "questions": {
            "photo_quality": {
                "type": "choice",
                "instructions": "Come valuti la qualità visiva ed estetica di questa fotografia rispetto a una raffica di scatti simili?",
                "criteria": {
                    "excellent": "Foto nitida, ben esposta, ben inquadrata e senza difetti evidenti.",
                    "good": "Foto discreta o accettabile, con lievi imperfezioni di luce, mosso o inquadratura.",
                    "poor": "Foto sfocata, mossa, molto sovraesposta/sottoesposta, tagliata male o degradata."
                }
            }
        }
    });

    let (status, body) = post_stage3_request(client, cfg, &payload).await.ok()?;
    if !(200..=299).contains(&status) {
        return None;
    }
    let val: Value = serde_json::from_str(&body).ok()?;
    let pq = val.get("answers").and_then(|a| a.get("photo_quality"))?;
    let probs = pq.get("probabilities").and_then(|p| p.as_object());

    let score = if let Some(prob_map) = probs {
        let p_exc = prob_map.get("excellent").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let p_good = prob_map.get("good").and_then(|v| v.as_f64()).unwrap_or(0.0);
        (p_exc + 0.5 * p_good).clamp(0.0, 1.0)
    } else {
        match pq.get("choice").and_then(|c| c.as_str()).map(str::trim) {
            Some("excellent") => 0.90,
            Some("good") => 0.55,
            Some("poor") => 0.15,
            _ => return None,
        }
    };

    cache.quality_scores.insert(cache_key, score);
    Some(score)
}

fn emit_stage<F>(cb: &mut F, stage: u8, title: &str, detail: &str, current: usize, total: usize)
where
    F: FnMut(DedupEvent),
{
    cb(DedupEvent::Stage {
        stage,
        title: title.to_string(),
        detail: detail.to_string(),
        current,
        total,
    });
}

fn run_stage1_exact(
    files: &mut [ScannedFile],
    cache: &mut DedupCache,
    stats: &mut StageStats,
    errors: &mut Vec<String>,
) -> (Vec<ExactDuplicateGroup>, HashSet<usize>) {
    let t0 = Instant::now();

    let mut by_size: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (idx, f) in files.iter().enumerate() {
        by_size.entry(f.size_bytes).or_default().push(idx);
    }

    let mut need_hash_indices = Vec::new();
    for indices in by_size.values() {
        if indices.len() < 2 {
            continue;
        }
        stats.stage1_size_groups += 1;
        for &idx in indices {
            if files[idx].blake3.is_some() {
                stats.stage1_cache_hits += 1;
            } else {
                need_hash_indices.push(idx);
            }
        }
    }

    let hash_tasks: Vec<(usize, PathBuf)> = need_hash_indices
        .iter()
        .map(|&idx| (idx, files[idx].path.clone()))
        .collect();

    let computed_hashes: Vec<(usize, Result<String, String>)> = hash_tasks
        .into_par_iter()
        .map(|(idx, path)| (idx, compute_blake3(&path)))
        .collect();

    for (idx, res) in computed_hashes {
        match res {
            Ok(hex) => {
                stats.stage1_hashed_files += 1;
                files[idx].blake3 = Some(hex.clone());
                let key = normalize_path_key(&files[idx].path_str);
                let entry = cache.files.entry(key).or_default();
                entry.size_bytes = files[idx].size_bytes;
                entry.mtime_secs = files[idx].mtime_secs;
                entry.mtime_nanos = files[idx].mtime_nanos;
                entry.blake3 = Some(hex);
            }
            Err(e) => errors.push(e),
        }
    }

    let mut by_hash: HashMap<(u64, String), Vec<usize>> = HashMap::new();
    for (idx, f) in files.iter().enumerate() {
        if let Some(hash) = &f.blake3 {
            by_hash.entry((f.size_bytes, hash.clone())).or_default().push(idx);
        }
    }

    let mut exact_groups = Vec::new();
    let mut suppressed_indices = HashSet::new();

    for ((size_bytes, blake3_hex), mut indices) in by_hash {
        if indices.len() < 2 {
            continue;
        }
        indices.sort_by(|&ia, &ib| {
            let a = &files[ia];
            let b = &files[ib];
            (a.mtime_secs, a.mtime_nanos, a.path_str.len(), a.path_str.to_lowercase()).cmp(&(
                b.mtime_secs,
                b.mtime_nanos,
                b.path_str.len(),
                b.path_str.to_lowercase(),
            ))
        });

        let canonical_idx = indices[0];
        let mut duplicates = Vec::new();
        for &dup_idx in &indices[1..] {
            suppressed_indices.insert(dup_idx);
            duplicates.push(files[dup_idx].to_meta());
        }
        stats.stage1_exact_duplicates += duplicates.len();
        exact_groups.push(ExactDuplicateGroup {
            blake3: blake3_hex,
            size_bytes,
            canonical: files[canonical_idx].to_meta(),
            duplicates,
        });
    }

    exact_groups.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.canonical.filename.to_lowercase().cmp(&b.canonical.filename.to_lowercase()))
    });
    stats.stage1_exact_groups = exact_groups.len();
    stats.stage1_ms = t0.elapsed().as_millis() as u64;

    (exact_groups, suppressed_indices)
}

struct PerceptualMetrics {
    dhash: u64,
    phash: u64,
    center_dhash: u64,
    color_hist: [u16; 27],
    exif_timestamp: Option<i64>,
    sharpness: f64,
    width: u32,
    height: u32,
}

fn compute_missing_perceptual_metrics(
    files: &mut [ScannedFile],
    candidate_indices: &[usize],
    cache: &mut DedupCache,
    stats: &mut StageStats,
    errors: &mut Vec<String>,
) {
    let mut tasks = Vec::new();
    let mut exif_only_tasks = Vec::new();
    for &idx in candidate_indices {
        let need_img = files[idx].dhash.is_none()
            || files[idx].phash.is_none()
            || files[idx].center_dhash.is_none()
            || files[idx].color_hist.is_none()
            || files[idx].sharpness.is_none();
        let need_exif = !files[idx].exif_checked;
        if !need_img && !need_exif {
            stats.stage2_cache_hits += 1;
        } else if need_img {
            tasks.push((idx, files[idx].path.clone(), need_exif, files[idx].exif_timestamp));
        } else {
            exif_only_tasks.push((idx, files[idx].path.clone()));
        }
    }

    if !exif_only_tasks.is_empty() {
        let exif_results: Vec<(usize, Option<i64>)> = exif_only_tasks
            .into_par_iter()
            .map(|(idx, path)| (idx, read_exif_capture_timestamp(&path)))
            .collect();
        for (idx, ts) in exif_results {
            files[idx].exif_timestamp = ts;
            files[idx].exif_checked = true;
            let key = normalize_path_key(&files[idx].path_str);
            let entry = cache.files.entry(key).or_default();
            entry.exif_timestamp = ts;
            entry.exif_checked = true;
            stats.stage2_cache_hits += 1;
        }
    }

    let results = tasks
        .into_par_iter()
        .map(|(idx, path, need_exif, cached_exif)| {
            let res = open_image_any(&path).map(|img| {
                let (width, height) = img.dimensions();
                let exif_timestamp = if need_exif {
                    read_exif_capture_timestamp(&path)
                } else {
                    cached_exif
                };
                PerceptualMetrics {
                    dhash: compute_dhash_64(&img),
                    phash: compute_phash_64(&img),
                    center_dhash: compute_center_dhash_64(&img),
                    color_hist: compute_color_hist(&img),
                    exif_timestamp,
                    sharpness: compute_image_quality_score(&img),
                    width,
                    height,
                }
            });
            (idx, res)
        })
        .collect::<Vec<_>>();

    for (idx, res) in results {
        match res {
            Ok(m) => {
                stats.stage2_dhash_computed += 1;
                files[idx].dhash = Some(m.dhash);
                files[idx].phash = Some(m.phash);
                files[idx].center_dhash = Some(m.center_dhash);
                files[idx].color_hist = Some(m.color_hist);
                files[idx].exif_timestamp = m.exif_timestamp;
                files[idx].exif_checked = true;
                files[idx].sharpness = Some(m.sharpness);
                files[idx].width = Some(m.width);
                files[idx].height = Some(m.height);

                let key = normalize_path_key(&files[idx].path_str);
                let entry = cache.files.entry(key).or_default();
                entry.size_bytes = files[idx].size_bytes;
                entry.mtime_secs = files[idx].mtime_secs;
                entry.mtime_nanos = files[idx].mtime_nanos;
                entry.dhash = Some(m.dhash);
                entry.phash = Some(m.phash);
                entry.center_dhash = Some(m.center_dhash);
                entry.color_hist = Some(m.color_hist);
                entry.exif_timestamp = m.exif_timestamp;
                entry.exif_checked = true;
                entry.sharpness = Some(m.sharpness);
                entry.width = Some(m.width);
                entry.height = Some(m.height);
            }
            Err(e) => {
                stats.stage2_decode_errors += 1;
                errors.push(format!("Perceptual hash {}: {e}", files[idx].filename));
            }
        }
    }
}

struct NearestMatch {
    other_idx: usize,
    eff_dist: u8,
    dhash_dist: u8,
    phash_dist: u8,
    crop_dist: u8,
    color_dist: f64,
    proximity: PairProximity,
}

struct NonMatchingPair {
    idx_a: usize,
    idx_b: usize,
    eff_dist: u8,
    dhash_dist: u8,
    phash_dist: u8,
    crop_dist: u8,
    color_dist: f64,
    proximity: PairProximity,
    color_rejected: bool,
}

struct Stage2Output {
    visual_pairs: Vec<SimilarPairResult>,
    visual_edges: Vec<(usize, usize)>,
    ambiguous_pairs: Vec<AmbiguousPairCandidate>,
    nearest_by_index: HashMap<usize, NearestMatch>,
    closest_non_matching: Vec<NonMatchingPair>,
}

struct DedupLogContext<'a> {
    cfg: &'a AppConfig,
    req: &'a DedupRequest,
    files: &'a [ScannedFile],
    report: &'a DedupReport,
    all_evaluated_pairs: &'a [SimilarPairResult],
    nearest_by_index: &'a HashMap<usize, NearestMatch>,
    closest_non_matching: &'a [NonMatchingPair],
    thresholds: &'a Stage2Thresholds,
}

fn format_pair_decision_for_file(pair: &SimilarPairResult, is_a: bool) -> String {
    let other_name = if is_a {
        &pair.file_b.filename
    } else {
        &pair.file_a.filename
    };
    let my_side = if is_a { "A" } else { "B" };
    let dist = pair.hamming_distance;
    let src_tag = if pair.from_cache { "cache" } else { "live" };
    let pct_tag = pair
        .confidence
        .map(|c| format!("{:.0}%", c * 100.0))
        .unwrap_or_else(|| "n/d".to_string());

    match pair.kind.as_str() {
        "visual_duplicate" => {
            if pair.preferred_file == my_side {
                format!(
                    "visivo vs {other_name} (dist {dist}/64) -> PROGRAMMA: duplicato ad alta confidenza"
                )
            } else {
                format!(
                    "duplicato visivo di {other_name} (dist {dist}/64) -> PROGRAMMA: copia di {other_name}"
                )
            }
        }
        "ai_duplicate" | "ai_burst_keep_best" => {
            let verdict_lbl = if pair.kind == "ai_duplicate" {
                "duplicate"
            } else {
                "burst_keep_best"
            };
            format!(
                "con {other_name} (dist {dist}/64) -> MODELLO: {verdict_lbl} ({pct_tag}, {src_tag})"
            )
        }
        "ai_different" => {
            format!(
                "diversa da {other_name} (dist {dist}/64) -> MODELLO: different ({pct_tag}, {src_tag}), mantieni entrambe"
            )
        }
        "ai_error_fallback" => {
            format!(
                "ambigua con {other_name} (dist {dist}/64) -> ERRORE MODELLO (fallback sicuro: mantieni entrambe) — {}",
                pair.reason
            )
        }
        "ambiguous_pending" => {
            format!(
                "ambigua con {other_name} (dist {dist}/64) -> AI non eseguita (mantieni entrambe)"
            )
        }
        other => format!("{other} con {other_name} (dist {dist}/64) -> {}", pair.reason),
    }
}

fn write_dedup_log_file(log_path: &Path, ctx: &DedupLogContext<'_>) -> Result<(), String> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Impossibile creare cartella log duplicati: {e}"))?;
    }

    let s = &ctx.report.stats;
    let mut out = String::with_capacity(4096);
    let now = Local::now().format("%Y-%m-%d %H:%M:%S");

    let _ = writeln!(out, "=== MINERVAAIA DEDUP LOG (v3) ===");
    let _ = writeln!(out, "Data/Ora: {}", now);
    let _ = writeln!(out, "Cartella analizzata: {}", ctx.report.target_dir);
    let _ = writeln!(out, "Includi sottocartelle: {}", ctx.req.include_subfolders);
    let _ = writeln!(
        out,
        "Arbitro Decision Model (Stadio 3): {} | Modello: {} | URL: {}",
        ctx.req.use_ai_arbiter,
        ctx.cfg.model.trim(),
        ctx.cfg.api_url.trim()
    );
    let _ = writeln!(
        out,
        "Soglie Stadio 2 (64 bit + crop70% + colore): visivo <= {} | vicine <= {} (col <= {:.2}) | no-meta <= {} (crop <= {}, col <= {:.2}) | lontane <= {} (crop <= {}, col <= {:.2})",
        ctx.thresholds.visual_threshold,
        ctx.thresholds.close_max,
        COLOR_CLOSE_MAX,
        ctx.thresholds.nometa_max,
        DEFAULT_CROP_NOMETA_MAX.min(ctx.thresholds.nometa_max),
        COLOR_NOMETA_MAX,
        ctx.thresholds.distant_max,
        DEFAULT_CROP_DISTANT_MAX.min(ctx.thresholds.distant_max),
        COLOR_DISTANT_MAX
    );
    let _ = writeln!(
        out,
        "Totale file scansionati: {} | Cluster visivi trovati: {} | Interrotto: {}",
        ctx.report.total_scanned,
        ctx.report.clusters.len(),
        ctx.report.cancelled
    );
    let _ = writeln!(
        out,
        "Stadio 1 (BLAKE3): {} ms | gruppi stessa size={} | hash calcolati={} (cache={}) | gruppi identici={} (duplicati={})",
        s.stage1_ms,
        s.stage1_size_groups,
        s.stage1_hashed_files,
        s.stage1_cache_hits,
        s.stage1_exact_groups,
        s.stage1_exact_duplicates
    );
    let _ = writeln!(
        out,
        "Stadio 2 (dHash+pHash+Crop+Colore): {} ms | candidati={} | calcolati={} (cache={}) | err_decodifica={} | visivi={} | ambigui={} (vicine={}, lontane={}) | colore_scartate={}",
        s.stage2_ms,
        s.stage2_candidates,
        s.stage2_dhash_computed,
        s.stage2_cache_hits,
        s.stage2_decode_errors,
        s.stage2_visual_pairs,
        s.stage2_ambiguous_pairs,
        s.stage2_close_pairs,
        s.stage2_distant_pairs,
        s.stage2_color_rejected
    );
    let _ = writeln!(
        out,
        "Stadio 3 (AI):     {} ms | chiamate_live={} (cache={}) | saltate_transitivita={} | duplicate={} | burst={} | different={} | errori={}",
        s.stage3_ms,
        s.stage3_ai_evaluated,
        s.stage3_cache_hits,
        s.stage3_transitive_skipped,
        s.stage3_duplicates,
        s.stage3_bursts,
        s.stage3_different,
        s.stage3_errors
    );
    let _ = writeln!(out, "Tempo totale: {} ms", s.total_ms);

    let mut per_file_notes: HashMap<String, Vec<String>> = HashMap::new();
    for grp in &ctx.report.exact_groups {
        let dup_names: Vec<&str> = grp.duplicates.iter().map(|d| d.filename.as_str()).collect();
        per_file_notes
            .entry(normalize_path_key(&grp.canonical.path))
            .or_default()
            .push(format!(
                "CANONICO (mantenuto; duplicati esatti BLAKE3: {})",
                dup_names.join(", ")
            ));
        for d in &grp.duplicates {
            per_file_notes
                .entry(normalize_path_key(&d.path))
                .or_default()
                .push(format!(
                    "duplicato esatto (BLAKE3) di {} -> PROGRAMMA: sposta {}, mantieni {}",
                    grp.canonical.filename, d.filename, grp.canonical.filename
                ));
        }
    }

    for (cluster_idx, cl) in ctx.report.clusters.iter().enumerate() {
        let cluster_num = cluster_idx + 1;
        let dup_names: Vec<&str> = cl.duplicates.iter().map(|d| d.filename.as_str()).collect();
        let best_score = cl
            .members
            .first()
            .map(|m| format!("{:.0}%", m.total_score * 100.0))
            .unwrap_or_else(|| "n/d".to_string());
        per_file_notes
            .entry(normalize_path_key(&cl.best.path))
            .or_default()
            .push(format!(
                "MIGLIORE DEL CLUSTER #{cluster_num} (score {best_score}; MANTENUTA; sposta {} duplicati: {})",
                cl.duplicates.len(),
                dup_names.join(", ")
            ));

        for m in cl.members.iter().skip(1) {
            let ai_txt = m
                .ai_score
                .map(|v| format!("AI {:.0}%", v * 100.0))
                .unwrap_or_else(|| "AI n/d".to_string());
            per_file_notes
                .entry(normalize_path_key(&m.file.path))
                .or_default()
                .push(format!(
                    "duplicato nel CLUSTER #{cluster_num} di {} (score {:.0}%, {ai_txt}, obj {:.0}%) -> sposta {}, mantieni {}",
                    cl.best.filename,
                    m.total_score * 100.0,
                    m.objective_score * 100.0,
                    m.file.filename,
                    cl.best.filename
                ));
        }
    }

    for pair in &ctx.report.similar_pairs {
        per_file_notes
            .entry(normalize_path_key(&pair.file_a.path))
            .or_default()
            .push(format_pair_decision_for_file(pair, true));
        per_file_notes
            .entry(normalize_path_key(&pair.file_b.path))
            .or_default()
            .push(format_pair_decision_for_file(pair, false));
    }

    if !ctx.report.clusters.is_empty() {
        let _ = writeln!(
            out,
            "\n--- CLUSTER DUPLICATI VISIVI / RAFFICA ({} cluster) ---",
            ctx.report.clusters.len()
        );
        for (idx, cl) in ctx.report.clusters.iter().enumerate() {
            let _ = writeln!(
                out,
                "Cluster #{} ({} foto) | {}",
                idx + 1,
                cl.members.len(),
                cl.reason
            );
            for m in &cl.members {
                let role = if m.is_best { "MIGLIORE (MANTENUTA)" } else { "DUPLICATO -> _duplicates" };
                let res_tag = m
                    .file
                    .width
                    .zip(m.file.height)
                    .map(|(w, h)| format!("{w}x{h}"))
                    .unwrap_or_else(|| "n/d".to_string());
                let ai_tag = m
                    .ai_score
                    .map(|v| format!("{:.0}%", v * 100.0))
                    .unwrap_or_else(|| "n/d".to_string());
                let sharp_tag = m
                    .file
                    .quality_score
                    .map(|v| format!("{v:.1}"))
                    .unwrap_or_else(|| "n/d".to_string());
                let _ = writeln!(
                    out,
                    "  - [{}] {} | totale={:.0}% (AI={}, obj={:.0}%, nitidezza={}) | {} · {}",
                    role,
                    m.file.filename,
                    m.total_score * 100.0,
                    ai_tag,
                    m.objective_score * 100.0,
                    sharp_tag,
                    res_tag,
                    format_size_kb(m.file.size_bytes)
                );
            }
        }
    }

    let mut sorted_indices: Vec<usize> = (0..ctx.files.len()).collect();
    sorted_indices.sort_by_key(|&i| ctx.files[i].filename.to_lowercase());

    let _ = writeln!(
        out,
        "\n--- DECISIONE PER OGNI IMMAGINE ({} file) ---",
        ctx.files.len()
    );
    for idx in sorted_indices {
        let f = &ctx.files[idx];
        let key = normalize_path_key(&f.path_str);
        let res_tag = format_resolution(f);
        let size_tag = format_size_kb(f.size_bytes);
        let dhash_tag = f
            .dhash
            .map(|h| format!("{h:016x}"))
            .unwrap_or_else(|| "n/d".to_string());
        let phash_tag = f
            .phash
            .map(|h| format!("{h:016x}"))
            .unwrap_or_else(|| "n/d".to_string());
        let crop_tag = f
            .center_dhash
            .map(|h| format!("{h:016x}"))
            .unwrap_or_else(|| "n/d".to_string());
        let exif_tag = f
            .exif_timestamp
            .map(|ts| ts.to_string())
            .unwrap_or_else(|| "n/d".to_string());

        if let Some(notes) = per_file_notes.get(&key) {
            let _ = writeln!(
                out,
                "{}: {}  [{} · {} · dHash={} · pHash={} · crop={} · exif={}]",
                f.filename,
                notes.join(" | "),
                res_tag,
                size_tag,
                dhash_tag,
                phash_tag,
                crop_tag,
                exif_tag
            );
        } else if f.dhash.is_none() {
            let _ = writeln!(
                out,
                "{}: ERRORE decodifica (hash percettivo non calcolato)  [{}]",
                f.filename, size_tag
            );
        } else {
            let nearest_note = match ctx.nearest_by_index.get(&idx) {
                Some(nm) => format!(
                    "immagine più vicina: {} a distanza min={}/64 (dHash={}/64, pHash={}/64, crop={}/64, col={:.2}, prox={})",
                    ctx.files[nm.other_idx].filename,
                    nm.eff_dist,
                    nm.dhash_dist,
                    nm.phash_dist,
                    nm.crop_dist,
                    nm.color_dist,
                    nm.proximity.label()
                ),
                None => "nessun altro file confrontabile".to_string(),
            };
            let _ = writeln!(
                out,
                "{}: UNICA (nessun duplicato; {})  [{} · {} · dHash={} · pHash={} · crop={} · exif={}]",
                f.filename, nearest_note, res_tag, size_tag, dhash_tag, phash_tag, crop_tag, exif_tag
            );
        }
    }

    if !ctx.all_evaluated_pairs.is_empty() {
        let _ = writeln!(
            out,
            "\n--- DETTAGLIO COPPIE VALUTATE ({}) ---",
            ctx.all_evaluated_pairs.len()
        );
        for pair in ctx.all_evaluated_pairs {
            let ra = pair
                .file_a
                .width
                .zip(pair.file_a.height)
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| "n/d".to_string());
            let rb = pair
                .file_b
                .width
                .zip(pair.file_b.height)
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|| "n/d".to_string());
            let _ = writeln!(
                out,
                "[{}] {} ({}, {}) <-> {} ({}, {}) | min_dist={}/64 | cache={} | {}",
                pair.kind,
                pair.file_a.filename,
                ra,
                format_size_kb(pair.file_a.size_bytes),
                pair.file_b.filename,
                rb,
                format_size_kb(pair.file_b.size_bytes),
                pair.hamming_distance,
                pair.from_cache,
                pair.reason
            );
        }
    }

    if !ctx.closest_non_matching.is_empty() {
        let _ = writeln!(
            out,
            "\n--- COPPIE PIÙ VICINE OLTRE SOGLIA (vicine>{} / lontane>{}, max {}) ---",
            ctx.thresholds.close_max,
            ctx.thresholds.distant_max,
            ctx.closest_non_matching.len()
        );
        for nm in ctx.closest_non_matching {
            let rej_tag = if nm.color_rejected { " [colore_scartata]" } else { "" };
            let _ = writeln!(
                out,
                "{} <-> {} | min={}/64 (dHash={}/64, pHash={}/64, crop={}/64) | col={:.2} | prox={}{}",
                ctx.files[nm.idx_a].filename,
                ctx.files[nm.idx_b].filename,
                nm.eff_dist,
                nm.dhash_dist,
                nm.phash_dist,
                nm.crop_dist,
                nm.color_dist,
                nm.proximity.label(),
                rej_tag
            );
        }
    }

    if !ctx.report.errors.is_empty() {
        let _ = writeln!(out, "\n--- ERRORI ({}) ---", ctx.report.errors.len());
        for err in &ctx.report.errors {
            let _ = writeln!(out, "- {err}");
        }
    }

    fs::write(log_path, out).map_err(|e| format!("Errore scrittura file log duplicati: {e}"))
}

struct AdmittedStage2Pair {
    idx_a: usize,
    idx_b: usize,
    metrics: PairEvalMetrics,
}

struct RowMatchSummary {
    idx_a: usize,
    best: Option<NearestMatch>,
    matched: Vec<AdmittedStage2Pair>,
    non_matching: Vec<NonMatchingPair>,
    close_count: usize,
    distant_count: usize,
    color_rejected_count: usize,
}

fn execute_stage2(
    files: &mut [ScannedFile],
    suppressed_indices: &HashSet<usize>,
    cache: &mut DedupCache,
    thr: &Stage2Thresholds,
    stats: &mut StageStats,
    errors: &mut Vec<String>,
) -> Stage2Output {
    let t0 = Instant::now();

    let candidate_indices: Vec<usize> = (0..files.len())
        .filter(|idx| !suppressed_indices.contains(idx))
        .collect();
    stats.stage2_candidates = candidate_indices.len();

    compute_missing_perceptual_metrics(files, &candidate_indices, cache, stats, errors);

    let hashed_indices: Vec<usize> = candidate_indices
        .into_iter()
        .filter(|&idx| files[idx].dhash.is_some() || files[idx].phash.is_some())
        .collect();

    let (mtime_reliable, crowd_map) = compute_mtime_reliability(files, &hashed_indices);

    let per_row: Vec<RowMatchSummary> = (0..hashed_indices.len())
        .into_par_iter()
        .map(|pos_a| {
            let idx_a = hashed_indices[pos_a];
            let crowd_a = crowd_map.get(&idx_a).copied().unwrap_or(0);
            let mut best: Option<NearestMatch> = None;
            let mut matched = Vec::new();
            let mut non_matching = Vec::new();
            let mut close_count = 0usize;
            let mut distant_count = 0usize;
            let mut color_rejected_count = 0usize;

            for (pos_b, &idx_b) in hashed_indices.iter().enumerate() {
                if pos_b == pos_a {
                    continue;
                }
                let crowd_b = crowd_map.get(&idx_b).copied().unwrap_or(0);
                let proximity = classify_pair_proximity(
                    &files[idx_a],
                    &files[idx_b],
                    mtime_reliable,
                    crowd_a,
                    crowd_b,
                );
                let m = evaluate_stage2_pair(&files[idx_a], &files[idx_b], proximity, thr);

                if best.as_ref().is_none_or(|cur| m.eff_dist < cur.eff_dist) {
                    best = Some(NearestMatch {
                        other_idx: idx_b,
                        eff_dist: m.eff_dist,
                        dhash_dist: m.dhash_dist,
                        phash_dist: m.phash_dist,
                        crop_dist: m.crop_dist,
                        color_dist: m.color_dist,
                        proximity: m.proximity,
                    });
                }
                if pos_b > pos_a {
                    if m.color_rejected {
                        color_rejected_count += 1;
                    }
                    if m.admitted {
                        if m.proximity.is_close() {
                            close_count += 1;
                        } else {
                            distant_count += 1;
                        }
                        matched.push(AdmittedStage2Pair {
                            idx_a,
                            idx_b,
                            metrics: m,
                        });
                    } else {
                        non_matching.push(NonMatchingPair {
                            idx_a,
                            idx_b,
                            eff_dist: m.eff_dist,
                            dhash_dist: m.dhash_dist,
                            phash_dist: m.phash_dist,
                            crop_dist: m.crop_dist,
                            color_dist: m.color_dist,
                            proximity: m.proximity,
                            color_rejected: m.color_rejected,
                        });
                    }
                }
            }
            RowMatchSummary {
                idx_a,
                best,
                matched,
                non_matching,
                close_count,
                distant_count,
                color_rejected_count,
            }
        })
        .collect();

    let mut nearest_by_index = HashMap::new();
    let mut matched = Vec::new();
    let mut non_matching = Vec::new();

    for row in per_row {
        if let Some(b) = row.best {
            nearest_by_index.insert(row.idx_a, b);
        }
        stats.stage2_close_pairs += row.close_count;
        stats.stage2_distant_pairs += row.distant_count;
        stats.stage2_color_rejected += row.color_rejected_count;
        matched.extend(row.matched);
        non_matching.extend(row.non_matching);
    }

    non_matching.sort_by(|a, b| {
        a.eff_dist
            .cmp(&b.eff_dist)
            .then_with(|| a.idx_a.cmp(&b.idx_a))
            .then_with(|| a.idx_b.cmp(&b.idx_b))
    });
    non_matching.truncate(20);

    let mut visual_pairs = Vec::new();
    let mut visual_edges = Vec::new();
    let mut ambiguous_pairs = Vec::new();

    for item in matched {
        let idx_a = item.idx_a;
        let idx_b = item.idx_b;
        let m = item.metrics;
        if m.full_dist <= thr.visual_threshold
            && m.dhash_dist.max(m.phash_dist) <= 20
            && m.color_dist <= COLOR_VISUAL_MAX
        {
            let preferred = pick_preferred_ab(&files[idx_a], &files[idx_b]).to_string();
            visual_edges.push((idx_a, idx_b));
            visual_pairs.push(SimilarPairResult {
                id: format!("vis_{idx_a}_{idx_b}"),
                kind: "visual_duplicate".to_string(),
                hamming_distance: m.full_dist,
                file_a: files[idx_a].to_meta(),
                file_b: files[idx_b].to_meta(),
                verdict: Some(AiVerdictKind::Duplicate),
                preferred_file: preferred.clone(),
                reason: format!(
                    "Duplicato visivo ad alta confidenza (min={}/64 ≤ {}; dHash={}, pHash={}, colore={:.2}).",
                    m.full_dist, thr.visual_threshold, m.dhash_dist, m.phash_dist, m.color_dist
                ),
                confidence: Some(1.0 - (f64::from(m.full_dist) / 64.0)),
                from_cache: false,
            });
        } else {
            ambiguous_pairs.push(AmbiguousPairCandidate {
                idx_a,
                idx_b,
                distance: m.eff_dist,
                dhash_dist: m.dhash_dist,
                phash_dist: m.phash_dist,
                crop_dist: m.crop_dist,
                color_dist: m.color_dist,
                proximity: m.proximity,
            });
        }
    }

    ambiguous_pairs.sort_by(|a, b| {
        a.distance
            .cmp(&b.distance)
            .then_with(|| a.idx_a.cmp(&b.idx_a))
            .then_with(|| a.idx_b.cmp(&b.idx_b))
    });

    stats.stage2_visual_pairs = visual_pairs.len();
    stats.stage2_ambiguous_pairs = ambiguous_pairs.len();
    stats.stage2_ms = t0.elapsed().as_millis() as u64;

    Stage2Output {
        visual_pairs,
        visual_edges,
        ambiguous_pairs,
        nearest_by_index,
        closest_non_matching: non_matching,
    }
}

struct ClusterScoreCtx<'a> {
    cfg: &'a AppConfig,
    req: &'a DedupRequest,
    files: &'a [ScannedFile],
    client: Option<&'a reqwest::Client>,
    cancel: &'a Arc<AtomicBool>,
}

async fn build_clusters_and_score_best<F>(
    ctx: &ClusterScoreCtx<'_>,
    uf: &mut DisjointSet,
    cache: &mut DedupCache,
    on_event: &mut F,
) -> Vec<DuplicateCluster>
where
    F: FnMut(DedupEvent),
{
    let cfg = ctx.cfg;
    let req = ctx.req;
    let files = ctx.files;
    let client = ctx.client;
    let cancel = ctx.cancel;

    let mut components: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for idx in 0..files.len() {
        let root = uf.find(idx);
        components.entry(root).or_default().push(idx);
    }

    let multi_components: Vec<Vec<usize>> = components
        .into_values()
        .filter(|m| m.len() >= 2)
        .collect();
    if multi_components.is_empty() {
        return Vec::new();
    }

    let total_members_to_score: usize = if req.use_ai_arbiter {
        multi_components.iter().map(|c| c.len()).sum()
    } else {
        0
    };
    let mut scored_so_far = 0usize;
    let mut clusters = Vec::new();

    for (cluster_pos, member_indices) in multi_components.into_iter().enumerate() {
        let mut min_sh = f64::INFINITY;
        let mut max_sh = f64::NEG_INFINITY;
        let mut min_res = f64::INFINITY;
        let mut max_res = f64::NEG_INFINITY;
        let mut min_sz = f64::INFINITY;
        let mut max_sz = f64::NEG_INFINITY;

        for &idx in &member_indices {
            let f = &files[idx];
            let sh = f.sharpness.unwrap_or(0.0);
            let px = (u64::from(f.width.unwrap_or(1)) * u64::from(f.height.unwrap_or(1))).max(1) as f64;
            let res_ln = px.ln();
            let sz_ln = (f.size_bytes.max(1) as f64).ln();

            min_sh = min_sh.min(sh);
            max_sh = max_sh.max(sh);
            min_res = min_res.min(res_ln);
            max_res = max_res.max(res_ln);
            min_sz = min_sz.min(sz_ln);
            max_sz = max_sz.max(sz_ln);
        }

        let mut scored_members = Vec::with_capacity(member_indices.len());
        for idx in member_indices {
            let f = &files[idx];
            let sh = f.sharpness.unwrap_or(0.0);
            let px = (u64::from(f.width.unwrap_or(1)) * u64::from(f.height.unwrap_or(1))).max(1) as f64;
            let res_ln = px.ln();
            let sz_ln = (f.size_bytes.max(1) as f64).ln();

            let norm_sh = if (max_sh - min_sh) > 1e-6 {
                ((sh - min_sh) / (max_sh - min_sh)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let norm_res = if (max_res - min_res) > 1e-6 {
                ((res_ln - min_res) / (max_res - min_res)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let norm_sz = if (max_sz - min_sz) > 1e-6 {
                ((sz_ln - min_sz) / (max_sz - min_sz)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let objective_score = (0.60 * norm_sh + 0.25 * norm_res + 0.15 * norm_sz).clamp(0.0, 1.0);

            let ai_score = if req.use_ai_arbiter && !cancel.load(Ordering::SeqCst) {
                if let Some(cli) = client {
                    scored_so_far += 1;
                    emit_stage(
                        on_event,
                        3,
                        "Stadio 3 (Qualità singola foto cluster)",
                        &format!(
                            "Valutazione foto {}/{}: {}",
                            scored_so_far, total_members_to_score, f.filename
                        ),
                        scored_so_far,
                        total_members_to_score.max(1),
                    );
                    evaluate_photo_quality_ai(cli, cfg, f, cache).await
                } else {
                    None
                }
            } else {
                None
            };

            let total_score = if let Some(ai) = ai_score {
                (0.60 * ai + 0.40 * objective_score).clamp(0.0, 1.0)
            } else {
                objective_score
            };

            scored_members.push((idx, total_score, ai_score, objective_score));
        }

        scored_members.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| b.3.total_cmp(&a.3))
                .then_with(|| {
                    let fa = &files[a.0];
                    let fb = &files[b.0];
                    let pa = u64::from(fa.width.unwrap_or(0)) * u64::from(fa.height.unwrap_or(0));
                    let pb = u64::from(fb.width.unwrap_or(0)) * u64::from(fb.height.unwrap_or(0));
                    pb.cmp(&pa)
                })
                .then_with(|| files[b.0].size_bytes.cmp(&files[a.0].size_bytes))
                .then_with(|| files[a.0].mtime_secs.cmp(&files[b.0].mtime_secs))
                .then_with(|| files[a.0].path_str.len().cmp(&files[b.0].path_str.len()))
        });

        let mut members_out = Vec::with_capacity(scored_members.len());
        let mut duplicates = Vec::with_capacity(scored_members.len().saturating_sub(1));
        for (pos, (idx, total_score, ai_score, objective_score)) in scored_members.into_iter().enumerate() {
            let meta = files[idx].to_meta();
            let is_best = pos == 0;
            if !is_best {
                duplicates.push(meta.clone());
            }
            members_out.push(ClusterMemberScore {
                file: meta,
                total_score,
                ai_score,
                objective_score,
                is_best,
            });
        }

        let best = members_out[0].file.clone();
        let best_ai_txt = members_out[0]
            .ai_score
            .map(|v| format!(" + AI qualità {:.0}%", v * 100.0))
            .unwrap_or_default();
        let reason = format!(
            "Cluster di {} foto simili: mantenuta '{}' (score {:.0}%: nitidezza/risoluzione {:.0}%{}), spostate {} copie.",
            members_out.len(),
            best.filename,
            members_out[0].total_score * 100.0,
            members_out[0].objective_score * 100.0,
            best_ai_txt,
            duplicates.len()
        );

        clusters.push(DuplicateCluster {
            id: format!("cluster_{}", cluster_pos + 1),
            best,
            duplicates,
            members: members_out,
            reason,
        });
    }

    clusters.sort_by(|a, b| {
        b.members
            .len()
            .cmp(&a.members.len())
            .then_with(|| a.best.filename.to_lowercase().cmp(&b.best.filename.to_lowercase()))
    });

    clusters
}

pub async fn execute_dedup_pipeline<F>(
    cfg: &AppConfig,
    req: &DedupRequest,
    history: &[RunHistoryEntry],
    cache_path: &Path,
    cancel: Arc<AtomicBool>,
    mut on_event: F,
) -> Result<DedupReport, String>
where
    F: FnMut(DedupEvent),
{
    let total_t0 = Instant::now();
    let raw_target = req.target_dir.trim();
    if raw_target.is_empty() {
        return Err("La cartella da analizzare non può essere vuota.".to_string());
    }
    let target_dir = PathBuf::from(raw_target);
    if !target_dir.exists() || !target_dir.is_dir() {
        return Err(format!("La cartella non esiste: {raw_target}"));
    }

    let duplicates_dir = target_dir.join(DUPLICATES_FOLDER_NAME);
    let visual_threshold = req.visual_threshold.unwrap_or(DEFAULT_VISUAL_THRESHOLD);
    let close_max = req
        .ambiguous_max
        .unwrap_or(DEFAULT_AMBIGUOUS_CLOSE_MAX)
        .max(visual_threshold);
    let distant_max = req
        .ambiguous_distant_max
        .unwrap_or(DEFAULT_AMBIGUOUS_DISTANT_MAX)
        .min(close_max);
    let thresholds = Stage2Thresholds {
        visual_threshold,
        close_max,
        nometa_max: DEFAULT_AMBIGUOUS_NOMETA_MAX.min(close_max),
        distant_max,
    };
    let max_ai_pairs = req.max_ai_pairs.unwrap_or(DEFAULT_MAX_AI_PAIRS).max(1);

    emit_stage(
        &mut on_event,
        1,
        "Scansione file & Stadio 1 (BLAKE3)",
        "Raccolta immagini e raggruppamento per dimensione...",
        0,
        0,
    );

    let valid_exts = normalized_extensions(cfg);
    let mut raw_paths = Vec::new();
    collect_valid_images_skipping_duplicates(&target_dir, req.include_subfolders, &valid_exts, &mut raw_paths);
    raw_paths.sort();

    let total_scanned = raw_paths.len();
    let mut cache = load_dedup_cache(cache_path);
    let (by_path, by_name) = build_history_category_maps(history);
    let dest_dir = PathBuf::from(cfg.dest_dir.trim());

    let mut files = Vec::with_capacity(total_scanned);
    let mut errors = Vec::new();

    for path in raw_paths {
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let size_bytes = meta.len();
        let (mtime_secs, mtime_nanos) = file_mtime(&meta);
        let path_str = path.to_string_lossy().to_string();
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let key = normalize_path_key(&path_str);
        let cached = cache.files.get(&key).filter(|entry| {
            entry.size_bytes == size_bytes
                && entry.mtime_secs == mtime_secs
                && entry.mtime_nanos == mtime_nanos
        });

        let seq_key = parse_filename_sequence(&filename);
        let category = infer_category_for_file(&path, &target_dir, &dest_dir, &by_path, &by_name);

        files.push(ScannedFile {
            path,
            path_str,
            filename,
            size_bytes,
            mtime_secs,
            mtime_nanos,
            width: cached.and_then(|c| c.width),
            height: cached.and_then(|c| c.height),
            blake3: cached.and_then(|c| c.blake3.clone()),
            dhash: cached.and_then(|c| c.dhash),
            phash: cached.and_then(|c| c.phash),
            center_dhash: cached.and_then(|c| c.center_dhash),
            color_hist: cached.and_then(|c| c.color_hist),
            exif_timestamp: cached.and_then(|c| c.exif_timestamp),
            exif_checked: cached.is_some_and(|c| c.exif_checked),
            seq_key,
            sharpness: cached.and_then(|c| c.sharpness),
            category,
        });
    }

    let mut stats = StageStats::default();

    // Stage 1: Exact byte-per-byte duplicates
    let (exact_groups, suppressed_indices) =
        run_stage1_exact(&mut files, &mut cache, &mut stats, &mut errors);

    emit_stage(
        &mut on_event,
        1,
        "Stadio 1 completato (Duplicati esatti)",
        &format!(
            "{} gruppi identici ({} file duplicati), {} hash calcolati ({} da cache).",
            stats.stage1_exact_groups,
            stats.stage1_exact_duplicates,
            stats.stage1_hashed_files,
            stats.stage1_cache_hits
        ),
        total_scanned,
        total_scanned,
    );

    let log_path = cache_path.with_file_name("dedup_last.log");

    if cancel.load(Ordering::SeqCst) {
        let _ = save_dedup_cache(cache_path, &mut cache);
        stats.total_ms = total_t0.elapsed().as_millis() as u64;
        let report = DedupReport {
            target_dir: target_dir.to_string_lossy().to_string(),
            duplicates_dir: duplicates_dir.to_string_lossy().to_string(),
            total_scanned,
            cancelled: true,
            exact_groups,
            clusters: Vec::new(),
            similar_pairs: Vec::new(),
            errors,
            stats,
        };
        let empty_nearest = HashMap::new();
        let _ = write_dedup_log_file(
            &log_path,
            &DedupLogContext {
                cfg,
                req,
                files: &files,
                report: &report,
                all_evaluated_pairs: &[],
                nearest_by_index: &empty_nearest,
                closest_non_matching: &[],
                thresholds: &thresholds,
            },
        );
        return Ok(report);
    }

    // Stage 2: Perceptual dHash + pHash + Center-Crop dHash + RGB Color Filter
    emit_stage(
        &mut on_event,
        2,
        "Stadio 2 (Hash + Crop + Colore)",
        &format!(
            "Calcolo hash percettivi, ritaglio centrale e firma colore su {} immagini candidate...",
            total_scanned.saturating_sub(suppressed_indices.len())
        ),
        0,
        total_scanned.saturating_sub(suppressed_indices.len()),
    );

    let stage2_out = execute_stage2(
        &mut files,
        &suppressed_indices,
        &mut cache,
        &thresholds,
        &mut stats,
        &mut errors,
    );
    let visual_pairs = stage2_out.visual_pairs;
    let visual_edges = stage2_out.visual_edges;
    let ambiguous_pairs = stage2_out.ambiguous_pairs;
    let nearest_by_index = stage2_out.nearest_by_index;
    let closest_non_matching = stage2_out.closest_non_matching;

    emit_stage(
        &mut on_event,
        2,
        "Stadio 2 completato (Hash + Crop + Colore)",
        &format!(
            "{} duplicati visivi (≤{} bit), {} ambigui (vicine≤{}, no-meta≤{}, lontane≤{}, scart.colore={}).",
            stats.stage2_visual_pairs,
            visual_threshold,
            stats.stage2_ambiguous_pairs,
            thresholds.close_max,
            thresholds.nometa_max,
            thresholds.distant_max,
            stats.stage2_color_rejected
        ),
        stats.stage2_candidates,
        stats.stage2_candidates,
    );

    let _ = save_dedup_cache(cache_path, &mut cache);

    // Stage 3: Transitive Union-Find + Decision Model Arbitration ONLY for AmbiguousPairs
    let stage3_t0 = Instant::now();
    let mut cancelled = cancel.load(Ordering::SeqCst);
    let mut uf = DisjointSet::new(files.len());
    for (idx_a, idx_b) in visual_edges {
        uf.union(idx_a, idx_b);
    }

    let mut all_evaluated_pairs = visual_pairs;
    let mut non_cluster_pairs = Vec::new();
    let mut ai_client: Option<reqwest::Client> = None;

    if !cancelled && !ambiguous_pairs.is_empty() {
        if !req.use_ai_arbiter {
            for (pair_idx, cand) in ambiguous_pairs.iter().enumerate() {
                let fa = &files[cand.idx_a];
                let fb = &files[cand.idx_b];
                let heuristic = pick_preferred_ab(fa, fb);
                let pair_res = SimilarPairResult {
                    id: format!("amb_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                    kind: "ambiguous_pending".to_string(),
                    hamming_distance: cand.distance,
                    file_a: fa.to_meta(),
                    file_b: fb.to_meta(),
                    verdict: None,
                    preferred_file: "NONE".to_string(),
                    reason: format!(
                        "Coppia ambigua (min {} bit: dHash={}, pHash={}, crop={}, col={:.2}, prox={}, arbitraggio AI disattivato; stima euristica: {heuristic}).",
                        cand.distance,
                        cand.dhash_dist,
                        cand.phash_dist,
                        cand.crop_dist,
                        cand.color_dist,
                        cand.proximity.label()
                    ),
                    confidence: None,
                    from_cache: false,
                };
                all_evaluated_pairs.push(pair_res.clone());
                non_cluster_pairs.push(pair_res);
            }
        } else {
            let to_eval_total = ambiguous_pairs.len().min(max_ai_pairs);
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(cfg.timeout_secs.max(5)))
                .build()
                .map_err(|e| format!("Errore creazione HTTP client Stage 3: {e}"))?;

            emit_stage(
                &mut on_event,
                3,
                "Stadio 3 (Arbitro Decision Model)",
                &format!("Valutazione di {to_eval_total} coppie ambigue..."),
                0,
                to_eval_total,
            );

            for (pair_idx, cand) in ambiguous_pairs.iter().enumerate() {
                if pair_idx >= to_eval_total {
                    let fa = &files[cand.idx_a];
                    let fb = &files[cand.idx_b];
                    let pair_res = SimilarPairResult {
                        id: format!("amb_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                        kind: "ambiguous_pending".to_string(),
                        hamming_distance: cand.distance,
                        file_a: fa.to_meta(),
                        file_b: fb.to_meta(),
                        verdict: None,
                        preferred_file: "NONE".to_string(),
                        reason: format!(
                            "Limite massimo coppie AI raggiunto ({max_ai_pairs}): nessuna azione automatica."
                        ),
                        confidence: None,
                        from_cache: false,
                    };
                    all_evaluated_pairs.push(pair_res.clone());
                    non_cluster_pairs.push(pair_res);
                    continue;
                }

                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
                }

                // Skip AI call when both photos are already in the same transitive duplicate cluster
                if uf.find(cand.idx_a) == uf.find(cand.idx_b) {
                    stats.stage3_transitive_skipped += 1;
                    continue;
                }

                let fa = &files[cand.idx_a];
                let fb = &files[cand.idx_b];
                emit_stage(
                    &mut on_event,
                    3,
                    "Stadio 3 (Arbitro Decision Model)",
                    &format!(
                        "Coppia {}/{}: {} vs {} ({} bit)",
                        pair_idx + 1,
                        to_eval_total,
                        fa.filename,
                        fb.filename,
                        cand.distance
                    ),
                    pair_idx + 1,
                    to_eval_total,
                );

                let (verdict_key, swapped) = symmetric_verdict_key(fa, fb, &cfg.model);
                if let Some(cached_verdict) = cache.verdicts.get(&verdict_key).cloned() {
                    let preferred = if cached_verdict.verdict == AiVerdictKind::Different {
                        "NONE".to_string()
                    } else if swapped {
                        flip_ab(&cached_verdict.preferred_file)
                    } else {
                        cached_verdict.preferred_file.clone()
                    };

                    stats.stage3_cache_hits += 1;
                    let kind = match cached_verdict.verdict {
                        AiVerdictKind::Duplicate => {
                            stats.stage3_duplicates += 1;
                            uf.union(cand.idx_a, cand.idx_b);
                            "ai_duplicate"
                        }
                        AiVerdictKind::BurstKeepBest => {
                            stats.stage3_bursts += 1;
                            uf.union(cand.idx_a, cand.idx_b);
                            "ai_burst_keep_best"
                        }
                        AiVerdictKind::Different => {
                            stats.stage3_different += 1;
                            "ai_different"
                        }
                    };

                    let pair_res = SimilarPairResult {
                        id: format!("ai_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                        kind: kind.to_string(),
                        hamming_distance: cand.distance,
                        file_a: fa.to_meta(),
                        file_b: fb.to_meta(),
                        verdict: Some(cached_verdict.verdict),
                        preferred_file: preferred,
                        reason: cached_verdict.reason,
                        confidence: cached_verdict.confidence,
                        from_cache: true,
                    };
                    if matches!(cached_verdict.verdict, AiVerdictKind::Different) {
                        non_cluster_pairs.push(pair_res.clone());
                    }
                    all_evaluated_pairs.push(pair_res);
                    continue;
                }

                match arbitrate_pair_with_ai(&client, cfg, fa, fb, cand).await {
                    Ok((verdict, preferred, reason, confidence)) => {
                        stats.stage3_ai_evaluated += 1;
                        let kind = match verdict {
                            AiVerdictKind::Duplicate => {
                                stats.stage3_duplicates += 1;
                                uf.union(cand.idx_a, cand.idx_b);
                                "ai_duplicate"
                            }
                            AiVerdictKind::BurstKeepBest => {
                                stats.stage3_bursts += 1;
                                uf.union(cand.idx_a, cand.idx_b);
                                "ai_burst_keep_best"
                            }
                            AiVerdictKind::Different => {
                                stats.stage3_different += 1;
                                "ai_different"
                            }
                        };

                        let cache_preferred = if verdict == AiVerdictKind::Different {
                            "NONE".to_string()
                        } else if swapped {
                            flip_ab(&preferred)
                        } else {
                            preferred.clone()
                        };
                        cache.verdicts.insert(
                            verdict_key,
                            CachedVerdictEntry {
                                verdict,
                                preferred_file: cache_preferred,
                                reason: reason.clone(),
                                confidence,
                            },
                        );

                        let pair_res = SimilarPairResult {
                            id: format!("ai_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                            kind: kind.to_string(),
                            hamming_distance: cand.distance,
                            file_a: fa.to_meta(),
                            file_b: fb.to_meta(),
                            verdict: Some(verdict),
                            preferred_file: preferred,
                            reason,
                            confidence,
                            from_cache: false,
                        };
                        if verdict == AiVerdictKind::Different {
                            non_cluster_pairs.push(pair_res.clone());
                        }
                        all_evaluated_pairs.push(pair_res);
                    }
                    Err(err_msg) => {
                        stats.stage3_errors += 1;
                        errors.push(format!("AI {} vs {}: {err_msg}", fa.filename, fb.filename));
                        let pair_res = SimilarPairResult {
                            id: format!("err_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                            kind: "ai_error_fallback".to_string(),
                            hamming_distance: cand.distance,
                            file_a: fa.to_meta(),
                            file_b: fb.to_meta(),
                            verdict: Some(AiVerdictKind::Different),
                            preferred_file: "NONE".to_string(),
                            reason: format!("Fallback sicuro (errore modello AI — mantenuti entrambi): {err_msg}"),
                            confidence: None,
                            from_cache: false,
                        };
                        all_evaluated_pairs.push(pair_res.clone());
                        non_cluster_pairs.push(pair_res);
                    }
                }
            }
            ai_client = Some(client);
        }
    }

    if ai_client.is_none() && req.use_ai_arbiter && !cancelled {
        ai_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(cfg.timeout_secs.max(5)))
            .build()
            .ok();
    }

    let clusters = build_clusters_and_score_best(
        &ClusterScoreCtx {
            cfg,
            req,
            files: &files,
            client: ai_client.as_ref(),
            cancel: &cancel,
        },
        &mut uf,
        &mut cache,
        &mut on_event,
    )
    .await;

    // Filter out non-cluster pairs whose two members eventually merged into the same cluster
    let similar_pairs: Vec<SimilarPairResult> = non_cluster_pairs
        .into_iter()
        .filter(|pair| {
            let ka = normalize_path_key(&pair.file_a.path);
            let kb = normalize_path_key(&pair.file_b.path);
            !clusters.iter().any(|cl| {
                let in_cl = |k: &str| cl.members.iter().any(|m| normalize_path_key(&m.file.path) == k);
                in_cl(&ka) && in_cl(&kb)
            })
        })
        .collect();

    stats.stage3_ms = stage3_t0.elapsed().as_millis() as u64;
    stats.total_ms = total_t0.elapsed().as_millis() as u64;
    let _ = save_dedup_cache(cache_path, &mut cache);

    let report = DedupReport {
        target_dir: target_dir.to_string_lossy().to_string(),
        duplicates_dir: duplicates_dir.to_string_lossy().to_string(),
        total_scanned,
        cancelled,
        exact_groups,
        clusters,
        similar_pairs,
        errors,
        stats,
    };

    let _ = write_dedup_log_file(
        &log_path,
        &DedupLogContext {
            cfg,
            req,
            files: &files,
            report: &report,
            all_evaluated_pairs: &all_evaluated_pairs,
            nearest_by_index: &nearest_by_index,
            closest_non_matching: &closest_non_matching,
            thresholds: &thresholds,
        },
    );

    Ok(report)
}

pub async fn run_dedup_job(
    app: AppHandle,
    cfg: AppConfig,
    req: DedupRequest,
    history: Vec<RunHistoryEntry>,
    cache_path: PathBuf,
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) {
    let _guard = RunningGuard(running);

    let result = execute_dedup_pipeline(&cfg, &req, &history, &cache_path, cancel, |evt| {
        let _ = app.emit("dedup-event", evt);
    })
    .await;

    match result {
        Ok(report) => {
            let _ = app.emit(
                "dedup-event",
                DedupEvent::Finished {
                    report: Box::new(report),
                },
            );
        }
        Err(message) => {
            let _ = app.emit("dedup-event", DedupEvent::Error { message });
        }
    }
}

fn resolve_unique_dest_in_dir(
    target_dir: &Path,
    filename: &str,
    used_in_run: &mut HashSet<PathBuf>,
) -> PathBuf {
    let initial = target_dir.join(filename);
    if !initial.exists() && used_in_run.insert(initial.clone()) {
        return initial;
    }

    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());

    for suffix in 2..10_000u32 {
        let candidate_name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
            _ => format!("{stem}_{suffix}"),
        };
        let candidate = target_dir.join(candidate_name);
        if !candidate.exists() && used_in_run.insert(candidate.clone()) {
            return candidate;
        }
    }

    initial
}

pub fn move_duplicates_to_folder(
    target_dir: &Path,
    file_paths: &[String],
) -> Result<DedupMoveResult, String> {
    if !target_dir.exists() || !target_dir.is_dir() {
        return Err(format!(
            "Cartella di riferimento non valida: {}",
            target_dir.display()
        ));
    }

    let duplicates_dir = target_dir.join(DUPLICATES_FOLDER_NAME);
    fs::create_dir_all(&duplicates_dir)
        .map_err(|e| format!("Impossibile creare la cartella '_duplicates': {e}"))?;
    let canon_dup_dir = fs::canonicalize(&duplicates_dir).unwrap_or_else(|_| duplicates_dir.clone());

    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    let mut seen_sources = HashSet::new();
    let mut used_dests = HashSet::new();

    for raw in file_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let norm = normalize_path_key(trimmed);
        if !seen_sources.insert(norm) {
            skipped += 1;
            continue;
        }

        let src = PathBuf::from(trimmed);
        if !src.is_file() {
            skipped += 1;
            continue;
        }

        if let Ok(canon_src) = fs::canonicalize(&src) {
            if canon_src.starts_with(&canon_dup_dir) {
                skipped += 1;
                continue;
            }
        }

        let Some(filename) = src.file_name().and_then(|n| n.to_str()) else {
            errors.push(format!("Nome file non valido: {}", src.display()));
            continue;
        };
        if !is_valid_folder_segment(filename) {
            errors.push(format!("Nome file non valido: {filename}"));
            continue;
        }

        let dst = resolve_unique_dest_in_dir(&duplicates_dir, filename, &mut used_dests);
        match copy_or_move_file(&src, &dst, "move") {
            Ok(true) => moved += 1,
            Ok(false) => skipped += 1,
            Err(e) => errors.push(format!("{filename}: {e}")),
        }
    }

    Ok(DedupMoveResult {
        moved,
        skipped,
        duplicates_dir: duplicates_dir.to_string_lossy().to_string(),
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as IoRead, Write as IoWrite};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    fn make_solid_png(path: &Path, w: u32, h: u32, r: u8, g: u8, b: u8) {
        let img = RgbImage::from_pixel(w, h, Rgb([r, g, b]));
        img.save(path).unwrap();
    }

    fn make_gradient_img(w: u32, h: u32, variant: u8) -> DynamicImage {
        let img = RgbImage::from_fn(w, h, |x, y| {
            let val = ((x * 255) / w.max(1)) as u8;
            match variant {
                0 => Rgb([val, val, val]),
                1 => {
                    // Almost identical gradient with tiny noise in bottom-right
                    let delta = if x > w - 4 && y > h - 4 { 3 } else { 0 };
                    Rgb([val.saturating_sub(delta), val, val])
                }
                _ => {
                    // Completely inverted gradient (opposite horizontal differences)
                    let inv = 255u8.saturating_sub(val);
                    Rgb([inv, inv, inv])
                }
            }
        });
        DynamicImage::ImageRgb8(img)
    }

    #[test]
    fn test_stage1_exact_duplicates_groups_and_canonical_selection() {
        let root = std::env::temp_dir().join("smista_foto_dedup_stage1_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join("_duplicates")).unwrap();

        let p_short = root.join("a.png");
        let p_long = root.join("sub").join("longer_duplicate_name.png");
        let p_dup_dir = root.join("_duplicates").join("already_moved.png");
        let p_unique = root.join("unique.png");

        make_solid_png(&p_short, 32, 32, 10, 20, 30);
        fs::copy(&p_short, &p_long).unwrap();
        fs::copy(&p_short, &p_dup_dir).unwrap();
        make_solid_png(&p_unique, 40, 40, 200, 100, 50);

        let cache_path = root.join("dedup_cache.json");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: true,
            use_ai_arbiter: false,
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        // File in _duplicates/ must be ignored
        assert_eq!(report.total_scanned, 3);
        assert_eq!(report.exact_groups.len(), 1);
        assert_eq!(report.exact_groups[0].duplicates.len(), 1);
        assert_eq!(
            normalize_path_key(&report.exact_groups[0].canonical.path),
            normalize_path_key(&p_short.to_string_lossy())
        );
        assert_eq!(
            normalize_path_key(&report.exact_groups[0].duplicates[0].path),
            normalize_path_key(&p_long.to_string_lossy())
        );
        assert_eq!(report.stats.stage1_exact_groups, 1);
        assert_eq!(report.stats.stage1_exact_duplicates, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_dhash_identical_similar_and_different_images() {
        let base = make_gradient_img(90, 90, 0);
        let slight = make_gradient_img(90, 90, 1);
        let inverted = make_gradient_img(90, 90, 2);

        let h0 = compute_dhash_64(&base);
        let h1 = compute_dhash_64(&slight);
        let h2 = compute_dhash_64(&inverted);

        assert_eq!(hamming_distance(h0, h0), 0);
        assert!(hamming_distance(h0, h1) <= 3);
        assert!(hamming_distance(h0, h2) > 8);
    }

    #[test]
    fn test_phash_and_quality_metrics() {
        let base = make_gradient_img(96, 96, 0);
        let slight = make_gradient_img(96, 96, 1);
        let inverted = make_gradient_img(96, 96, 2);

        let p0 = compute_phash_64(&base);
        let p1 = compute_phash_64(&slight);
        let p2 = compute_phash_64(&inverted);

        assert_eq!(hamming_distance(p0, p0), 0);
        assert!(hamming_distance(p0, p1) <= 4);
        assert!(hamming_distance(p0, p2) > 8);

        let sharp = DynamicImage::ImageRgb8(RgbImage::from_fn(96, 96, |x, y| {
            if (x / 4 + y / 4) % 2 == 0 {
                Rgb([240, 240, 240])
            } else {
                Rgb([15, 15, 15])
            }
        }));
        let flat = DynamicImage::ImageRgb8(RgbImage::from_pixel(96, 96, Rgb([128, 128, 128])));
        assert!(compute_image_quality_score(&sharp) > compute_image_quality_score(&flat));
    }

    #[test]
    fn test_stage3_mock_systemone_arbiter_and_cache_reuse() {
        let root = std::env::temp_dir().join("smista_foto_dedup_stage3_mock_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let img_a_path = root.join("burst_1.png");
        let img_b_path = root.join("burst_2.png");
        let bands_a = [240, 210, 180, 150, 120, 90, 60, 30, 10];
        let dyn_a = DynamicImage::ImageRgb8(RgbImage::from_fn(90, 80, |x, y| {
            let bx = (x / 10).min(8);
            let base = bands_a[bx as usize];
            Rgb([base, base, (y % 20) as u8])
        }));
        dyn_a.save(&img_a_path).unwrap();

        let mut dyn_b = dyn_a.to_rgb8();
        for y in 0..50u32 {
            for x in 0..20u32 {
                let v = if x < 10 { 100 } else { 245 };
                dyn_b.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        DynamicImage::ImageRgb8(dyn_b).save(&img_b_path).unwrap();

        let ia = open_image_any(&img_a_path).unwrap();
        let ib = open_image_any(&img_b_path).unwrap();
        let da = compute_dhash_64(&ia);
        let db = compute_dhash_64(&ib);
        let pa = compute_phash_64(&ia);
        let pb = compute_phash_64(&ib);
        let min_dist = hamming_distance(da, db).min(hamming_distance(pa, pb));
        assert!(
            (1..=16).contains(&min_dist),
            "Expected min perceptual distance in 1..=16, got {min_dist}"
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let call_count = Arc::new(AtomicUsize::new(0));
        let count_srv = Arc::clone(&call_count);

        // Expect 1 pair verdict + 2 single-image photo_quality calls = 3 requests total on Run 1
        let srv = std::thread::spawn(move || {
            for mut s in listener.incoming().take(3).flatten() {
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut expected_len = None;
                let mut header_end = None;
                while let Ok(n) = s.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&raw[..pos + 4]);
                            for line in hdr.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        expected_len = v.trim().parse::<usize>().ok();
                                    }
                                }
                            }
                        }
                    }
                    if let (Some(h_end), Some(len)) = (header_end, expected_len) {
                        if raw.len() >= h_end + len {
                            break;
                        }
                    } else if header_end.is_some() && expected_len.is_none() {
                        break;
                    }
                }
                count_srv.fetch_add(1, Ordering::SeqCst);
                let req_text = String::from_utf8_lossy(&raw);
                let body = if req_text.contains("\"photo_quality\"") {
                    if req_text.contains("burst_2.png") {
                        r#"{"answers":{"photo_quality":{"choice":"excellent","probabilities":{"excellent":0.92,"good":0.06,"poor":0.02}}}}"#
                    } else {
                        r#"{"answers":{"photo_quality":{"choice":"poor","probabilities":{"excellent":0.05,"good":0.15,"poor":0.80}}}}"#
                    }
                } else {
                    r#"{"answers":{"verdict":{"choice":"burst_keep_best","probabilities":{"burst_keep_best":0.89,"duplicate":0.08,"different":0.03}},"preferred_file":{"choice":"B","probabilities":{"A":0.22,"B":0.78}}}}"#
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            }
        });

        let cache_path = root.join("dedup_cache.json");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            api_url: format!("http://{addr}/v1/systemone"),
            api_key: String::new(),
            timeout_secs: 5,
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: false,
            use_ai_arbiter: true,
            visual_threshold: Some(0),
            ambiguous_max: Some(16),
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();

        // Run 1: must call AI server for pair + 2 quality scores and cache all
        let r1 = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        assert_eq!(call_count.load(Ordering::SeqCst), 3);
        assert_eq!(r1.stats.stage3_ai_evaluated, 1);
        assert_eq!(r1.stats.stage3_bursts, 1);
        assert_eq!(r1.clusters.len(), 1);
        assert_eq!(r1.clusters[0].best.filename, "burst_2.png");
        assert_eq!(r1.clusters[0].duplicates.len(), 1);
        assert_eq!(r1.clusters[0].duplicates[0].filename, "burst_1.png");

        // Run 2: server has exited; must resolve from persistent cache without HTTP
        let r2 = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        assert_eq!(call_count.load(Ordering::SeqCst), 3);
        assert_eq!(r2.stats.stage3_cache_hits, 1);
        assert_eq!(r2.stats.stage3_ai_evaluated, 0);
        assert_eq!(r2.clusters.len(), 1);
        assert_eq!(r2.clusters[0].best.filename, "burst_2.png");

        let _ = srv.join();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_transitive_cluster_keeps_exactly_one_best_photo() {
        let root = std::env::temp_dir().join("smista_foto_dedup_cluster_chain_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Create 4 very similar gradient images differing progressively by <= 3 dHash bits per step
        for step in 0..4u32 {
            let p = root.join(format!("shot_{step}.png"));
            let img = RgbImage::from_fn(120, 90, |x, y| {
                let val = ((x * 240) / 120) as u8;
                let shift = if x < (step * 4 + 4) && y < 12 { 15 } else { 0 };
                Rgb([val.saturating_sub(shift), val, val])
            });
            img.save(p).unwrap();
        }

        let cache_path = root.join("dedup_cache.json");
        let log_path = root.join("dedup_last.log");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: false,
            use_ai_arbiter: false,
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        assert_eq!(report.total_scanned, 4);
        assert_eq!(report.clusters.len(), 1);
        assert_eq!(report.clusters[0].members.len(), 4);
        assert_eq!(report.clusters[0].duplicates.len(), 3);

        let log_text = fs::read_to_string(&log_path).unwrap();
        assert!(log_text.contains("CLUSTER DUPLICATI VISIVI / RAFFICA (1 cluster)"));
        assert!(log_text.contains("MIGLIORE (MANTENUTA)"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_stage3_error_timeout_safe_fallback() {
        let root = std::env::temp_dir().join("smista_foto_dedup_stage3_err_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let img_a_path = root.join("a.png");
        let img_b_path = root.join("b.png");
        let bands_a = [240, 210, 180, 150, 120, 90, 60, 30, 10];
        let dyn_a = DynamicImage::ImageRgb8(RgbImage::from_fn(90, 80, |x, _y| {
            let v = bands_a[((x / 10).min(8)) as usize];
            Rgb([v, v, v])
        }));
        dyn_a.save(&img_a_path).unwrap();

        let mut dyn_b = dyn_a.to_rgb8();
        for y in 0..50u32 {
            for x in 0..20u32 {
                let v = if x < 10 { 100 } else { 245 };
                dyn_b.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        DynamicImage::ImageRgb8(dyn_b).save(&img_b_path).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_addr = listener.local_addr().unwrap();
        drop(listener); // Refuses connections immediately

        let cache_path = root.join("dedup_cache.json");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            api_url: format!("http://{dead_addr}/v1/systemone"),
            api_key: String::new(),
            timeout_secs: 5,
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: false,
            use_ai_arbiter: true,
            visual_threshold: Some(0),
            ambiguous_max: Some(16),
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        assert_eq!(report.stats.stage3_errors, 1);
        assert!(report.clusters.is_empty());
        assert_eq!(report.similar_pairs.len(), 1);
        assert_eq!(report.similar_pairs[0].kind, "ai_error_fallback");
        assert_eq!(report.similar_pairs[0].preferred_file, "NONE");

        // Error fallback must NEVER be cached
        let cache = load_dedup_cache(&cache_path);
        assert!(cache.verdicts.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_move_duplicates_to_folder_is_non_clobbering() {
        let root = std::env::temp_dir().join("smista_foto_dedup_move_test");
        let _ = fs::remove_dir_all(&root);
        let sub1 = root.join("sub1");
        let sub2 = root.join("sub2");
        let dup_dir = root.join(DUPLICATES_FOLDER_NAME);
        fs::create_dir_all(&sub1).unwrap();
        fs::create_dir_all(&sub2).unwrap();
        fs::create_dir_all(&dup_dir).unwrap();

        // Pre-existing collision in _duplicates
        fs::write(dup_dir.join("dup.jpg"), b"existing").unwrap();
        let s1 = sub1.join("dup.jpg");
        let s2 = sub2.join("dup.jpg");
        fs::write(&s1, b"first").unwrap();
        fs::write(&s2, b"second").unwrap();

        let res = move_duplicates_to_folder(
            &root,
            &[
                s1.to_string_lossy().to_string(),
                s2.to_string_lossy().to_string(),
            ],
        )
        .unwrap();

        assert_eq!(res.moved, 2);
        assert!(res.errors.is_empty());
        assert!(!s1.exists());
        assert!(!s2.exists());
        assert_eq!(fs::read(dup_dir.join("dup.jpg")).unwrap(), b"existing");
        assert_eq!(fs::read(dup_dir.join("dup_2.jpg")).unwrap(), b"first");
        assert_eq!(fs::read(dup_dir.join("dup_3.jpg")).unwrap(), b"second");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_dedup_writes_detailed_per_image_log_file() {
        let root = std::env::temp_dir().join("smista_foto_dedup_log_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let p_canon = root.join("a_canon.png");
        let p_dup = root.join("b_copy_duplicate.png");
        let p_unique = root.join("c_unique.png");

        make_gradient_img(90, 80, 0).save(&p_canon).unwrap();
        fs::copy(&p_canon, &p_dup).unwrap();
        make_gradient_img(90, 80, 2).save(&p_unique).unwrap();

        let cache_path = root.join("dedup_cache.json");
        let log_path = root.join("dedup_last.log");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: false,
            use_ai_arbiter: false,
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(execute_dedup_pipeline(
            &cfg,
            &req,
            &[],
            &cache_path,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        ))
        .unwrap();

        let log_text = fs::read_to_string(&log_path).unwrap();
        assert!(log_text.contains("DECISIONE PER OGNI IMMAGINE (3 file)"));
        assert!(log_text.contains("a_canon.png: CANONICO"));
        assert!(log_text.contains("b_copy_duplicate.png: duplicato esatto (BLAKE3) di a_canon.png"));
        assert!(log_text.contains("c_unique.png: UNICA"));
        assert!(log_text.contains("dHash="));

        let _ = fs::remove_dir_all(&root);
    }

    fn make_zoom_benchmark_pair() -> (DynamicImage, DynamicImage) {
        let full = DynamicImage::ImageRgb8(RgbImage::from_fn(200, 200, |x, y| {
            let in_center = (30..170).contains(&x) && (30..170).contains(&y);
            if in_center {
                let bx = (x - 30) / 18;
                let by = (y - 30) / 18;
                let r = ((bx * 31 + by * 13) % 210 + 30) as u8;
                let g = ((by * 29 + bx * 7) % 200 + 30) as u8;
                let b = (((bx + by) * 23) % 190 + 40) as u8;
                Rgb([r, g, b])
            } else {
                // Strong contrasting frame outside the central 70%
                let v = if x < 100 { 15u8 } else { 245u8 };
                Rgb([v, 255u8.saturating_sub(v), if y < 100 { 240 } else { 20 }])
            }
        }));
        let cropped = full.crop_imm(30, 30, 140, 140);
        let zoomed = DynamicImage::ImageRgb8(imageops::resize(
            &cropped.to_rgb8(),
            200,
            200,
            FilterType::Triangle,
        ));
        (full, zoomed)
    }

    fn make_dummy_scanned(name: &str, mtime_secs: u64, exif_timestamp: Option<i64>) -> ScannedFile {
        ScannedFile {
            path: PathBuf::from(name),
            path_str: name.to_string(),
            filename: name.to_string(),
            size_bytes: 1024,
            mtime_secs,
            mtime_nanos: 0,
            width: Some(1000),
            height: Some(1000),
            blake3: None,
            dhash: None,
            phash: None,
            center_dhash: None,
            color_hist: None,
            exif_timestamp,
            exif_checked: true,
            seq_key: parse_filename_sequence(name),
            sharpness: Some(10.0),
            category: None,
        }
    }

    #[test]
    fn test_center_dhash_detects_zoomed_crop() {
        let (full, zoomed) = make_zoom_benchmark_pair();
        let d_full = compute_dhash_64(&full);
        let d_zoom = compute_dhash_64(&zoomed);
        let c_full = compute_center_dhash_64(&full);

        let global_dist = hamming_distance(d_full, d_zoom);
        let crop_dist = hamming_distance(c_full, d_zoom);
        assert!(
            global_dist > 10,
            "Expected global dHash distance > 10 for outer-frame vs zoom, got {global_dist}"
        );
        assert!(
            crop_dist <= 6,
            "Expected center crop dHash distance <= 6, got {crop_dist}"
        );
    }

    #[test]
    fn test_color_hist_rejects_different_color_palettes() {
        let red = DynamicImage::ImageRgb8(RgbImage::from_fn(128, 128, |x, _| {
            let v = ((x * 200) / 128 + 30) as u8;
            Rgb([v, 25, 25])
        }));
        let red_bright = DynamicImage::ImageRgb8(RgbImage::from_fn(128, 128, |x, _| {
            let v = (((x * 200) / 128) + 45).min(255) as u8;
            Rgb([v, 40, 40])
        }));
        let blue = DynamicImage::ImageRgb8(RgbImage::from_fn(128, 128, |x, _| {
            let v = ((x * 200) / 128 + 30) as u8;
            Rgb([25, 25, v])
        }));

        let h_red = compute_color_hist(&red);
        let h_red_b = compute_color_hist(&red_bright);
        let h_blue = compute_color_hist(&blue);

        let dist_same = color_hist_distance(&h_red, &h_red_b);
        let dist_diff = color_hist_distance(&h_red, &h_blue);
        assert!(dist_same < 0.25, "Expected similar red palette dist < 0.25, got {dist_same}");
        assert!(dist_diff > 0.55, "Expected red vs blue palette dist > 0.55, got {dist_diff}");
    }

    #[test]
    fn test_proximity_handles_exif_sequence_and_missing_metadata() {
        assert_eq!(
            parse_filename_sequence("IMG_3612.HEIC"),
            Some(("img_".to_string(), 3612))
        );
        assert_eq!(
            parse_filename_sequence("IMG_E3612.JPG"),
            Some(("img_".to_string(), 3612))
        );
        assert_eq!(
            parse_filename_sequence("IMG-20240501-WA0003.jpg"),
            Some(("img-20240501-wa".to_string(), 3))
        );
        assert_eq!(parse_filename_sequence("random_photo.png"), None);

        let a_exif = make_dummy_scanned("a.jpg", 1000, Some(1_700_000_000));
        let b_exif_close = make_dummy_scanned("b.jpg", 5000, Some(1_700_000_120));
        let b_exif_far = make_dummy_scanned("c.jpg", 5000, Some(1_700_005_000));
        assert_eq!(
            classify_pair_proximity(&a_exif, &b_exif_close, true, 1, 1),
            PairProximity::ExifClose
        );
        assert_eq!(
            classify_pair_proximity(&a_exif, &b_exif_far, true, 1, 1),
            PairProximity::Distant
        );

        let a_seq = make_dummy_scanned("IMG_3612.HEIC", 1_000_000, None);
        let b_seq = make_dummy_scanned("IMG_3613.HEIC", 1_000_000, None);
        assert_eq!(
            classify_pair_proximity(&a_seq, &b_seq, false, 10, 10),
            PairProximity::SequenceClose
        );

        let a_mtime = make_dummy_scanned("x.png", 1_700_000_000, None);
        let b_mtime = make_dummy_scanned("y.png", 1_700_000_050, None);
        assert_eq!(
            classify_pair_proximity(&a_mtime, &b_mtime, true, 2, 2),
            PairProximity::MtimeClose
        );
        // When mtime is bulk-copied/unreliable, missing metadata safely falls back to NoMeta
        assert_eq!(
            classify_pair_proximity(&a_mtime, &b_mtime, false, 20, 20),
            PairProximity::NoMeta
        );
    }

    #[test]
    fn test_stage2_dual_threshold_filters_color_and_accepts_zoom() {
        let root = std::env::temp_dir().join("smista_foto_dedup_stage2_v3_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let (full, zoomed) = make_zoom_benchmark_pair();
        full.save(root.join("IMG_0010.png")).unwrap();
        zoomed.save(root.join("IMG_0011.png")).unwrap();

        // Same grayscale luminance gradient (dHash=0, pHash=0) but pure red vs pure blue
        let red_grad = DynamicImage::ImageRgb8(RgbImage::from_fn(96, 96, |x, _| {
            let v = ((x * 220) / 96 + 20) as u8;
            Rgb([v, 0, 0])
        }));
        let blue_grad = DynamicImage::ImageRgb8(RgbImage::from_fn(96, 96, |x, _| {
            let v = ((x * 220) / 96 + 20) as u8;
            Rgb([0, 0, v])
        }));
        red_grad.save(root.join("red_scene.png")).unwrap();
        blue_grad.save(root.join("blue_scene.png")).unwrap();

        let cache_path = root.join("dedup_cache.json");
        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            ..Default::default()
        };
        let req = DedupRequest {
            target_dir: root.to_string_lossy().to_string(),
            include_subfolders: false,
            use_ai_arbiter: false,
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(execute_dedup_pipeline(
                &cfg,
                &req,
                &[],
                &cache_path,
                Arc::new(AtomicBool::new(false)),
                |_| {},
            ))
            .unwrap();

        assert!(
            report.stats.stage2_color_rejected >= 1,
            "Expected red_scene vs blue_scene to be rejected by color filter, got color_rejected={}",
            report.stats.stage2_color_rejected
        );
        let zoom_admitted = report.similar_pairs.iter().any(|p| {
            (p.file_a.filename == "IMG_0010.png" && p.file_b.filename == "IMG_0011.png")
                || (p.file_a.filename == "IMG_0011.png" && p.file_b.filename == "IMG_0010.png")
        });
        assert!(zoom_admitted, "Expected IMG_0010 <-> IMG_0011 zoomed pair to be admitted");
        let color_mismatch_admitted = report.similar_pairs.iter().any(|p| {
            (p.file_a.filename == "red_scene.png" && p.file_b.filename == "blue_scene.png")
                || (p.file_a.filename == "blue_scene.png" && p.file_b.filename == "red_scene.png")
        });
        assert!(
            !color_mismatch_admitted,
            "red_scene vs blue_scene must NOT be admitted when colors differ completely"
        );

        let _ = fs::remove_dir_all(&root);
    }

    fn load_real_scanned_file(path: &Path) -> Option<ScannedFile> {
        let meta = fs::metadata(path).ok()?;
        let (mtime_secs, mtime_nanos) = file_mtime(&meta);
        let img = open_image_any(path).ok()?;
        let (w, h) = img.dimensions();
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        Some(ScannedFile {
            path: path.to_path_buf(),
            path_str: path.to_string_lossy().to_string(),
            seq_key: parse_filename_sequence(&filename),
            filename,
            size_bytes: meta.len(),
            mtime_secs,
            mtime_nanos,
            width: Some(w),
            height: Some(h),
            blake3: None,
            dhash: Some(compute_dhash_64(&img)),
            phash: Some(compute_phash_64(&img)),
            center_dhash: Some(compute_center_dhash_64(&img)),
            color_hist: Some(compute_color_hist(&img)),
            exif_timestamp: read_exif_capture_timestamp(path),
            exif_checked: true,
            sharpness: Some(compute_image_quality_score(&img)),
            category: None,
        })
    }

    #[test]
    fn test_calibrate_real_benchmark_pairs_if_present() {
        let thr = Stage2Thresholds {
            visual_threshold: DEFAULT_VISUAL_THRESHOLD,
            close_max: DEFAULT_AMBIGUOUS_CLOSE_MAX,
            nometa_max: DEFAULT_AMBIGUOUS_NOMETA_MAX,
            distant_max: DEFAULT_AMBIGUOUS_DISTANT_MAX,
        };

        let da_rivedere = Path::new(r"D:\IMMAGINI\da_rivedere");
        if da_rivedere.is_dir() {
            let names = [
                "IMG_3612.HEIC",
                "IMG_3613.HEIC",
                "IMG_4491.DNG",
                "IMG_4492.DNG",
                "IMG_4501.DNG",
                "IMG_3663.HEIC",
                "IMG_3776.DNG",
                "IMG_7751.HEIC",
                "IMG_3741.DNG",
                "IMG_2806.HEIC",
                "WCPB0320.JPG",
                "IMG_4509.DNG",
            ];
            let mut map: HashMap<&str, ScannedFile> = HashMap::new();
            for name in names {
                let p = da_rivedere.join(name);
                if p.is_file() {
                    if let Some(sf) = load_real_scanned_file(&p) {
                        map.insert(name, sf);
                    }
                }
            }

            let eval = |na: &str, nb: &str| -> Option<PairEvalMetrics> {
                let a = map.get(na)?;
                let b = map.get(nb)?;
                let prox = classify_pair_proximity(a, b, false, 0, 0);
                let m = evaluate_stage2_pair(a, b, prox, &thr);
                eprintln!(
                    "[BENCH da_rivedere] {na} <-> {nb} | admitted={} full={} d={} p={} crop={} eff={} col={:.2} prox={} exif={:?}/{:?}",
                    m.admitted, m.full_dist, m.dhash_dist, m.phash_dist, m.crop_dist, m.eff_dist, m.color_dist, m.proximity.label(), a.exif_timestamp, b.exif_timestamp
                );
                Some(m)
            };

            if let Some(m) = eval("IMG_3612.HEIC", "IMG_3613.HEIC") {
                assert!(m.admitted, "IMG_3612 <-> IMG_3613 (zoomed screen) should be admitted");
            }
            if let Some(m) = eval("IMG_4491.DNG", "IMG_4492.DNG") {
                assert!(m.admitted, "IMG_4491 <-> IMG_4492 should be admitted");
            }
            if let Some(m) = eval("IMG_4492.DNG", "IMG_4501.DNG") {
                assert!(
                    !m.admitted,
                    "IMG_4492 <-> IMG_4501 (different concert scene 39 min apart) should be rejected"
                );
            }
            for (fa, fb) in [
                ("IMG_3663.HEIC", "IMG_3776.DNG"),
                ("IMG_3613.HEIC", "IMG_7751.HEIC"),
                ("IMG_3612.HEIC", "IMG_3741.DNG"),
                ("IMG_2806.HEIC", "WCPB0320.JPG"),
                ("IMG_3776.DNG", "IMG_4509.DNG"),
            ] {
                if let Some(m) = eval(fa, fb) {
                    assert!(!m.admitted, "Known false positive {fa} <-> {fb} should be rejected");
                }
            }
        }

        let test_dup = Path::new(r"C:\Users\Riccardo\Desktop\test immagini duplicate");
        if test_dup.is_dir() {
            let mut candidates = Vec::new();
            for dir in [test_dup, &test_dup.join(DUPLICATES_FOLDER_NAME)] {
                if let Ok(rd) = fs::read_dir(dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            if let Some(sf) = load_real_scanned_file(&p) {
                                candidates.push(sf);
                            }
                        }
                    }
                }
            }
            if !candidates.is_empty() {
                let mut uf = DisjointSet::new(candidates.len());
                for i in 0..candidates.len() {
                    for j in (i + 1)..candidates.len() {
                        let prox = classify_pair_proximity(&candidates[i], &candidates[j], false, 0, 0);
                        let m = evaluate_stage2_pair(&candidates[i], &candidates[j], prox, &thr);
                        if m.admitted {
                            eprintln!(
                                "[BENCH test_dup ADMITTED] {} <-> {} | eff={} (d={} p={} crop={}) col={:.2} prox={}",
                                candidates[i].filename, candidates[j].filename, m.eff_dist, m.dhash_dist, m.phash_dist, m.crop_dist, m.color_dist, m.proximity.label()
                            );
                            uf.union(i, j);
                        }
                    }
                }

                let idx_of = |stem: &str| {
                    candidates
                        .iter()
                        .position(|c| c.filename.to_uppercase().starts_with(stem))
                };
                if let (Some(ia), Some(ib)) = (idx_of("IMG_0159"), idx_of("IMG_0161")) {
                    assert_eq!(uf.find(ia), uf.find(ib), "Restaurant IMG_0159 <-> IMG_0161 should connect");
                }
                let concert: Vec<usize> = ["IMG_0565", "IMG_0566", "IMG_0567", "IMG_0568", "IMG_0569", "IMG_0570", "IMG_0573", "IMG_0574", "IMG_0585"]
                    .iter()
                    .filter_map(|s| idx_of(s))
                    .collect();
                if concert.len() >= 2 {
                    let root0 = uf.find(concert[0]);
                    for &c_idx in &concert[1..] {
                        assert_eq!(
                            uf.find(c_idx),
                            root0,
                            "Concert burst {} should connect to cluster",
                            candidates[c_idx].filename
                        );
                    }
                }
                for unique_stem in ["IMG_0014", "IMG_0040", "IMG_0052", "IMG_0064", "IMG_0083"] {
                    if let Some(u_idx) = idx_of(unique_stem) {
                        for (other_idx, other) in candidates.iter().enumerate() {
                            if other_idx != u_idx
                                && !other.filename.to_uppercase().starts_with(unique_stem)
                            {
                                assert_ne!(
                                    uf.find(u_idx),
                                    uf.find(other_idx),
                                    "Unique photo {} must not connect to {}",
                                    candidates[u_idx].filename,
                                    other.filename
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn test_calibrate_full_real_folders_sweep() {
        let cfg = AppConfig::default();
        let valid_exts = normalized_extensions(&cfg);
        let thr = Stage2Thresholds {
            visual_threshold: DEFAULT_VISUAL_THRESHOLD,
            close_max: DEFAULT_AMBIGUOUS_CLOSE_MAX,
            nometa_max: DEFAULT_AMBIGUOUS_NOMETA_MAX,
            distant_max: DEFAULT_AMBIGUOUS_DISTANT_MAX,
        };

        for raw_dir in [
            r"D:\IMMAGINI\da_rivedere",
            r"C:\Users\Riccardo\Desktop\test immagini duplicate",
        ] {
            let dir = Path::new(raw_dir);
            if !dir.is_dir() {
                continue;
            }
            let mut paths = Vec::new();
            collect_valid_images_skipping_duplicates(dir, true, &valid_exts, &mut paths);
            if let Ok(rd) = fs::read_dir(dir.join(DUPLICATES_FOLDER_NAME)) {
                for e in rd.flatten() {
                    if e.path().is_file() && valid_exts.contains(&file_extension_lower(&e.path())) {
                        paths.push(e.path());
                    }
                }
            }
            paths.sort();

            let mut files: Vec<ScannedFile> = paths
                .into_par_iter()
                .filter_map(|p| load_real_scanned_file(&p))
                .collect();
            let mut cache = DedupCache {
                version: DEDUP_CACHE_VERSION,
                ..Default::default()
            };
            let mut stats = StageStats::default();
            let mut errors = Vec::new();
            let suppressed = HashSet::new();
            let out = execute_stage2(&mut files, &suppressed, &mut cache, &thr, &mut stats, &mut errors);

            eprintln!(
                "=== SWEEP {raw_dir} === files={} visual={} ambiguous={} (close={} distant={}) color_rej={} errors={}",
                files.len(),
                stats.stage2_visual_pairs,
                stats.stage2_ambiguous_pairs,
                stats.stage2_close_pairs,
                stats.stage2_distant_pairs,
                stats.stage2_color_rejected,
                errors.len()
            );
            for p in &out.visual_pairs {
                eprintln!("  [VISUAL] {} <-> {} | d={} | {}", p.file_a.filename, p.file_b.filename, p.hamming_distance, p.reason);
            }
            for c in &out.ambiguous_pairs {
                eprintln!(
                    "  [AMBIG]  {} <-> {} | eff={} d={} p={} crop={} col={:.2} prox={}",
                    files[c.idx_a].filename,
                    files[c.idx_b].filename,
                    c.distance,
                    c.dhash_dist,
                    c.phash_dist,
                    c.crop_dist,
                    c.color_dist,
                    c.proximity.label()
                );
            }
            for nm in out.closest_non_matching.iter().take(10) {
                eprintln!(
                    "  [NEAREST_REJ] {} <-> {} | eff={} d={} p={} crop={} col={:.2} prox={} col_rej={}",
                    files[nm.idx_a].filename,
                    files[nm.idx_b].filename,
                    nm.eff_dist,
                    nm.dhash_dist,
                    nm.phash_dist,
                    nm.crop_dist,
                    nm.color_dist,
                    nm.proximity.label(),
                    nm.color_rejected
                );
            }
        }
    }

    #[test]
    fn test_scan_dedup_folder_counts_valid_ignored_and_skips_duplicates() {
        let root = std::env::temp_dir().join("smista_foto_dedup_scan_summary_test");
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("sub");
        let dup = root.join(DUPLICATES_FOLDER_NAME);
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&dup).unwrap();

        make_solid_png(&root.join("a.png"), 32, 32, 10, 20, 30);
        make_solid_png(&sub.join("b.png"), 32, 32, 40, 50, 60);
        make_solid_png(&dup.join("quarantined.png"), 32, 32, 10, 20, 30);
        fs::write(root.join("notes.txt"), b"ignore me").unwrap();

        let cfg = AppConfig::default();
        let cache_path = root.join("dedup_cache.json");

        let flat = scan_dedup_folder(&cfg, &root.to_string_lossy(), false, &cache_path);
        assert!(flat.dir_exists);
        assert_eq!(flat.total_files, 2);
        assert_eq!(flat.valid_count, 1);
        assert_eq!(flat.ignored_count, 1);
        assert_eq!(flat.cached_count, 0);

        let rec = scan_dedup_folder(&cfg, &root.to_string_lossy(), true, &cache_path);
        assert!(rec.dir_exists);
        assert_eq!(rec.total_files, 3);
        assert_eq!(rec.valid_count, 2);
        assert_eq!(rec.ignored_count, 1);

        let _ = fs::remove_dir_all(&root);
    }
}
