use crate::config::AppConfig;
use crate::history::{append_history_entry, format_run_label, RunHistoryEntry, RunHistoryItem};
use crate::media::{decode_raw, decode_video_first_frame, decode_with_pixbuf};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Local;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Serialize)]
pub struct ScanSummary {
    pub source_exists: bool,
    pub source_inside_dest: bool,
    pub total_files: usize,
    pub valid_count: usize,
    pub ignored_count: usize,
    pub valid_files: Vec<String>,
    pub ignored_by_ext: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApiTestResult {
    pub ok: bool,
    pub status: Option<u16>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryScore {
    pub category: String,
    pub probability: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SortEvent {
    Started {
        total: usize,
    },
    PhotoStage {
        index: usize,
        total: usize,
        filename: String,
        percent: u8,
        stage: String,
        preview_data_url: Option<String>,
    },
    Processed {
        index: usize,
        total: usize,
        filename: String,
        file_path: String,
        category: String,
        probability: Option<f64>,
        is_fallback: bool,
        is_excluded: bool,
        action: String,
        top_scores: Vec<CategoryScore>,
    },
    Error {
        index: usize,
        total: usize,
        filename: String,
        file_path: String,
        message: String,
    },
    Finished {
        processed: usize,
        excluded: usize,
        errors: usize,
        cancelled: bool,
        counts: BTreeMap<String, usize>,
        history_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileKind {
    Empty,
    StandardRaster,
    HeifImage,
    RawOrTiff,
    VideoQuickTimeOrMp4,
    XmlOrPlist,
    Unknown,
}

fn sniff_file_kind(path: &Path) -> Result<FileKind, String> {
    let mut file = File::open(path).map_err(|e| format!("Impossibile leggere il file: {e}"))?;
    let mut header = [0u8; 32];
    let n = file
        .read(&mut header)
        .map_err(|e| format!("Errore lettura intestazione file: {e}"))?;
    let h = &header[..n];

    if n == 0 {
        return Ok(FileKind::Empty);
    }

    // Standard raster formats (JPEG, PNG, WEBP, BMP, GIF)
    if (n >= 3 && h[0] == 0xFF && h[1] == 0xD8 && h[2] == 0xFF)
        || (n >= 8 && &h[..8] == b"\x89PNG\r\n\x1a\n")
        || (n >= 12 && &h[..4] == b"RIFF" && &h[8..12] == b"WEBP")
        || (n >= 2 && &h[..2] == b"BM")
        || (n >= 6 && (&h[..6] == b"GIF87a" || &h[..6] == b"GIF89a"))
    {
        return Ok(FileKind::StandardRaster);
    }

    // TIFF / Apple ProRAW DNG
    if n >= 4 && matches!(&h[..4], b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+") {
        return Ok(FileKind::RawOrTiff);
    }

    // XML / Apple .AAE / binary plist metadata misnamed as image
    let trimmed = h
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .copied()
        .collect::<Vec<u8>>();
    if trimmed.starts_with(b"<?xml")
        || trimmed.starts_with(b"<!DOCTYPE")
        || trimmed.starts_with(b"<plist")
        || h.starts_with(b"bplist00")
    {
        return Ok(FileKind::XmlOrPlist);
    }

    // ISO Base Media File Format (HEIC/HEIF/AVIF vs QuickTime MOV / MP4)
    if n >= 12 && &h[4..8] == b"ftyp" {
        let brand = &h[8..12];
        let is_heif_brand = matches!(
            brand,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"mif1" | b"msf1" | b"avif" | b"avis"
        );
        if is_heif_brand {
            return Ok(FileKind::HeifImage);
        }

        if brand == b"qt  " {
            return Ok(FileKind::VideoQuickTimeOrMp4);
        }
        if matches!(brand, b"mp41" | b"mp42" | b"isom" | b"iso2" | b"M4V " | b"avc1")
            || brand.starts_with(b"3gp")
        {
            return Ok(FileKind::VideoQuickTimeOrMp4);
        }
    }

    Ok(FileKind::Unknown)
}

pub(crate) fn normalized_extensions(cfg: &AppConfig) -> HashSet<String> {
    cfg.valid_extensions
        .iter()
        .map(|ext| {
            let trimmed = ext.trim().to_lowercase();
            if trimmed.starts_with('.') {
                trimmed
            } else {
                format!(".{trimmed}")
            }
        })
        .collect()
}

pub(crate) fn file_extension_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_else(|| "(nessuna)".to_string())
}

fn collect_files(dir: &Path, recursive: bool, skip_dir: Option<&Path>, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_file() {
            out.push(path);
        } else if recursive && file_type.is_dir() {
            if let Some(skip) = skip_dir {
                if let Ok(canon) = fs::canonicalize(&path) {
                    if canon == skip {
                        continue;
                    }
                }
            }
            collect_files(&path, true, skip_dir, out);
        }
    }
}

fn is_same_or_inside(child: &Path, parent: &Path) -> bool {
    if let (Ok(c_canon), Ok(p_canon)) = (fs::canonicalize(child), fs::canonicalize(parent)) {
        return c_canon == p_canon || c_canon.starts_with(&p_canon);
    }
    child == parent || child.starts_with(parent)
}

fn paths_refer_to_same_file(src: &Path, dst: &Path) -> bool {
    if let (Ok(source), Ok(destination)) = (fs::canonicalize(src), fs::canonicalize(dst)) {
        return source == destination;
    }
    src == dst
}

pub fn scan_source_dir(cfg: &AppConfig) -> ScanSummary {
    let source = Path::new(&cfg.source_dir);
    let dest = Path::new(&cfg.dest_dir);
    let source_inside_dest = !cfg.source_dir.trim().is_empty()
        && !cfg.dest_dir.trim().is_empty()
        && is_same_or_inside(source, dest);

    if !source.exists() || !source.is_dir() {
        return ScanSummary {
            source_exists: false,
            source_inside_dest,
            total_files: 0,
            valid_count: 0,
            ignored_count: 0,
            valid_files: Vec::new(),
            ignored_by_ext: BTreeMap::new(),
        };
    }

    let valid_exts = normalized_extensions(cfg);
    let skip_dest = fs::canonicalize(dest).ok();
    let mut paths = Vec::new();
    collect_files(source, cfg.include_subfolders, skip_dest.as_deref(), &mut paths);
    paths.sort();

    let total_files = paths.len();
    let mut valid_files = Vec::new();
    let mut ignored_by_ext: BTreeMap<String, usize> = BTreeMap::new();

    for path in paths {
        let ext = file_extension_lower(&path);
        if valid_exts.contains(&ext) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                valid_files.push(name.to_string());
            }
        } else {
            *ignored_by_ext.entry(ext).or_insert(0) += 1;
        }
    }

    let valid_count = valid_files.len();
    let ignored_count = total_files.saturating_sub(valid_count);

    ScanSummary {
        source_exists: true,
        source_inside_dest,
        total_files,
        valid_count,
        ignored_count,
        valid_files,
        ignored_by_ext,
    }
}

fn read_exif(path: &Path) -> Option<exif::Exif> {
    let mut reader = BufReader::new(File::open(path).ok()?);
    exif::Reader::new().read_from_container(&mut reader).ok()
}

fn exif_orientation(data: Option<&exif::Exif>) -> u32 {
    data.and_then(|data| data.get_field(exif::Tag::Orientation, exif::In::PRIMARY))
        .and_then(|field| field.value.get_uint(0))
        .unwrap_or(1)
}

fn apply_exif_orientation(img: DynamicImage, orientation: u32) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

pub(crate) fn open_image_any(path: &Path) -> Result<DynamicImage, String> {
    match sniff_file_kind(path)? {
        FileKind::Empty => Err("File vuoto (0 byte): nessuna immagine da elaborare.".to_string()),
        FileKind::XmlOrPlist => Err(
            "File metadata Apple (.AAE/XML) con estensione errata: non è una fotografia."
                .to_string(),
        ),
        FileKind::StandardRaster | FileKind::Unknown => {
            let reader = ImageReader::open(path)
                .map_err(|e| format!("Impossibile aprire il file: {e}"))?
                .with_guessed_format()
                .map_err(|e| format!("Impossibile riconoscere il formato reale: {e}"))?;
            let img = match reader.decode() {
                Ok(img) => img,
                Err(image_error) => decode_with_pixbuf(path, false)
                    .map_err(|pixbuf_error| format!("{image_error}. {pixbuf_error}"))?,
            };
            Ok(apply_exif_orientation(img, exif_orientation(read_exif(path).as_ref())))
        }
        // The libheif loader applies transformations defined in the container.
        FileKind::HeifImage => decode_with_pixbuf(path, false).map_err(|e| {
            if std::env::var_os("FLATPAK_ID").is_some() {
                format!("{e} Verifica i codec HEIF del runtime Flatpak (Codecs Extra).")
            } else {
                format!("{e} Verifica che il pacchetto heif-gdk-pixbuf e i decoder HEIF/AVIF siano installati.")
            }
        }),
        FileKind::RawOrTiff => {
            const DNG_VERSION: exif::Tag = exif::Tag(exif::Context::Tiff, 50706);
            let exif = read_exif(path);
            let is_dng = file_extension_lower(path) == ".dng"
                || exif.as_ref().is_some_and(|data| {
                    data.get_field(DNG_VERSION, exif::In::PRIMARY).is_some()
                });
            if is_dng {
                let img = decode_raw(path)?;
                Ok(apply_exif_orientation(img, exif_orientation(exif.as_ref())))
            } else {
                // The TIFF loader compensates for rotations and flips already applied by libtiff.
                decode_with_pixbuf(path, true)
            }
        }
        FileKind::VideoQuickTimeOrMp4 => decode_video_first_frame(path),
    }
}

pub(crate) fn encode_jpeg_data_url(
    img: &DynamicImage,
    max_size: u32,
    jpeg_quality: u8,
) -> Result<(DynamicImage, String), String> {
    let max_dim = max_size.max(64);
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.resize(max_dim, max_dim, FilterType::Triangle)
    } else {
        img.clone()
    };

