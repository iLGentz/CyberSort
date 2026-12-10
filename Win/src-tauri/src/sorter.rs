use crate::config::AppConfig;
use crate::history::{append_history_entry, format_run_label, RunHistoryEntry, RunHistoryItem};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Local;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read};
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
    VideoQuickTimeOrMp4(&'static str),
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
    if n >= 4 && (&h[..4] == b"II*\0" || &h[..4] == b"MM\0*") {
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
            return Ok(FileKind::VideoQuickTimeOrMp4("video/quicktime"));
        }
        if matches!(brand, b"mp41" | b"mp42" | b"isom" | b"iso2" | b"M4V " | b"avc1")
            || brand.starts_with(b"3gp")
        {
            return Ok(FileKind::VideoQuickTimeOrMp4("video/mp4"));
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
        let path = entry.path();
        if path.is_file() {
            out.push(path);
        } else if recursive && path.is_dir() {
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
    #[cfg(target_os = "windows")]
    {
        let c = child
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase();
        let p = parent
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_lowercase();
        !p.is_empty() && (c == p || c.starts_with(&format!("{p}\\")) || c.starts_with(&format!("{p}/")))
    }
    #[cfg(not(target_os = "windows"))]
    {
        child == parent || child.starts_with(parent)
    }
}

fn paths_refer_to_same_file(src: &Path, dst: &Path) -> bool {
    if let (Ok(s_canon), Ok(d_canon)) = (fs::canonicalize(src), fs::canonicalize(dst)) {
        return s_canon == d_canon;
    }
    #[cfg(target_os = "windows")]
    {
        src.to_string_lossy()
            .eq_ignore_ascii_case(&dst.to_string_lossy())
    }
    #[cfg(not(target_os = "windows"))]
    {
        src == dst
    }
}

pub fn scan_source_dir(cfg: &AppConfig) -> ScanSummary {
    let source = Path::new(cfg.source_dir.trim());
    let dest = Path::new(cfg.dest_dir.trim());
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

fn read_exif_orientation(path: &Path) -> u32 {
    let Ok(file) = File::open(path) else {
        return 1;
    };
    let mut reader = BufReader::new(file);
    let Ok(exif) = exif::Reader::new().read_from_container(&mut reader) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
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

#[cfg(target_os = "windows")]
fn decode_with_wic(path: &Path) -> Result<DynamicImage, String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{GENERIC_READ, RPC_E_CHANGED_MODE};
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(format!("Inizializzazione COM fallita: {hr:?}"));
        }
        let should_uninit = hr.is_ok();

        let result = (|| -> Result<DynamicImage, String> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory non disponibile: {e}"))?;

            let wide_path = HSTRING::from(path.as_os_str());
            let decoder = factory
                .CreateDecoderFromFilename(
                    &wide_path,
                    None,
                    GENERIC_READ,
                    WICDecodeMetadataCacheOnDemand,
                )
                .map_err(|e| {
                    format!(
                        "WIC non riesce ad aprire il file (verifica 'HEIF Image Extensions' su Windows): {e}"
                    )
                })?;

            let frame = decoder
                .GetFrame(0)
                .map_err(|e| format!("Impossibile leggere il frame dell'immagine: {e}"))?;

            let converter = factory
                .CreateFormatConverter()
                .map_err(|e| format!("Impossibile creare WIC converter: {e}"))?;

            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat24bppRGB,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeMedianCut,
                )
                .map_err(|e| format!("Errore conversione formato RGB in WIC: {e}"))?;

            let mut width = 0u32;
            let mut height = 0u32;
            converter
                .GetSize(&mut width, &mut height)
                .map_err(|e| format!("Impossibile leggere dimensioni immagine: {e}"))?;

            if width == 0 || height == 0 {
                return Err("Immagine con dimensioni nulle.".to_string());
            }

            let stride = width
                .checked_mul(3)
                .ok_or_else(|| "Dimensioni immagine fuori limite.".to_string())?;
            let buf_len = (stride as usize)
                .checked_mul(height as usize)
                .ok_or_else(|| "Buffer immagine fuori limite.".to_string())?;
            let mut pixels = vec![0u8; buf_len];

            converter
                .CopyPixels(std::ptr::null(), stride, &mut pixels)
                .map_err(|e| format!("Errore lettura pixel da WIC: {e}"))?;

            let rgb = RgbImage::from_raw(width, height, pixels)
                .ok_or_else(|| "Errore creazione buffer RGB.".to_string())?;
            Ok(DynamicImage::ImageRgb8(rgb))
        })();

        if should_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(target_os = "windows"))]
