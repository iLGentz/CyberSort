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
const DEFAULT_VISUAL_THRESHOLD: u8 = 3;
const DEFAULT_AMBIGUOUS_MAX: u8 = 8;
const DEFAULT_MAX_AI_PAIRS: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DedupRequest {
    pub target_dir: String,
    pub include_subfolders: bool,
    pub use_ai_arbiter: bool,
    pub visual_threshold: Option<u8>,
    pub ambiguous_max: Option<u8>,
    pub max_ai_pairs: Option<usize>,
}

impl Default for DedupRequest {
    fn default() -> Self {
        Self {
            target_dir: String::new(),
            include_subfolders: true,
            use_ai_arbiter: true,
            visual_threshold: Some(DEFAULT_VISUAL_THRESHOLD),
            ambiguous_max: Some(DEFAULT_AMBIGUOUS_MAX),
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
    pub category: Option<String>,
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
    pub stage3_ai_evaluated: usize,
    pub stage3_cache_hits: usize,
    pub stage3_duplicates: usize,
    pub stage3_bursts: usize,
    pub stage3_different: usize,
    pub stage3_errors: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DedupReport {
    pub target_dir: String,
    pub duplicates_dir: String,
    pub total_scanned: usize,
    pub cancelled: bool,
    pub exact_groups: Vec<ExactDuplicateGroup>,
    pub similar_pairs: Vec<SimilarPairResult>,
    pub errors: Vec<String>,
    pub stats: StageStats,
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
    files: HashMap<String, CachedFileEntry>,
    verdicts: HashMap<String, CachedVerdictEntry>,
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
            category: self.category.clone(),
        }
    }

    fn fingerprint(&self) -> String {
        if let Some(hash) = &self.blake3 {
            format!("b3:{hash}")
        } else {
            format!(
                "dh:{}|{}|{}|{:016x}",
                normalize_path_key(&self.path_str),
                self.size_bytes,
                self.mtime_secs,
                self.dhash.unwrap_or(0)
            )
        }
    }
}

#[derive(Debug, Clone)]
struct AmbiguousPairCandidate {
    idx_a: usize,
    idx_b: usize,
    distance: u8,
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
        return DedupCache::default();
    };
    serde_json::from_str::<DedupCache>(&content).unwrap_or_default()
}