    let rgb = resized.to_rgb8();
    let mut buf = Vec::new();
    let quality = jpeg_quality.clamp(10, 100);
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality);
    encoder
        .encode_image(&rgb)
        .map_err(|e| format!("Errore codifica JPEG: {e}"))?;

    let b64 = BASE64.encode(buf);
    Ok((resized, format!("data:image/jpeg;base64,{b64}")))
}

pub fn prepare_image_data_url(
    path: &Path,
    max_size: u32,
    jpeg_quality: u8,
) -> Result<String, String> {
    let img = open_image_any(path)?;
    let (_, data_url) = encode_jpeg_data_url(&img, max_size, jpeg_quality)?;
    Ok(data_url)
}

pub fn prepare_image_with_preview(
    path: &Path,
    max_size: u32,
    jpeg_quality: u8,
) -> Result<(String, String), String> {
    let img = open_image_any(path)?;
    let (resized, ai_data_url) = encode_jpeg_data_url(&img, max_size, jpeg_quality)?;
    let (_, preview_data_url) = encode_jpeg_data_url(&resized, 192, 65)?;
    Ok((ai_data_url, preview_data_url))
}

fn build_payload(cfg: &AppConfig, data_url: String) -> Value {
    let mut criteria = Map::new();
    for cat in &cfg.categories {
        criteria.insert(
            cat.name.trim().to_string(),
            Value::String(cat.description.trim().to_string()),
        );
    }

    json!({
        "model": cfg.model.trim(),
        "state": cfg.state_prompt.trim(),
        "images": [data_url],
        "questions": {
            "categoria": {
                "type": "choice",
                "instructions": cfg.instructions_prompt.trim(),
                "criteria": criteria
            }
        }
    })
}