fn decode_with_wic(_path: &Path) -> Result<DynamicImage, String> {
    Err("Decodifica HEIC/HEIF nativa supportata solo su Windows tramite WIC.".to_string())
}

#[cfg(target_os = "windows")]
fn decode_video_first_frame_mf(path: &Path, mime: &str) -> Result<DynamicImage, String> {
    use windows::core::{Interface, HSTRING};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFSourceReader, MFCreateAttributes, MFCreateFile, MFCreateMediaType,
        MFCreateSourceReaderFromByteStream, MFMediaType_Video, MFShutdown, MFStartup,
        MFVideoFormat_RGB32, MFSTARTUP_LITE, MF_ACCESSMODE_READ, MF_BYTESTREAM_CONTENT_TYPE,
        MF_FILEFLAGS_NONE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
        MF_MT_SUBTYPE, MF_MT_VIDEO_ROTATION, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_SOURCE_READERF_ENDOFSTREAM,
        MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            return Err(format!("Inizializzazione COM fallita: {hr:?}"));
        }
        let should_uninit_com = hr.is_ok();

        let mf_started = MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok();
        if !mf_started {
            if should_uninit_com {
                CoUninitialize();
            }
            return Err("Impossibile avviare Windows Media Foundation.".to_string());
        }

        let result = (|| -> Result<DynamicImage, String> {
            let wide_path = HSTRING::from(path.as_os_str());
            let byte_stream = MFCreateFile(
                MF_ACCESSMODE_READ,
                MF_OPENMODE_FAIL_IF_NOT_EXIST,
                MF_FILEFLAGS_NONE,
                &wide_path,
            )
            .map_err(|e| format!("Media Foundation non riesce ad aprire il file video: {e}"))?;

            // Tell Media Foundation the actual container MIME type even if extension is .HEIC
            if let Ok(bs_attrs) = byte_stream.cast::<IMFAttributes>() {
                let _ = bs_attrs.SetString(&MF_BYTESTREAM_CONTENT_TYPE, &HSTRING::from(mime));
            }

            let mut reader_attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut reader_attrs, 1)
                .map_err(|e| format!("Errore creazione attributi MF: {e}"))?;
            let reader_attrs = reader_attrs
                .ok_or_else(|| "Attributi Media Foundation non inizializzati.".to_string())?;
            reader_attrs
                .SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)
                .map_err(|e| format!("Errore configurazione video processing MF: {e}"))?;

            let reader: IMFSourceReader =
                MFCreateSourceReaderFromByteStream(&byte_stream, &reader_attrs).map_err(|e| {
                    format!(
                        "File video QuickTime/MP4 (estensione errata), impossibile estrarre frame: {e}"
                    )
                })?;

            let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let desired_type = MFCreateMediaType()
                .map_err(|e| format!("Errore creazione media type MF: {e}"))?;
            desired_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| format!("Errore impostazione major type MF: {e}"))?;
            desired_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)
                .map_err(|e| format!("Errore impostazione RGB32 MF: {e}"))?;

            reader
                .SetCurrentMediaType(stream_idx, None, &desired_type)
                .map_err(|e| format!("Codec video non supportato in Media Foundation: {e}"))?;

            let current_type = reader
                .GetCurrentMediaType(stream_idx)
                .map_err(|e| format!("Impossibile leggere media type corrente: {e}"))?;

            let frame_size = current_type
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(|e| format!("Impossibile leggere dimensioni frame video: {e}"))?;
            let width = (frame_size >> 32) as u32;
            let height = (frame_size & 0xFFFF_FFFF) as u32;
            if width == 0 || height == 0 {
                return Err("Frame video con dimensioni nulle.".to_string());
            }

            let default_stride = current_type
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|v| v as i32)
                .unwrap_or((width * 4) as i32);
            let rotation = current_type.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);

            let mut frame_sample = None;
            for _ in 0..30 {
                let mut flags = 0u32;
                let mut sample = None;
                reader
                    .ReadSample(stream_idx, 0, None, Some(&mut flags), None, Some(&mut sample))
                    .map_err(|e| format!("Errore lettura frame video: {e}"))?;
                if let Some(s) = sample {
                    frame_sample = Some(s);
                    break;
                }
                if (flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32)) != 0 {
                    break;
                }
            }

            let sample = frame_sample
                .ok_or_else(|| "Nessun frame video estraibile dal file.".to_string())?;
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| format!("Errore buffer video contiguo: {e}"))?;

            let mut data_ptr = std::ptr::null_mut();
            let mut current_len = 0u32;
            buffer
                .Lock(&mut data_ptr, None, Some(&mut current_len))
                .map_err(|e| format!("Errore lock buffer video: {e}"))?;

            let copy_res = (|| -> Result<Vec<u8>, String> {
                let slice = std::slice::from_raw_parts(data_ptr, current_len as usize);
                let abs_stride = default_stride.unsigned_abs() as usize;
                let row_bytes = (width as usize) * 4;
                if abs_stride < row_bytes {
                    return Err("Stride video non valido.".to_string());
                }
                let needed = abs_stride * (height as usize);
                if slice.len() < needed {
                    return Err("Buffer video troncato.".to_string());
                }

                let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
                let bottom_up = default_stride < 0;

                for y in 0..(height as usize) {
                    let src_y = if bottom_up {
                        (height as usize - 1) - y
                    } else {
                        y
                    };
                    let src_row = &slice[src_y * abs_stride..src_y * abs_stride + row_bytes];
                    let dst_row = &mut rgb[y * (width as usize) * 3..(y + 1) * (width as usize) * 3];
                    for x in 0..(width as usize) {
                        // MFVideoFormat_RGB32 is BGRX in memory on little-endian Windows
                        dst_row[x * 3] = src_row[x * 4 + 2];
                        dst_row[x * 3 + 1] = src_row[x * 4 + 1];
                        dst_row[x * 3 + 2] = src_row[x * 4];
                    }
                }
                Ok(rgb)
            })();

            let _ = buffer.Unlock();
            let rgb = copy_res?;

            let rgb_img = RgbImage::from_raw(width, height, rgb)
                .ok_or_else(|| "Errore costruzione immagine RGB dal frame video.".to_string())?;
            let dyn_img = DynamicImage::ImageRgb8(rgb_img);
            let rotated = match rotation {
                90 => dyn_img.rotate90(),
                180 => dyn_img.rotate180(),
                270 => dyn_img.rotate270(),
                _ => dyn_img,
            };
            Ok(rotated)
        })();

        let _ = MFShutdown();
        if should_uninit_com {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(target_os = "windows"))]
