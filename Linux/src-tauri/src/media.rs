use gdk_pixbuf::Pixbuf;
use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

pub(crate) fn decode_with_pixbuf(
    path: &Path,
    apply_embedded_orientation: bool,
) -> Result<DynamicImage, String> {
    let pixbuf = Pixbuf::from_file(path)
        .map_err(|e| format!("Decodifica GdkPixbuf di '{}' non riuscita: {e}", path.display()))?;
    let pixbuf = if apply_embedded_orientation {
        pixbuf.apply_embedded_orientation().unwrap_or(pixbuf)
    } else {
        pixbuf
    };
    let width = pixbuf.width() as u32;
    let height = pixbuf.height() as u32;
    let channels = pixbuf.n_channels() as usize;
    let row_bytes = width as usize * channels;
    let stride = pixbuf.rowstride() as usize;
    let pixels = pixbuf.read_pixel_bytes();
    let pixels: &[u8] = pixels.as_ref();

    // GdkPixbuf may pad rows, but the last row need not include its padding.
    let mut packed = Vec::with_capacity(row_bytes * height as usize);
    for row in pixels.chunks(stride).take(height as usize) {
        packed.extend_from_slice(&row[..row_bytes]);
    }

    match channels {
        3 => RgbImage::from_raw(width, height, packed).map(DynamicImage::ImageRgb8),
        4 => RgbaImage::from_raw(width, height, packed).map(DynamicImage::ImageRgba8),
        _ => None,
    }
    .ok_or_else(|| format!("Formato pixel non supportato per '{}'.", path.display()))
}

pub(crate) fn decode_raw(path: &Path) -> Result<DynamicImage, String> {
    let absolute = std::path::absolute(path)
        .map_err(|e| format!("Percorso DNG non valido '{}': {e}", path.display()))?;
    decode_pnm(
        Command::new("dcraw_emu")
            .env("OMP_NUM_THREADS", "1")
            // Orientation is applied in the common EXIF path.
            .args(["-w", "-o", "1", "-t", "0", "-Z", "-"])
            .arg(absolute),
        "dcraw_emu",
        "libraw-bin",
        path,
    )
}

pub(crate) fn decode_video_first_frame(path: &Path) -> Result<DynamicImage, String> {
    let absolute = std::path::absolute(path)
        .map_err(|e| format!("Percorso video non valido '{}': {e}", path.display()))?;
    decode_pnm(
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel", "error",
                "-nostdin",
                "-protocol_whitelist", "file,pipe",
                "-f", "mov",
                "-threads",
                "1",
                "-filter_threads",
                "1",
                "-i",
            ])
            .arg(absolute)
            // Uppercase V excludes attached cover art. FFmpeg applies video rotation.
            .args([
                "-map", "0:V:0", "-frames:v", "1", "-c:v", "ppm", "-threads", "1", "-f",
                "image2pipe", "pipe:1",
            ]),
        "ffmpeg",
        "ffmpeg",
        path,
    )
}

fn decode_pnm(
    command: &mut Command,
    program: &str,
    package: &str,
    path: &Path,
) -> Result<DynamicImage, String> {
    let output = command.output().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            format!("Comando '{program}' mancante. Installa il pacchetto '{package}'.")
        } else {
            format!("Impossibile avviare {program}: {e}")
        }
    })?;
    if !output.status.success() || output.stdout.is_empty() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        let cause = if detail.is_empty() {
            "nessuna immagine restituita"
        } else {
            detail
        };
        return Err(format!(
            "{program} non riesce a decodificare '{}': {cause}",
            path.display()
        ));
    }
    image::load_from_memory_with_format(&output.stdout, ImageFormat::Pnm)
        .map_err(|e| {
            format!(
                "Immagine restituita da {program} non valida per '{}': {e}",
                path.display()
            )
        })
}