fn extract_top_scores(risposta: &Value, choice: &str, choice_prob: f64) -> Vec<CategoryScore> {
    let mut scores: Vec<CategoryScore> = risposta
        .get("probabilities")
        .and_then(|p| p.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| {
                    v.as_f64().map(|prob| CategoryScore {
                        category: k.clone(),
                        probability: prob,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    if scores.is_empty() {
        scores.push(CategoryScore {
            category: choice.to_string(),
            probability: choice_prob,
        });
        return scores;
    }

    scores.sort_by(|a, b| {
        b.probability
            .partial_cmp(&a.probability)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.category.cmp(&b.category))
    });
    scores.truncate(3);
    scores
}

async fn classify_data_url(
    client: &reqwest::Client,
    cfg: &AppConfig,
    data_url: String,
) -> Result<(String, f64, bool, Vec<CategoryScore>), String> {
    let payload = build_payload(cfg, data_url);

    let mut req = client
        .post(cfg.api_url.trim())
        .header("Content-Type", "application/json")
        .json(&payload);

    if !cfg.api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", cfg.api_key.trim()));
    }

    let resp = req
        .send()
        .await
        .map_err(|e| format!("Errore richiesta HTTP: {e}"))?;

    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {}: {}", status.as_u16(), body));
    }

    let json_resp: Value = resp
        .json()
        .await
        .map_err(|e| format!("Risposta JSON non valida: {e}"))?;

    let risposta = json_resp
        .get("answers")
        .and_then(|a| a.get("categoria"))
        .ok_or_else(|| "Campo 'answers.categoria' mancante nella risposta API.".to_string())?;

    let scelta = risposta
        .get("choice")
        .and_then(|c| c.as_str())
        .ok_or_else(|| "Campo 'choice' mancante nella risposta API.".to_string())?
        .to_string();

    let prob = risposta
        .get("probabilities")
        .and_then(|p| p.get(&scelta))
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);

    let top_scores = extract_top_scores(risposta, &scelta, prob);

    if prob >= cfg.threshold {
        Ok((scelta, prob, false, top_scores))
    } else {
        Ok((cfg.fallback_folder.trim().to_string(), prob, true, top_scores))
    }
}

async fn classify_image(
    app: &AppHandle,
    client: &reqwest::Client,
    cfg: &AppConfig,
    path: &Path,
    index: usize,
    total: usize,
    filename: &str,
) -> Result<(String, f64, bool, Vec<CategoryScore>), String> {
    let _ = app.emit(
        "sort-event",
        SortEvent::PhotoStage {
            index,
            total,
            filename: filename.to_string(),
            percent: 15,
            stage: "Decodifica e ridimensionamento immagine...".to_string(),
            preview_data_url: None,
        },
    );

    let path_owned = path.to_path_buf();
    let max_size = cfg.max_size;
    let quality = cfg.jpeg_quality;

    let (data_url, preview_data_url) = tokio::task::spawn_blocking(move || {
        prepare_image_with_preview(&path_owned, max_size, quality)
    })
    .await
    .map_err(|e| format!("Errore thread elaborazione immagine: {e}"))??;

    let _ = app.emit(
        "sort-event",
        SortEvent::PhotoStage {
            index,
            total,
            filename: filename.to_string(),
            percent: 45,
            stage: "Classificazione AI in corso...".to_string(),
            preview_data_url: Some(preview_data_url),
        },
    );

    classify_data_url(client, cfg, data_url).await
}

fn resolve_dest_path(
    target_dir: &Path,
    filename: &str,
    source: &Path,
    used_in_run: &mut HashSet<PathBuf>,
) -> Result<PathBuf, String> {
    let initial = target_dir.join(filename);
    if paths_refer_to_same_file(source, &initial) {
        return Ok(initial);
    }

    let path = Path::new(filename);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());
    let suffixes = (2..10_000u32).map(|suffix| {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
            _ => format!("{stem}_{suffix}"),
        };
        target_dir.join(name)
    });

    for candidate in std::iter::once(initial).chain(suffixes) {
        if used_in_run.contains(&candidate) {
            continue;
        }
        match fs::symlink_metadata(&candidate) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                used_in_run.insert(candidate.clone());
                return Ok(candidate);
            }
            Err(e) => {
                return Err(format!("Impossibile verificare '{}': {e}", candidate.display()));
            }
            Ok(_) => {}
        }
    }

    Err(format!("Impossibile trovare un nome libero per '{filename}'."))
}

