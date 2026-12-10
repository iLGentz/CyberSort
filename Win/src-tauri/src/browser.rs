use crate::config::is_valid_folder_segment;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct BrowserRoot {
    pub label: String,
    pub path: String,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseFolderEntry {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseFileEntry {
    pub name: String,
    pub path: String,
    pub ext: String,
    pub size_bytes: u64,
    pub is_valid_image: bool,
    pub is_previewable: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrowseResult {
    pub current_path: String,
    pub parent_path: Option<String>,
    pub folders: Vec<BrowseFolderEntry>,
    pub files: Vec<BrowseFileEntry>,
}

const PREVIEWABLE_EXTS: &[&str] = &[
    ".jpg", ".jpeg", ".png", ".webp", ".bmp", ".jfif", ".gif", ".heic", ".heif", ".dng", ".tif",
    ".tiff",
];

pub fn is_previewable_ext(ext: &str) -> bool {
    !ext.is_empty() && PREVIEWABLE_EXTS.contains(&ext)
}

pub fn list_drive_roots() -> Vec<BrowserRoot> {
    let mut roots = Vec::new();
    #[cfg(target_os = "windows")]
    {
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:\\", letter as char);
            if Path::new(&drive).exists() {
                roots.push(BrowserRoot {
                    label: format!("Disco ({}:)", letter as char),
                    path: drive,
                    icon: "hard-drive".to_string(),
                });
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        roots.push(BrowserRoot {
            label: "Root (/)".to_string(),
            path: "/".to_string(),
            icon: "hard-drive".to_string(),
        });
    }
    roots
}

pub fn resolve_existing_dir(raw: &str, fallback: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        let p = Path::new(trimmed);
        if p.is_dir() {
            return p.to_path_buf();
        }
        for anc in p.ancestors() {
            if !anc.as_os_str().is_empty() && anc.is_dir() {
                return anc.to_path_buf();
            }
        }
    }
    if fallback.is_dir() {
        return fallback.to_path_buf();
    }
    #[cfg(target_os = "windows")]
    {
        PathBuf::from(r"C:\")
    }
    #[cfg(not(target_os = "windows"))]
    {
        PathBuf::from("/")
    }
}

pub fn browse_dir(path: &Path, valid_extensions: &[String]) -> Result<BrowseResult, String> {
    if !path.exists() || !path.is_dir() {
        return Err(format!("Cartella non valida: {}", path.display()));
    }

    let valid_exts: HashSet<String> = valid_extensions
        .iter()
        .map(|ext| {
            let trimmed = ext.trim().to_lowercase();
            if trimmed.starts_with('.') {
                trimmed
            } else {
                format!(".{trimmed}")
            }
        })
        .collect();

    let entries = fs::read_dir(path)
        .map_err(|e| format!("Impossibile leggere '{}': {e}", path.display()))?;

    let mut folders = Vec::new();
    let mut files = Vec::new();

    for entry in entries.flatten() {
        let entry_path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(meta) = entry.metadata() else {
            continue;
        };

        if meta.is_dir() {
            folders.push(BrowseFolderEntry {
                name,
                path: entry_path.to_string_lossy().to_string(),
            });
        } else if meta.is_file() {
            let ext = entry_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| format!(".{}", e.to_lowercase()))
                .unwrap_or_default();
            let is_valid_image = !ext.is_empty() && valid_exts.contains(&ext);
            let is_previewable = is_previewable_ext(&ext);

            files.push(BrowseFileEntry {
                name,
                path: entry_path.to_string_lossy().to_string(),
                ext,
                size_bytes: meta.len(),
                is_valid_image,
                is_previewable,
            });
        }
    }

    folders.sort_by_key(|a| a.name.to_lowercase());
    files.sort_by_key(|a| a.name.to_lowercase());

    let parent_path = path
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());

    Ok(BrowseResult {
        current_path: path.to_string_lossy().to_string(),
        parent_path,
        folders,
        files,
    })
}

pub fn create_subfolder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    if !parent.is_dir() {
        return Err(format!("La cartella padre non esiste: {}", parent.display()));
    }
    let clean = name.trim();
    if !is_valid_folder_segment(clean) {
        return Err("Nome cartella non valido.".to_string());
    }
    let target = parent.join(clean);
    if target.exists() {
        return Err(format!("Esiste già '{clean}' in questa cartella."));
    }
    fs::create_dir(&target).map_err(|e| format!("Impossibile creare la cartella: {e}"))?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_browse_dir_lists_folders_and_files_with_flags() {
        let root = std::env::temp_dir().join("smista_foto_browser_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("z_sub")).unwrap();
        fs::create_dir_all(root.join("a_sub")).unwrap();
        fs::write(root.join("photo.JPG"), b"123").unwrap();
        fs::write(root.join("note.txt"), b"hello").unwrap();
        fs::write(root.join("raw.dng"), b"dng").unwrap();

        let exts = vec![".jpg".to_string(), ".png".to_string()];
        let res = browse_dir(&root, &exts).unwrap();

        assert_eq!(res.folders.len(), 2);
        assert_eq!(res.folders[0].name, "a_sub");
        assert_eq!(res.folders[1].name, "z_sub");

        assert_eq!(res.files.len(), 3);
        assert_eq!(res.files[0].name, "note.txt");
        assert!(!res.files[0].is_valid_image);
        assert!(!res.files[0].is_previewable);

        assert_eq!(res.files[1].name, "photo.JPG");
        assert!(res.files[1].is_valid_image);
        assert!(res.files[1].is_previewable);

        assert_eq!(res.files[2].name, "raw.dng");
        assert!(!res.files[2].is_valid_image);
        assert!(res.files[2].is_previewable);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_create_subfolder_validates_and_creates() {
        let root = std::env::temp_dir().join("smista_foto_mkdir_test");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        assert!(create_subfolder(&root, "bad:name").is_err());
        assert!(create_subfolder(&root, "..").is_err());

        let created = create_subfolder(&root, "nuova_cartella").unwrap();
        assert!(created.is_dir());
        assert!(create_subfolder(&root, "nuova_cartella").is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