fn save_dedup_cache(path: &Path, cache: &DedupCache) -> Result<(), String> {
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
    hamming_distance: u8,
    images: Vec<String>,
    side_by_side_composite: bool,
) -> Value {
    let layout_hint = if side_by_side_composite {
        "L'immagine allegata mostra Foto A a sinistra e Foto B a destra."
    } else {
        "La prima immagine allegata è Foto A, la seconda immagine allegata è Foto B."
    };

    let state = format!(
        "{layout_hint} Confronto similarità visiva (distanza dHash: {hamming_distance}/64 bit).\n\
        Foto A: nome={}, risoluzione={}, dimensione={}, categoria={}.\n\
        Foto B: nome={}, risoluzione={}, dimensione={}, categoria={}.",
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

    // 2. Standard CyberSort `/v1/systemone` response: answers.verdict & answers.preferred_file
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
    distance: u8,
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
        distance,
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

        let retry_payload = build_stage3_payload(cfg, file_a, file_b, distance, vec![composite], true);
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

fn compute_missing_dhashes(
    files: &mut [ScannedFile],
    candidate_indices: &[usize],
    cache: &mut DedupCache,
    stats: &mut StageStats,
    errors: &mut Vec<String>,
) {
    let mut tasks = Vec::new();
    for &idx in candidate_indices {
        if files[idx].dhash.is_some() {
            stats.stage2_cache_hits += 1;
        } else {
            tasks.push((idx, files[idx].path.clone()));
        }
    }

    let results = tasks
        .into_par_iter()
        .map(|(idx, path)| {
            let res = open_image_any(&path).map(|img| {
                let (w, h) = img.dimensions();
                (compute_dhash_64(&img), w, h)
            });
            (idx, res)
        })
        .collect::<Vec<_>>();

    for (idx, res) in results {
        match res {
            Ok((dhash, w, h)) => {
                stats.stage2_dhash_computed += 1;
                files[idx].dhash = Some(dhash);
                files[idx].width = Some(w);
                files[idx].height = Some(h);

                let key = normalize_path_key(&files[idx].path_str);
                let entry = cache.files.entry(key).or_default();
                entry.size_bytes = files[idx].size_bytes;
                entry.mtime_secs = files[idx].mtime_secs;
                entry.mtime_nanos = files[idx].mtime_nanos;
                entry.dhash = Some(dhash);
                entry.width = Some(w);
                entry.height = Some(h);
            }
            Err(e) => {
                stats.stage2_decode_errors += 1;
                errors.push(format!("dHash {}: {e}", files[idx].filename));
            }
        }
    }
}

struct Stage2Output {
    visual_pairs: Vec<SimilarPairResult>,
    ambiguous_pairs: Vec<AmbiguousPairCandidate>,
    nearest_by_index: HashMap<usize, (usize, u8)>,
    closest_non_matching: Vec<(usize, usize, u8)>,
}

struct DedupLogContext<'a> {
    cfg: &'a AppConfig,
    req: &'a DedupRequest,
    files: &'a [ScannedFile],
    report: &'a DedupReport,
    nearest_by_index: &'a HashMap<usize, (usize, u8)>,
    closest_non_matching: &'a [(usize, usize, u8)],
    visual_threshold: u8,
    ambiguous_max: u8,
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
                    "MANTENUTA vs {other_name} (dHash {dist}/64) -> PROGRAMMA: duplicato visivo ad alta confidenza, tieni questa e sposta {other_name}"
                )
            } else {
                format!(
                    "duplicato visivo di {other_name} (dHash {dist}/64) -> PROGRAMMA: sposta questa, mantieni {other_name}"
                )
            }
        }
        "ai_duplicate" | "ai_burst_keep_best" => {
            let verdict_lbl = if pair.kind == "ai_duplicate" {
                "duplicate"
            } else {
                "burst_keep_best"
            };
            if pair.preferred_file == my_side {
                format!(
                    "MANTENUTA vs {other_name} (dHash {dist}/64) -> MODELLO: {verdict_lbl} ({pct_tag}, {src_tag}), preferisce questa (sposta {other_name})"
                )
            } else {
                format!(
                    "duplicato/raffica di {other_name} (dHash {dist}/64) -> MODELLO: {verdict_lbl} ({pct_tag}, {src_tag}), preferisce {other_name} (sposta questa)"
                )
            }
        }
        "ai_different" => {
            format!(
                "diversa da {other_name} (dHash {dist}/64) -> MODELLO: different ({pct_tag}, {src_tag}), mantieni entrambe"
            )
        }
        "ai_error_fallback" => {
            format!(
                "ambigua con {other_name} (dHash {dist}/64) -> ERRORE MODELLO (fallback sicuro: mantieni entrambe) — {}",
                pair.reason
            )
        }
        "ambiguous_pending" => {
            format!(
                "ambigua con {other_name} (dHash {dist}/64) -> AI non eseguita (mantieni entrambe)"
            )
        }
        other => format!("{other} con {other_name} (dHash {dist}/64) -> {}", pair.reason),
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

    let _ = writeln!(out, "=== CYBERSORT DEDUP LOG ===");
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
        "Soglie dHash (su 64 bit): duplicato visivo <= {} | zona ambigua AI {}..={} | diverse > {}",
        ctx.visual_threshold,
        ctx.visual_threshold + 1,
        ctx.ambiguous_max,
        ctx.ambiguous_max
    );
    let _ = writeln!(
        out,
        "Totale file scansionati: {} | Interrotto: {}",
        ctx.report.total_scanned, ctx.report.cancelled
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
        "Stadio 2 (dHash):  {} ms | candidati={} | calcolati={} (cache={}) | err_decodifica={} | visivi={} | ambigui={}",
        s.stage2_ms,
        s.stage2_candidates,
        s.stage2_dhash_computed,
        s.stage2_cache_hits,
        s.stage2_decode_errors,
        s.stage2_visual_pairs,
        s.stage2_ambiguous_pairs
    );
    let _ = writeln!(
        out,
        "Stadio 3 (AI):     {} ms | chiamate_live={} (cache={}) | duplicate={} | burst={} | different={} | errori={}",
        s.stage3_ms,
        s.stage3_ai_evaluated,
        s.stage3_cache_hits,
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

        if let Some(notes) = per_file_notes.get(&key) {
            let _ = writeln!(
                out,
                "{}: {}  [{} · {} · dHash={}]",
                f.filename,
                notes.join(" | "),
                res_tag,
                size_tag,
                dhash_tag
            );
        } else if f.dhash.is_none() {
            let _ = writeln!(
                out,
                "{}: ERRORE decodifica (dHash non calcolato)  [{}]",
                f.filename, size_tag
            );
        } else {
            let nearest_note = match ctx.nearest_by_index.get(&idx) {
                Some(&(other_idx, dist)) => format!(
                    "immagine più vicina: {} a distanza dHash {}/64",
                    ctx.files[other_idx].filename, dist
                ),
                None => "nessun altro file confrontabile".to_string(),
            };
            let _ = writeln!(
                out,
                "{}: UNICA (nessun duplicato; {})  [{} · {} · dHash={}]",
                f.filename, nearest_note, res_tag, size_tag, dhash_tag
            );
        }
    }

    if !ctx.report.similar_pairs.is_empty() {
        let _ = writeln!(
            out,
            "\n--- DETTAGLIO COPPIE VALUTATE ({}) ---",
            ctx.report.similar_pairs.len()
        );
        for pair in &ctx.report.similar_pairs {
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
                "[{}] {} ({}, {}) <-> {} ({}, {}) | dHash={}/64 | preferred={} | cache={} | {}",
                pair.kind,
                pair.file_a.filename,
                ra,
                format_size_kb(pair.file_a.size_bytes),
                pair.file_b.filename,
                rb,
                format_size_kb(pair.file_b.size_bytes),
                pair.hamming_distance,
                pair.preferred_file,
                pair.from_cache,
                pair.reason
            );
        }
    }

    if !ctx.closest_non_matching.is_empty() {
        let _ = writeln!(
            out,
            "\n--- COPPIE PIÙ VICINE OLTRE SOGLIA (> {} bit, max {}) ---",
            ctx.ambiguous_max,
            ctx.closest_non_matching.len()
        );
        for &(ia, ib, dist) in ctx.closest_non_matching {
            let _ = writeln!(
                out,
                "{} <-> {} | distanza dHash = {}/64",
                ctx.files[ia].filename, ctx.files[ib].filename, dist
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

struct RowMatchSummary {
    idx_a: usize,
    best: Option<(usize, u8)>,
    matched: Vec<(usize, usize, u8)>,
    non_matching: Vec<(usize, usize, u8)>,
}

fn execute_stage2(
    files: &mut [ScannedFile],
    suppressed_indices: &HashSet<usize>,
    cache: &mut DedupCache,
    thresholds: (u8, u8),
    stats: &mut StageStats,
    errors: &mut Vec<String>,
) -> Stage2Output {
    let (visual_threshold, ambiguous_max) = thresholds;
    let t0 = Instant::now();

    let candidate_indices: Vec<usize> = (0..files.len())
        .filter(|idx| !suppressed_indices.contains(idx))
        .collect();
    stats.stage2_candidates = candidate_indices.len();

    compute_missing_dhashes(files, &candidate_indices, cache, stats, errors);

    let hashed_indices: Vec<usize> = candidate_indices
        .into_iter()
        .filter(|&idx| files[idx].dhash.is_some())
        .collect();

    let per_row: Vec<RowMatchSummary> = (0..hashed_indices.len())
        .into_par_iter()
        .map(|pos_a| {
            let idx_a = hashed_indices[pos_a];
            let hash_a = files[idx_a].dhash.unwrap_or(0);
            let mut best: Option<(usize, u8)> = None;
            let mut matched = Vec::new();
            let mut non_matching = Vec::new();

            for (pos_b, &idx_b) in hashed_indices.iter().enumerate() {
                if pos_b == pos_a {
                    continue;
                }
                let hash_b = files[idx_b].dhash.unwrap_or(0);
                let dist = hamming_distance(hash_a, hash_b);
                if best.is_none_or(|(_, best_d)| dist < best_d) {
                    best = Some((idx_b, dist));
                }
                if pos_b > pos_a {
                    if dist <= ambiguous_max {
                        matched.push((idx_a, idx_b, dist));
                    } else {
                        non_matching.push((idx_a, idx_b, dist));
                    }
                }
            }
            RowMatchSummary {
                idx_a,
                best,
                matched,
                non_matching,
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
        matched.extend(row.matched);
        non_matching.extend(row.non_matching);
    }

    non_matching.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));
    non_matching.truncate(15);

    let mut visual_pairs = Vec::new();
    let mut ambiguous_pairs = Vec::new();

    for (idx_a, idx_b, dist) in matched {
        if dist <= visual_threshold {
            let preferred = pick_preferred_ab(&files[idx_a], &files[idx_b]).to_string();
            visual_pairs.push(SimilarPairResult {
                id: format!("vis_{idx_a}_{idx_b}"),
                kind: "visual_duplicate".to_string(),
                hamming_distance: dist,
                file_a: files[idx_a].to_meta(),
                file_b: files[idx_b].to_meta(),
                verdict: Some(AiVerdictKind::Duplicate),
                preferred_file: preferred.clone(),
                reason: format!(
                    "Duplicato visivo ad alta confidenza (distanza dHash: {dist}/64 ≤ {visual_threshold}; migliore euristica: {preferred})."
                ),
                confidence: Some(1.0 - (f64::from(dist) / 64.0)),
                from_cache: false,
            });
        } else {
            ambiguous_pairs.push(AmbiguousPairCandidate {
                idx_a,
                idx_b,
                distance: dist,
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
        ambiguous_pairs,
        nearest_by_index,
        closest_non_matching: non_matching,
    }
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
    let ambiguous_max = req
        .ambiguous_max
        .unwrap_or(DEFAULT_AMBIGUOUS_MAX)
        .max(visual_threshold);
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
        let _ = save_dedup_cache(cache_path, &cache);
        stats.total_ms = total_t0.elapsed().as_millis() as u64;
        let report = DedupReport {
            target_dir: target_dir.to_string_lossy().to_string(),
            duplicates_dir: duplicates_dir.to_string_lossy().to_string(),
            total_scanned,
            cancelled: true,
            exact_groups,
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
                nearest_by_index: &empty_nearest,
                closest_non_matching: &[],
                visual_threshold,
                ambiguous_max,
            },
        );
        return Ok(report);
    }

    // Stage 2: Perceptual dHash (64-bit)
    emit_stage(
        &mut on_event,
        2,
        "Stadio 2 (dHash 64-bit)",
        &format!(
            "Calcolo hash percettivo su {} immagini candidate...",
            total_scanned.saturating_sub(suppressed_indices.len())
        ),
        0,
        total_scanned.saturating_sub(suppressed_indices.len()),
    );

    let stage2_out = execute_stage2(
        &mut files,
        &suppressed_indices,
        &mut cache,
        (visual_threshold, ambiguous_max),
        &mut stats,
        &mut errors,
    );
    let mut similar_pairs = stage2_out.visual_pairs;
    let ambiguous_pairs = stage2_out.ambiguous_pairs;
    let nearest_by_index = stage2_out.nearest_by_index;
    let closest_non_matching = stage2_out.closest_non_matching;

    emit_stage(
        &mut on_event,
        2,
        "Stadio 2 completato (dHash)",
        &format!(
            "{} duplicati visivi (≤{} bit), {} coppie ambigue ({}..={} bit) in coda.",
            stats.stage2_visual_pairs,
            visual_threshold,
            stats.stage2_ambiguous_pairs,
            visual_threshold + 1,
            ambiguous_max
        ),
        stats.stage2_candidates,
        stats.stage2_candidates,
    );

    let _ = save_dedup_cache(cache_path, &cache);

    // Stage 3: Decision Model Arbitration ONLY for AmbiguousPairs
    let stage3_t0 = Instant::now();
    let mut cancelled = cancel.load(Ordering::SeqCst);

    if !cancelled && !ambiguous_pairs.is_empty() {
        if !req.use_ai_arbiter {
            for (pair_idx, cand) in ambiguous_pairs.iter().enumerate() {
                let fa = &files[cand.idx_a];
                let fb = &files[cand.idx_b];
                let heuristic = pick_preferred_ab(fa, fb);
                similar_pairs.push(SimilarPairResult {
                    id: format!("amb_{pair_idx}_{}_{}", cand.idx_a, cand.idx_b),
                    kind: "ambiguous_pending".to_string(),
                    hamming_distance: cand.distance,
                    file_a: fa.to_meta(),
                    file_b: fb.to_meta(),
                    verdict: None,
                    preferred_file: "NONE".to_string(),
                    reason: format!(
                        "Coppia ambigua (dHash {} bit, arbitraggio AI disattivato; miglior stima euristica: {heuristic}).",
                        cand.distance
                    ),
                    confidence: None,
                    from_cache: false,
                });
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
                    similar_pairs.push(SimilarPairResult {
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
                    });
                    continue;
                }

                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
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
                            "ai_duplicate"
                        }
                        AiVerdictKind::BurstKeepBest => {
                            stats.stage3_bursts += 1;
                            "ai_burst_keep_best"
                        }
                        AiVerdictKind::Different => {
                            stats.stage3_different += 1;
                            "ai_different"
                        }
                    };

                    similar_pairs.push(SimilarPairResult {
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
                    });
                    continue;
                }

                match arbitrate_pair_with_ai(&client, cfg, fa, fb, cand.distance).await {
                    Ok((verdict, preferred, reason, confidence)) => {
                        stats.stage3_ai_evaluated += 1;
                        let kind = match verdict {
                            AiVerdictKind::Duplicate => {
                                stats.stage3_duplicates += 1;
                                "ai_duplicate"
                            }
                            AiVerdictKind::BurstKeepBest => {
                                stats.stage3_bursts += 1;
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

                        similar_pairs.push(SimilarPairResult {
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
                        });
                    }
                    Err(err_msg) => {
                        stats.stage3_errors += 1;
                        errors.push(format!("AI {} vs {}: {err_msg}", fa.filename, fb.filename));
                        similar_pairs.push(SimilarPairResult {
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
                        });
                    }
                }
            }
        }
    }

    stats.stage3_ms = stage3_t0.elapsed().as_millis() as u64;
    stats.total_ms = total_t0.elapsed().as_millis() as u64;
    let _ = save_dedup_cache(cache_path, &cache);

    let report = DedupReport {
        target_dir: target_dir.to_string_lossy().to_string(),
        duplicates_dir: duplicates_dir.to_string_lossy().to_string(),
        total_scanned,
        cancelled,
        exact_groups,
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
            nearest_by_index: &nearest_by_index,
            closest_non_matching: &closest_non_matching,
            visual_threshold,
            ambiguous_max,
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
    fn test_stage3_mock_systemone_arbiter_and_cache_reuse() {
        let root = std::env::temp_dir().join("smista_foto_dedup_stage3_mock_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // Construct two images whose 9x8 dHash differs by ~5 bits (inside 4..=8 ambiguous band)
        let img_a_path = root.join("burst_1.png");
        let img_b_path = root.join("burst_2.png");
        // Strictly descending -> all 1 bits on every row
        let bands_a = [240, 210, 180, 150, 120, 90, 60, 30, 10];
        let dyn_a = DynamicImage::ImageRgb8(RgbImage::from_fn(90, 80, |x, y| {
            let bx = (x / 10).min(8);
            let base = bands_a[bx as usize];
            Rgb([base, base, (y % 20) as u8])
        }));
        dyn_a.save(&img_a_path).unwrap();

        // Modify only top-5 rows of column 0->1 relationship so Hamming distance is 5 bits
        let mut dyn_b = dyn_a.to_rgb8();
        for y in 0..50u32 {
            for x in 0..20u32 {
                let v = if x < 10 { 100 } else { 245 };
                dyn_b.put_pixel(x, y, Rgb([v, v, v]));
            }
        }
        DynamicImage::ImageRgb8(dyn_b).save(&img_b_path).unwrap();

        let ha = compute_dhash_64(&open_image_any(&img_a_path).unwrap());
        let hb = compute_dhash_64(&open_image_any(&img_b_path).unwrap());
        let dist = hamming_distance(ha, hb);
        assert!(
            (4..=8).contains(&dist),
            "Expected Hamming distance in 4..=8, got {dist}"
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let call_count = Arc::new(AtomicUsize::new(0));
        let count_srv = Arc::clone(&call_count);

        let srv = std::thread::spawn(move || {
            for mut s in listener.incoming().take(1).flatten() {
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
                let body = r#"{"answers":{"verdict":{"choice":"burst_keep_best","probabilities":{"burst_keep_best":0.89,"duplicate":0.08,"different":0.03}},"preferred_file":{"choice":"B","probabilities":{"A":0.22,"B":0.78}}}}"#;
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
            ..Default::default()
        };

        let rt = tokio::runtime::Runtime::new().unwrap();

        // Run 1: must call AI server once and cache verdict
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

        assert_eq!(call_count.load(Ordering::SeqCst), 1);
        assert_eq!(r1.stats.stage3_ai_evaluated, 1);
        assert_eq!(r1.stats.stage3_bursts, 1);
        assert_eq!(r1.similar_pairs.len(), 1);
        assert_eq!(r1.similar_pairs[0].kind, "ai_burst_keep_best");
        assert_eq!(r1.similar_pairs[0].preferred_file, "B");
        assert!(!r1.similar_pairs[0].from_cache);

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

        assert_eq!(call_count.load(Ordering::SeqCst), 1);
        assert_eq!(r2.stats.stage3_cache_hits, 1);
        assert_eq!(r2.stats.stage3_ai_evaluated, 0);
        assert_eq!(r2.similar_pairs[0].preferred_file, "B");
        assert!(r2.similar_pairs[0].from_cache);

        let _ = srv.join();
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
        let p_dup = root.join("b_copy.png");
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
        assert!(log_text.contains("b_copy.png: duplicato esatto (BLAKE3) di a_canon.png"));
        assert!(log_text.contains("c_unique.png: UNICA"));
        assert!(log_text.contains("distanza dHash"));

        let _ = fs::remove_dir_all(&root);
    }
}