fn copy_to_new_file(src: &Path, dst: &Path, sync: bool) -> io::Result<()> {
    let mut source = File::open(src)?;
    let permissions = source.metadata()?.permissions();
    let mut dest = File::options().write(true).create_new(true).open(dst)?;

    let result = (|| {
        io::copy(&mut source, &mut dest)?;
        dest.set_permissions(permissions)?;
        if sync {
            dest.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        drop(dest);
        let _ = fs::remove_file(dst);
    }
    result
}

/// Returns false when source and destination already refer to the same path.
fn copy_or_move_file(src: &Path, dst: &Path, action: &str) -> Result<bool, String> {
    let metadata = fs::symlink_metadata(src)
        .map_err(|e| format!("Impossibile leggere '{}': {e}", src.display()))?;
    if !metadata.is_file() {
        return Err(format!("Il percorso '{}' non è un file regolare.", src.display()));
    }
    if paths_refer_to_same_file(src, dst) {
        return Ok(false);
    }

    let moving = action == "move";
    // A hard link reserves an unused name on the same filesystem without overwriting.
    // Other filesystems can safely use the exclusive copy path.
    if !moving || fs::hard_link(src, dst).is_err() {
        copy_to_new_file(src, dst, moving).map_err(|e| format!("Errore copia file: {e}"))?;
    }
    if moving {
        fs::remove_file(src)
            .map_err(|e| format!("Salvato ma impossibile rimuovere l'originale: {e}"))?;
    }
    Ok(true)
}

pub(crate) fn save_file_in_folder(
    src: &Path,
    dir: &Path,
    filename: &str,
    action: &str,
    used: &mut HashSet<PathBuf>,
) -> Result<(PathBuf, bool), String> {
    let dst = resolve_dest_path(dir, filename, src, used)?;
    let changed = copy_or_move_file(src, &dst, action)?;
    Ok((dst, changed))
}

pub async fn test_api_endpoint(cfg: &AppConfig) -> ApiTestResult {
    let url = cfg.api_url.trim();
    if url.is_empty() {
        return ApiTestResult {
            ok: false,
            status: None,
            message: "URL API vuoto.".to_string(),
        };
    }

    let client = match reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(cfg.timeout_secs.max(5)))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return ApiTestResult {
                ok: false,
                status: None,
                message: format!("Errore client HTTP: {e}"),
            }
        }
    };

    // The classification endpoint only accepts POST, so a plain GET always returns 404.
    // Run a real end-to-end classification with a tiny synthetic image instead.
    let data_url = match make_test_image_data_url() {
        Ok(d) => d,
        Err(e) => {
            return ApiTestResult {
                ok: false,
                status: None,
                message: e,
            }
        }
    };

    let mut req = client
        .post(url)
        .header("Content-Type", "application/json")
        .json(&build_payload(cfg, data_url));
    if !cfg.api_key.trim().is_empty() {
        req = req.header("Authorization", format!("Bearer {}", cfg.api_key.trim()));
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            let reason = if e.is_timeout() {
                format!("nessuna risposta entro {}s (modello lento o bloccato)", cfg.timeout_secs)
            } else {
                e.to_string()
            };
            return ApiTestResult {
                ok: false,
                status: None,
                message: format!("Server non raggiungibile: {reason}"),
            };
        }
    };

    let code = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let snippet: String = body.chars().take(200).collect();

    let (ok, message) = match code {
        200..=299 => match serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.pointer("/answers/categoria/choice").cloned())
            .and_then(|c| c.as_str().map(str::to_string))
        {
            Some(choice) => (
                true,
                format!("Endpoint funzionante: il modello ha risposto (immagine di prova → '{choice}')."),
            ),
            None => (
                false,
                format!("HTTP {code} ma risposta senza 'answers.categoria.choice': {snippet}"),
            ),
        },
        401 | 403 => (
            false,
            format!("HTTP {code}: API Key mancante o non valida."),
        ),
        404 => (
            false,
            "HTTP 404: server attivo ma percorso errato. Controlla la parte finale dell'URL (es. /v1/systemone).".to_string(),
        ),
        405 => (
            false,
            "HTTP 405: il percorso esiste ma non accetta POST. Controlla l'URL.".to_string(),
        ),
        422 | 400 => (
            false,
            format!("HTTP {code}: endpoint trovato ma ha rifiutato la richiesta di prova: {snippet}"),
        ),
        _ => (false, format!("HTTP {code}: {snippet}")),
    };

    ApiTestResult {
        ok,
        status: Some(code),
        message,
    }
}

fn make_test_image_data_url() -> Result<String, String> {
    let img = RgbImage::from_fn(64, 64, |x, y| image::Rgb([(x * 4) as u8, (y * 4) as u8, 128]));
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, 80)
        .encode_image(&img)
        .map_err(|e| format!("Errore creazione immagine di prova: {e}"))?;
    Ok(format!("data:image/jpeg;base64,{}", BASE64.encode(buf)))
}