fn decode_video_first_frame_mf(_path: &Path, _mime: &str) -> Result<DynamicImage, String> {
    Err("File video con estensione immagine errata (estrazione frame supportata solo su Windows).".to_string())
}

pub(crate) fn open_image_any(path: &Path) -> Result<DynamicImage, String> {
    let kind = sniff_file_kind(path)?;

    match kind {
        FileKind::Empty => Err("File vuoto (0 byte): nessuna immagine da elaborare.".to_string()),
        FileKind::XmlOrPlist => Err(
            "File metadata Apple (.AAE/XML) con estensione errata: non è una fotografia."
                .to_string(),
        ),
        FileKind::StandardRaster => {
            let reader = ImageReader::open(path)
                .map_err(|e| format!("Impossibile aprire il file: {e}"))?
                .with_guessed_format()
                .map_err(|e| format!("Impossibile riconoscere il formato reale: {e}"))?;
            match reader.decode() {
                Ok(img) => {
                    let orientation = read_exif_orientation(path);
                    Ok(apply_exif_orientation(img, orientation))
                }
                Err(first_err) => decode_with_wic(path).map_err(|wic_err| {
                    format!("Impossibile decodificare l'immagine: {first_err} (WIC: {wic_err})")
                }),
            }
        }
        FileKind::HeifImage => {
            // Windows WIC decodes HEIF/HEIC natively and applies container rotation (irot)
            decode_with_wic(path)
        }
        FileKind::RawOrTiff => {
            // Windows WIC decodes DNG/TIFF natively, then apply EXIF Orientation tag
            let img = decode_with_wic(path)?;
            let orientation = read_exif_orientation(path);
            Ok(apply_exif_orientation(img, orientation))
        }
        FileKind::VideoQuickTimeOrMp4(mime) => decode_video_first_frame_mf(path, mime),
        FileKind::Unknown => {
            if let Ok(reader) = ImageReader::open(path) {
                if let Ok(guessed) = reader.with_guessed_format() {
                    if let Ok(img) = guessed.decode() {
                        let orientation = read_exif_orientation(path);
                        return Ok(apply_exif_orientation(img, orientation));
                    }
                }
            }
            decode_with_wic(path)
        }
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

pub(crate) fn resolve_dest_path(
    target_dir: &Path,
    filename: &str,
    used_in_run: &mut HashSet<PathBuf>,
) -> PathBuf {
    let initial = target_dir.join(filename);
    if used_in_run.insert(initial.clone()) {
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
        if used_in_run.insert(candidate.clone()) {
            return candidate;
        }
    }

    initial
}

/// Copies or moves `src` to `dst`.
/// Returns `Ok(true)` if copied/moved, or `Ok(false)` if `src` and `dst` already refer
/// to the same file on disk (avoiding Windows OS error 32 / self-overwrite).
pub(crate) fn copy_or_move_file(src: &Path, dst: &Path, action: &str) -> Result<bool, String> {
    if paths_refer_to_same_file(src, dst) {
        return Ok(false);
    }

    if action == "move" {
        match fs::rename(src, dst) {
            Ok(()) => Ok(true),
            Err(_) => {
                fs::copy(src, dst)
                    .map_err(|e| format!("Errore copia durante spostamento: {e}"))?;
                fs::remove_file(src)
                    .map_err(|e| format!("Copiato ma impossibile rimuovere l'originale: {e}"))?;
                Ok(true)
            }
        }
    } else {
        fs::copy(src, dst)
            .map(|_| true)
            .map_err(|e| format!("Errore copia file: {e}"))
    }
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

    let source = Path::new(cfg.source_dir.trim());
    let dest = Path::new(cfg.dest_dir.trim());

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
                let dst_path = resolve_dest_path(&target_dir, &filename, &mut used_dest_paths);

                match copy_or_move_file(file_path, &dst_path, cfg.action.as_str()) {
                    Ok(moved_or_copied) => {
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

            let dst_path = resolve_dest_path(&esclusi_dir, &filename, &mut used_dest_paths);
            match copy_or_move_file(file_path, &dst_path, cfg.action.as_str()) {
                Ok(moved_or_copied) => {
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
            FileKind::VideoQuickTimeOrMp4("video/quicktime")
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

        let mut used = HashSet::new();
        let p1 = resolve_dest_path(&dir, "IMG_001.JPG", &mut used);
        let p2 = resolve_dest_path(&dir, "IMG_001.JPG", &mut used);
        assert_eq!(p1.file_name().unwrap(), "IMG_001.JPG");
        assert_eq!(p2.file_name().unwrap(), "IMG_001_2.JPG");

        let src = dir.join("orig.jpg");
        fs::write(&src, b"hello").unwrap();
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
    fn test_real_heic_qt_dng_and_xml_files_if_present() {
        // 1. All real HEIC files in IMG/
        let img_root = Path::new(r"C:\Users\Riccardo\Desktop\tmp\IMG");
        if img_root.exists() {
            let mut paths = Vec::new();
            collect_files(img_root, true, None, &mut paths);
            let heic_paths: Vec<PathBuf> = paths
                .into_iter()
                .filter(|p| file_extension_lower(p) == ".heic")
                .collect();
            assert!(!heic_paths.is_empty());

            for p in heic_paths {
                let data_url = prepare_image_data_url(&p, 768, 85)
                    .unwrap_or_else(|e| panic!("Decodifica fallita per {}: {e}", p.display()));
                assert!(
                    data_url.starts_with("data:image/jpeg;base64,"),
                    "Invalid data URL for {}",
                    p.display()
                );
                assert!(data_url.len() > 1000, "Output troppo piccolo per {}", p.display());
            }
        }

        // 2. Real Apple ProRAW DNG
        let dng = Path::new(r"C:\Users\Riccardo\Desktop\tmp\IMG\202311_a_watched\IMG_0480.DNG");
        if dng.exists() {
            let data_url = prepare_image_data_url(dng, 768, 85)
                .expect("Decodifica DNG via WIC dovrebbe riuscire");
            assert!(data_url.starts_with("data:image/jpeg;base64,"));
        }

        // 3. XML Apple .AAE misnamed .HEIC must return clean Italian diagnostic
        let xml_heic = Path::new(r"C:\Users\Riccardo\Desktop\img test\sorgente\IMG_4234.HEIC");
        if xml_heic.exists() {
            let err = prepare_image_data_url(xml_heic, 768, 85).unwrap_err();
            assert!(
                err.contains("metadata Apple (.AAE/XML)"),
                "Messaggio inatteso: {err}"
            );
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