fn partition_source_files(
    source: &Path,
    dest: &Path,
    cfg: &AppConfig,
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let valid_exts = normalized_extensions(cfg);
    let skip_dest = fs::canonicalize(dest).ok();
    let mut all_paths = Vec::new();
    collect_files(
        source,
        cfg.include_subfolders,
        skip_dest.as_deref(),
        &mut all_paths,
    );
    all_paths.sort();

    let mut valid_files = Vec::new();
    let mut ignored_files = Vec::new();
    for path in all_paths {
        if valid_exts.contains(&file_extension_lower(&path)) {
            valid_files.push(path);
        } else {
            ignored_files.push(path);
        }
    }
    (valid_files, ignored_files)
}

pub async fn run_sorting_job(
    app: AppHandle,
    cfg: AppConfig,
    history_path: PathBuf,
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
) {
    let _guard = RunningGuard(running);

    let source = Path::new(&cfg.source_dir);
    let dest = Path::new(&cfg.dest_dir);

    if !source.exists() || !source.is_dir() {
        let _ = app.emit(
            "sort-event",
            SortEvent::Error {
                index: 0,
                total: 0,
                filename: cfg.source_dir.clone(),
                file_path: cfg.source_dir.clone(),
                message: "La cartella sorgente non esiste.".to_string(),
            },
        );
        let _ = app.emit(
            "sort-event",
            SortEvent::Finished {
                processed: 0,
                excluded: 0,
                errors: 1,
                cancelled: false,
                counts: BTreeMap::new(),
                history_id: None,
            },
        );
        return;
    }

    // Create category folders + fallback folder + esclusi folder
    let mut folders: Vec<String> = cfg
        .categories
        .iter()
        .map(|c| c.name.trim().to_string())
        .collect();
    folders.push(cfg.fallback_folder.trim().to_string());
    folders.push("esclusi".to_string());

    for folder in &folders {
        if let Err(e) = fs::create_dir_all(dest.join(folder)) {
            let _ = app.emit(
                "sort-event",
                SortEvent::Error {
                    index: 0,
                    total: 0,
                    filename: folder.clone(),
                    file_path: dest.join(folder).to_string_lossy().to_string(),
                    message: format!("Impossibile creare la cartella di destinazione: {e}"),
                },
            );
            let _ = app.emit(
                "sort-event",
                SortEvent::Finished {
                    processed: 0,
                    excluded: 0,
                    errors: 1,
                    cancelled: false,
                    counts: BTreeMap::new(),
                    history_id: None,
                },
            );
            return;
        }
    }

    let (files, ignored_files) = partition_source_files(source, dest, &cfg);
    let total = files.len() + ignored_files.len();
    let _ = app.emit("sort-event", SortEvent::Started { total });

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(cfg.timeout_secs.max(5)))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = app.emit(
                "sort-event",
                SortEvent::Error {
                    index: 0,
                    total,
                    filename: "HTTP Client".to_string(),
                    file_path: String::new(),
                    message: format!("Errore inizializzazione HTTP client: {e}"),
                },
            );
            let _ = app.emit(
                "sort-event",
                SortEvent::Finished {
                    processed: 0,
                    excluded: 0,
                    errors: 1,
                    cancelled: false,
                    counts: BTreeMap::new(),
                    history_id: None,
                },
            );
            return;
        }
    };

    let mut processed = 0usize;
    let mut excluded = 0usize;
    let mut errors = 0usize;
    let mut cancelled = false;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut used_dest_paths: HashSet<PathBuf> = HashSet::new();
    let mut history_items: Vec<RunHistoryItem> = Vec::new();

    for (idx, file_path) in files.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }

        let index = idx + 1;
        let filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        match classify_image(&app, &client, &cfg, file_path, index, total, &filename).await {
            Ok((category, probability, is_fallback, top_scores)) => {
                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
                }

                let _ = app.emit(
                    "sort-event",
                    SortEvent::PhotoStage {
                        index,
                        total,
                        filename: filename.clone(),
                        percent: 85,
                        stage: format!(
                            "Salvataggio in '{}' ({:.0}%)...",
                            category,
                            probability * 100.0
                        ),
                        preview_data_url: None,
                    },
                );

                let target_dir = dest.join(&category);
                let _ = fs::create_dir_all(&target_dir);
                match save_file_in_folder(
                    file_path,
                    &target_dir,
                    &filename,
                    cfg.action.as_str(),
                    &mut used_dest_paths,
                ) {
                    Ok((dst_path, moved_or_copied)) => {
                        processed += 1;
                        *counts.entry(category.clone()).or_insert(0) += 1;
                        let stage_msg = if moved_or_copied {
                            format!("Completata → {} ({:.0}%)", category, probability * 100.0)
                        } else {
                            format!(
                                "Già in '{}' ({:.0}%) — mantenuta sul posto",
                                category,
                                probability * 100.0
                            )
                        };
                        let action_label = if moved_or_copied {
                            cfg.action.clone()
                        } else {
                            "in_place".to_string()
                        };
                        let dst_str = dst_path.to_string_lossy().to_string();
                        history_items.push(RunHistoryItem {
                            index,
                            filename: filename.clone(),
                            file_path: dst_str.clone(),
                            category: category.clone(),
                            probability: Some(probability),
                            status: if is_fallback {
                                "fallback".to_string()
                            } else {
                                "ok".to_string()
                            },
                            action: action_label.clone(),
                            message: None,
                            top_scores: top_scores.clone(),
                        });
                        let _ = app.emit(
                            "sort-event",
                            SortEvent::PhotoStage {
                                index,
                                total,
                                filename: filename.clone(),
                                percent: 100,
                                stage: stage_msg,
                                preview_data_url: None,
                            },
                        );
                        let _ = app.emit(
                            "sort-event",
                            SortEvent::Processed {
                                index,
                                total,
                                filename,
                                file_path: dst_str,
                                category,
                                probability: Some(probability),
                                is_fallback,
                                is_excluded: false,
                                action: action_label,
                                top_scores,
                            },
                        );
                    }
                    Err(e) => {
                        errors += 1;
                        let src_str = file_path.to_string_lossy().to_string();
                        history_items.push(RunHistoryItem {
                            index,
                            filename: filename.clone(),
                            file_path: src_str.clone(),
                            category: "ERRORE".to_string(),
                            probability: None,
                            status: "error".to_string(),
                            action: "error".to_string(),
                            message: Some(e.clone()),
                            top_scores: Vec::new(),
                        });
                        let _ = app.emit(
                            "sort-event",
                            SortEvent::Error {
                                index,
                                total,
                                filename,
                                file_path: src_str,
                                message: e,
                            },
                        );
                    }
                }
            }
            Err(e) => {
                errors += 1;
                let src_str = file_path.to_string_lossy().to_string();
                history_items.push(RunHistoryItem {
                    index,
                    filename: filename.clone(),
                    file_path: src_str.clone(),
                    category: "ERRORE".to_string(),
                    probability: None,
                    status: "error".to_string(),
                    action: "error".to_string(),
                    message: Some(e.clone()),
                    top_scores: Vec::new(),
                });
                let _ = app.emit(
                    "sort-event",
                    SortEvent::Error {
                        index,
                        total,
                        filename,
                        file_path: src_str,
                        message: e,
                    },
                );
            }
        }
    }

    // Move/copy files with ignored extensions into dest/esclusi
    if !cancelled {
        let esclusi_dir = dest.join("esclusi");
        let _ = fs::create_dir_all(&esclusi_dir);

        for (offset, file_path) in ignored_files.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }

            let index = files.len() + offset + 1;
            let filename = file_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();

            let _ = app.emit(
                "sort-event",
                SortEvent::PhotoStage {
                    index,
                    total,
                    filename: filename.clone(),
                    percent: 50,
                    stage: "Estensione ignorata → salvataggio in 'esclusi'...".to_string(),
                    preview_data_url: None,
                },
            );

            match save_file_in_folder(
                file_path,
                &esclusi_dir,
                &filename,
                cfg.action.as_str(),
                &mut used_dest_paths,
            ) {
                Ok((dst_path, moved_or_copied)) => {
                    excluded += 1;
                    *counts.entry("esclusi".to_string()).or_insert(0) += 1;
                    let action_label = if moved_or_copied {
                        cfg.action.clone()
                    } else {
                        "in_place".to_string()
                    };
                    let stage_msg = if moved_or_copied {
                        "Escluso → 'esclusi'".to_string()
                    } else {
                        "Già in 'esclusi' — mantenuto sul posto".to_string()
                    };
                    let dst_str = dst_path.to_string_lossy().to_string();
                    history_items.push(RunHistoryItem {
                        index,
                        filename: filename.clone(),
                        file_path: dst_str.clone(),
                        category: "esclusi".to_string(),
                        probability: None,
                        status: "excluded".to_string(),
                        action: action_label.clone(),
                        message: None,
                        top_scores: Vec::new(),
                    });
                    let _ = app.emit(
                        "sort-event",
                        SortEvent::PhotoStage {
                            index,
                            total,
                            filename: filename.clone(),
                            percent: 100,
                            stage: stage_msg,
                            preview_data_url: None,
                        },
                    );
                    let _ = app.emit(
                        "sort-event",
                        SortEvent::Processed {
                            index,
                            total,
                            filename,
                            file_path: dst_str,
                            category: "esclusi".to_string(),
                            probability: None,
                            is_fallback: false,
                            is_excluded: true,
                            action: action_label,
                            top_scores: Vec::new(),
                        },
                    );
                }
                Err(e) => {
                    errors += 1;
                    let src_str = file_path.to_string_lossy().to_string();
                    history_items.push(RunHistoryItem {
                        index,
                        filename: filename.clone(),
                        file_path: src_str.clone(),
                        category: "ERRORE".to_string(),
                        probability: None,
                        status: "error".to_string(),
                        action: "error".to_string(),
                        message: Some(e.clone()),
                        top_scores: Vec::new(),
                    });
                    let _ = app.emit(
                        "sort-event",
                        SortEvent::Error {
                            index,
                            total,
                            filename,
                            file_path: src_str,
                            message: e,
                        },
                    );
                }
            }
        }
    }

    let history_id = if total > 0 || errors > 0 {
        let now = Local::now();
        let id = format!("run_{}", now.timestamp_millis());
        let entry = RunHistoryEntry {
            id: id.clone(),
            label: format_run_label(&cfg.source_dir, now),
            source_dir: cfg.source_dir.clone(),
            dest_dir: cfg.dest_dir.clone(),
            action: cfg.action.clone(),
            processed,
            excluded,
            errors,
            cancelled,
            counts: counts.clone(),
            items: history_items,
        };
        if append_history_entry(&history_path, entry, 50).is_ok() {
            Some(id)
        } else {
            None
        }
    } else {
        None
    };

    let _ = app.emit(
        "sort-event",
        SortEvent::Finished {
            processed,
            excluded,
            errors,
            cancelled,
            counts,
            history_id,
        },
    );
}

struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn test_sniff_file_kinds() {
        let dir = std::env::temp_dir().join("smista_foto_sniff_tests");
        let _ = fs::create_dir_all(&dir);

        let p_empty = dir.join("empty.heic");
        fs::write(&p_empty, b"").unwrap();
        assert_eq!(sniff_file_kind(&p_empty).unwrap(), FileKind::Empty);

        let p_jpg = dir.join("misnamed.heic");
        fs::write(&p_jpg, [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10]).unwrap();
        assert_eq!(sniff_file_kind(&p_jpg).unwrap(), FileKind::StandardRaster);

        let p_heic = dir.join("real.heic");
        fs::write(&p_heic, b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00").unwrap();
        assert_eq!(sniff_file_kind(&p_heic).unwrap(), FileKind::HeifImage);

        let p_qt = dir.join("livephoto.heic");
        fs::write(&p_qt, b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00").unwrap();
        assert_eq!(
            sniff_file_kind(&p_qt).unwrap(),
            FileKind::VideoQuickTimeOrMp4
        );

        let p_xml = dir.join("aae.heic");
        fs::write(&p_xml, b"<?xml version=\"1.0\"?><plist/>").unwrap();
        assert_eq!(sniff_file_kind(&p_xml).unwrap(), FileKind::XmlOrPlist);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_scan_recursive_skips_dest_dir() {
        let root = std::env::temp_dir().join("smista_foto_scan_test");
        let _ = fs::remove_dir_all(&root);
        let sub = root.join("sub");
        let dest = root.join("divise");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&dest).unwrap();

        fs::write(root.join("a.jpg"), b"x").unwrap();
        fs::write(sub.join("b.heic"), b"x").unwrap();
        fs::write(sub.join("c.aae"), b"x").unwrap();
        fs::write(dest.join("already_sorted.jpg"), b"x").unwrap();
        std::os::unix::fs::symlink(&root, sub.join("cycle")).unwrap();

        let mut cfg = AppConfig {
            source_dir: root.to_string_lossy().to_string(),
            dest_dir: dest.to_string_lossy().to_string(),
            include_subfolders: false,
            ..Default::default()
        };

        let flat = scan_source_dir(&cfg);
        assert_eq!(flat.valid_count, 1);
        assert_eq!(flat.ignored_count, 0);
        assert!(!flat.source_inside_dest);

        cfg.include_subfolders = true;
        let rec = scan_source_dir(&cfg);
        assert_eq!(rec.valid_count, 2); // a.jpg + b.heic, skipping dest/already_sorted.jpg
        assert_eq!(rec.ignored_count, 1); // c.aae
        assert!(!rec.source_inside_dest);

        let da_rivedere = dest.join("da_rivedere");
        fs::create_dir_all(&da_rivedere).unwrap();
        cfg.source_dir = da_rivedere.to_string_lossy().to_string();
        let nested = scan_source_dir(&cfg);
        assert!(nested.source_inside_dest);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_resolve_dest_path_collision_and_copy_move() {
        let dir = std::env::temp_dir().join("smista_foto_dest_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let existing = dir.join("IMG_001.JPG");
        let src = dir.join("orig.jpg");
        fs::write(&existing, b"existing").unwrap();
        fs::write(&src, b"hello").unwrap();

        let mut used = HashSet::new();
        let p1 = resolve_dest_path(&dir, "IMG_001.JPG", &src, &mut used).unwrap();
        let p2 = resolve_dest_path(&dir, "IMG_001.JPG", &src, &mut used).unwrap();
        assert_eq!(p1.file_name().unwrap(), "IMG_001_2.JPG");
        assert_eq!(p2.file_name().unwrap(), "IMG_001_3.JPG");
        assert!(copy_or_move_file(&src, &existing, "copy").is_err());
        assert!(copy_or_move_file(&src, &existing, "move").is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
        assert_eq!(fs::read(&src).unwrap(), b"hello");
        let copied = dir.join("copied.jpg");
        assert!(copy_or_move_file(&src, &copied, "copy").unwrap());
        assert!(src.exists());
        assert!(copied.exists());

        let moved = dir.join("moved.jpg");
        assert!(copy_or_move_file(&src, &moved, "move").unwrap());
        assert!(!src.exists());
        assert!(moved.exists());

        // Self-copy and self-move must be treated as safe no-op (Ok(false)), preserving file & contents
        assert!(!copy_or_move_file(&moved, &moved, "copy").unwrap());
        assert!(!copy_or_move_file(&moved, &moved, "move").unwrap());
        assert!(moved.exists());
        assert_eq!(fs::read(&moved).unwrap(), b"hello");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "richiede campioni reali e i codec Linux"]
    fn test_linux_media_fixtures() {
        let root = PathBuf::from(
            std::env::var_os("CYBERSORT_MEDIA_FIXTURES")
                .expect("Imposta CYBERSORT_MEDIA_FIXTURES sulla cartella dei campioni."),
        );
        for filename in ["photo.heic", "photo.avif", "photo.tiff", "photo.dng", "live.heic"] {
            let path = root.join(filename);
            let img = open_image_any(&path)
                .unwrap_or_else(|e| panic!("Decodifica fallita per {}: {e}", path.display()));
            assert!(img.width() > 0 && img.height() > 0, "{}", path.display());
            let (_, url) = encode_jpeg_data_url(&img, 768, 85).unwrap();
            assert!(url.starts_with("data:image/jpeg;base64,"));
        }
    }

    #[test]
    fn test_mock_api_classification_and_threshold() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();

            // Spawn tiny HTTP server handling 2 sequential requests
            let server = std::thread::spawn(move || {
                let responses = [
                    r#"{"answers":{"categoria":{"choice":"softair","probabilities":{"softair":0.92,"persone":0.05,"altro":0.02,"macchine":0.01}}}}"#,
                    r#"{"answers":{"categoria":{"choice":"persone","probabilities":{"persone":0.42,"softair":0.31,"altro":0.18,"macchine":0.09}}}}"#,
                ];
                for body in responses {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut req_buf = [0u8; 4096];
                    let _ = stream.read(&mut req_buf);
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });

            let cfg = AppConfig {
                api_url: format!("http://127.0.0.1:{port}/v1/systemone"),
                threshold: 0.60,
                ..Default::default()
            };

            let client = reqwest::Client::new();

            // 1. High confidence -> softair + top 3 sorted descending
            let (cat1, prob1, fb1, top1) = classify_data_url(&client, &cfg, "data:image/jpeg;base64,AA==".to_string())
                .await
                .expect("first classification should succeed");
            assert_eq!(cat1, "softair");
            assert!((prob1 - 0.92).abs() < 1e-6);
            assert!(!fb1);
            assert_eq!(top1.len(), 3);
            assert_eq!(top1[0].category, "softair");
            assert_eq!(top1[1].category, "persone");
            assert_eq!(top1[2].category, "altro");

            // 2. Below threshold -> fallback da_rivedere + top 3 preserved
            let (cat2, prob2, fb2, top2) = classify_data_url(&client, &cfg, "data:image/jpeg;base64,AA==".to_string())
                .await
                .expect("second classification should succeed");
            assert_eq!(cat2, "da_rivedere");
            assert!((prob2 - 0.42).abs() < 1e-6);
            assert!(fb2);
            assert_eq!(top2.len(), 3);
            assert_eq!(top2[0].category, "persone");
            assert_eq!(top2[1].category, "softair");
            assert_eq!(top2[2].category, "altro");

            server.join().unwrap();
        });
    }

    #[test]
    fn test_payload_preserves_custom_category_order() {
        use crate::config::CategoryItem;
        let cfg = AppConfig {
            categories: vec![
                CategoryItem { name: "zeta".into(), description: "z".into() },
                CategoryItem { name: "alfa".into(), description: "a".into() },
                CategoryItem { name: "mid".into(), description: "m".into() },
            ],
            ..Default::default()
        };
        let payload = build_payload(&cfg, "data:image/jpeg;base64,AA==".to_string());
        let serialized = serde_json::to_string(&payload).unwrap();
        let pos_z = serialized.find("\"zeta\"").unwrap();
        let pos_a = serialized.find("\"alfa\"").unwrap();
        let pos_m = serialized.find("\"mid\"").unwrap();
        assert!(pos_z < pos_a && pos_a < pos_m, "Order not preserved in {serialized}");
    }

    #[test]
    fn test_partition_source_files_separates_ignored_for_esclusi() {
        let root = std::env::temp_dir().join("smista_foto_partition_test");
        let _ = fs::remove_dir_all(&root);
        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::write(root.join("photo.jpg"), b"x").unwrap();
        fs::write(root.join("clip.mov"), b"x").unwrap();
        fs::write(root.join("meta.aae"), b"x").unwrap();

        let cfg = AppConfig {
            source_dir: root.to_string_lossy().to_string(),
            dest_dir: dest.to_string_lossy().to_string(),
            include_subfolders: false,
            ..Default::default()
        };

        let (valid, ignored) = partition_source_files(&root, &dest, &cfg);
        assert_eq!(valid.len(), 1);
        assert_eq!(ignored.len(), 2);
        assert_eq!(valid[0].file_name().unwrap(), "photo.jpg");

        let _ = fs::remove_dir_all(&root);
    }

    fn spawn_mock_server(status_line: &'static str, body: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = [0u8; 8192];
            let _ = stream.read(&mut req_buf);
            let reply = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        });
        port
    }

    #[test]
    fn test_api_endpoint_reports_real_status() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let cases = [
                ("200 OK", r#"{"answers":{"categoria":{"choice":"altro"}}}"#, true, "altro"),
                ("404 Not Found", "", false, "percorso errato"),
                ("401 Unauthorized", "", false, "API Key"),
                ("200 OK", r#"{"foo":1}"#, false, "senza 'answers"),
            ];
            for (status, body, expect_ok, expect_msg) in cases {
                let port = spawn_mock_server(status, body);
                let cfg = AppConfig {
                    api_url: format!("http://127.0.0.1:{port}/v1/systemone"),
                    ..Default::default()
                };
                let res = test_api_endpoint(&cfg).await;
                assert_eq!(res.ok, expect_ok, "{status}: {}", res.message);
                assert!(res.message.contains(expect_msg), "{status}: {}", res.message);
            }

            // Nothing listening -> not reachable
            let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let cfg = AppConfig {
                api_url: format!("http://127.0.0.1:{port}/v1/systemone"),
                ..Default::default()
            };
            let res = test_api_endpoint(&cfg).await;
            assert!(!res.ok);
            assert!(res.message.contains("non raggiungibile"));
        });
    }
}
