use crate::browser::is_previewable_ext;
use crate::config::{is_valid_folder_segment, AppConfig};
use crate::history::{RunHistoryEntry, RunHistoryItem};
use crate::sorter::{copy_or_move_file, resolve_dest_path, CategoryScore};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct ReviewItem {
    pub filename: String,
    pub file_path: String,
    pub ext: String,
    pub size_bytes: u64,
    pub is_previewable: bool,
    pub suggested_category: Option<String>,
    pub probability: Option<f64>,
    pub top_scores: Vec<CategoryScore>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReviewDecision {
    pub file_path: String,
    pub target_category: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReviewApplyResult {
    pub applied: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

fn path_lookup_key(path: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        path.trim().to_lowercase()
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.trim().to_string()
    }
}

pub fn list_review_items(
    cfg: &AppConfig,
    history: &[RunHistoryEntry],
) -> Result<Vec<ReviewItem>, String> {
    let dest = Path::new(cfg.dest_dir.trim());
    let fallback_name = cfg.fallback_folder.trim();
    if fallback_name.is_empty() || !is_valid_folder_segment(fallback_name) {
        return Err("Nome cartella fallback non valido.".to_string());
    }

    let review_dir = dest.join(fallback_name);
    if !review_dir.exists() || !review_dir.is_dir() {
        return Ok(Vec::new());
    }

    // Build lookup from newest history runs to older ones (first hit wins)
    let mut by_path: HashMap<String, &RunHistoryItem> = HashMap::new();
    let mut by_name: HashMap<String, &RunHistoryItem> = HashMap::new();
    for run in history {
        for item in &run.items {
            if !item.top_scores.is_empty() || item.probability.is_some() {
                by_path
                    .entry(path_lookup_key(&item.file_path))
                    .or_insert(item);
                by_name
                    .entry(item.filename.to_lowercase())
                    .or_insert(item);
            }
        }
    }

    let entries = fs::read_dir(&review_dir)
        .map_err(|e| format!("Impossibile leggere '{}': {e}", review_dir.display()))?;

    let mut items = Vec::new();
    for entry in entries.flatten() {
        let entry_path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }

        let filename = entry.file_name().to_string_lossy().to_string();
        let file_path = entry_path.to_string_lossy().to_string();
        let ext = entry_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_lowercase()))
            .unwrap_or_default();
        let is_previewable = is_previewable_ext(&ext);

        let matched = by_path
            .get(&path_lookup_key(&file_path))
            .or_else(|| by_name.get(&filename.to_lowercase()))
            .copied();

        let (suggested_category, probability, top_scores) = match matched {
            Some(hist) => {
                let top_cat = hist
                    .top_scores
                    .first()
                    .map(|s| s.category.clone())
                    .or_else(|| {
                        if hist.category != fallback_name && hist.category != "ERRORE" {
                            Some(hist.category.clone())
                        } else {
                            None
                        }
                    });
                let prob = hist
                    .top_scores
                    .first()
                    .map(|s| s.probability)
                    .or(hist.probability);
                (top_cat, prob, hist.top_scores.clone())
            }
            None => (None, None, Vec::new()),
        };

        items.push(ReviewItem {
            filename,
            file_path,
            ext,
            size_bytes: meta.len(),
            is_previewable,
            suggested_category,
            probability,
            top_scores,
        });
    }

    items.sort_by_key(|item| item.filename.to_lowercase());
    Ok(items)
}

fn resolve_non_clobbering_dest(
    target_dir: &Path,
    filename: &str,
    used: &mut HashSet<PathBuf>,
) -> PathBuf {
    let mut candidate = resolve_dest_path(target_dir, filename, used);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());

    for suffix in 2..10_000u32 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}_{suffix}.{e}"),
            _ => format!("{stem}_{suffix}"),
        };
        let next = target_dir.join(name);
        if !next.exists() && used.insert(next.clone()) {
            candidate = next;
            break;
        }
    }
    candidate
}

pub fn apply_review_decisions(
    cfg: &AppConfig,
    decisions: &[ReviewDecision],
) -> Result<ReviewApplyResult, String> {
    let dest = Path::new(cfg.dest_dir.trim());
    if cfg.dest_dir.trim().is_empty() {
        return Err("La cartella destinazione non può essere vuota.".to_string());
    }
    if !matches!(cfg.action.as_str(), "copy" | "move") {
        return Err(format!("Modalità operazione non valida: '{}'", cfg.action));
    }

    let fallback = cfg.fallback_folder.trim();
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    let mut used_dest_paths: HashSet<PathBuf> = HashSet::new();

    for decision in decisions {
        let target_cat = decision.target_category.trim();
        if target_cat.is_empty() || target_cat == fallback {
            skipped += 1;
            continue;
        }
        if !is_valid_folder_segment(target_cat) {
            errors.push(format!("Nome categoria non valido: '{target_cat}'"));
            continue;
        }

        let src = Path::new(decision.file_path.trim());
        if !src.is_file() {
            errors.push(format!("File non trovato: {}", src.display()));
            continue;
        }

        let filename = match src.file_name().and_then(|n| n.to_str()) {
            Some(name) if !name.is_empty() => name,
            _ => {
                errors.push(format!("Nome file non valido: {}", src.display()));
                continue;
            }
        };

        let target_dir = dest.join(target_cat);
        if let Err(e) = fs::create_dir_all(&target_dir) {
            errors.push(format!("Errore creazione cartella '{target_cat}': {e}"));
            continue;
        }

        let dst = resolve_non_clobbering_dest(&target_dir, filename, &mut used_dest_paths);
        match copy_or_move_file(src, &dst, cfg.action.as_str()) {
            Ok(true) => applied += 1,
            Ok(false) => skipped += 1,
            Err(e) => errors.push(format!("{filename}: {e}")),
        }
    }

    Ok(ReviewApplyResult {
        applied,
        skipped,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn test_list_review_items_attaches_history_suggestions() {
        let root = std::env::temp_dir().join("smista_foto_review_list_test");
        let _ = fs::remove_dir_all(&root);
        let fallback = root.join("da_rivedere");
        fs::create_dir_all(&fallback).unwrap();
        let p1 = fallback.join("IMG_1.JPG");
        let p2 = fallback.join("IMG_2.JPG");
        fs::write(&p1, b"a").unwrap();
        fs::write(&p2, b"b").unwrap();

        let cfg = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            fallback_folder: "da_rivedere".to_string(),
            ..Default::default()
        };

        let history = vec![RunHistoryEntry {
            id: "r1".into(),
            label: "test".into(),
            source_dir: "src".into(),
            dest_dir: cfg.dest_dir.clone(),
            action: "copy".into(),
            processed: 1,
            excluded: 0,
            errors: 0,
            cancelled: false,
            counts: BTreeMap::new(),
            items: vec![RunHistoryItem {
                index: 1,
                filename: "IMG_1.JPG".into(),
                file_path: p1.to_string_lossy().to_string(),
                category: "da_rivedere".into(),
                probability: Some(0.45),
                status: "fallback".into(),
                action: "copy".into(),
                message: None,
                top_scores: vec![
                    CategoryScore {
                        category: "food_drinks".into(),
                        probability: 0.45,
                    },
                    CategoryScore {
                        category: "people".into(),
                        probability: 0.30,
                    },
                ],
            }],
        }];

        let items = list_review_items(&cfg, &history).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].filename, "IMG_1.JPG");
        assert_eq!(items[0].suggested_category.as_deref(), Some("food_drinks"));
        assert_eq!(items[0].top_scores.len(), 2);
        assert_eq!(items[1].filename, "IMG_2.JPG");
        assert!(items[1].suggested_category.is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_apply_review_decisions_copy_and_move_with_collision_protection() {
        let root = std::env::temp_dir().join("smista_foto_review_apply_test");
        let _ = fs::remove_dir_all(&root);
        let fallback = root.join("da_rivedere");
        let food = root.join("food_drinks");
        fs::create_dir_all(&fallback).unwrap();
        fs::create_dir_all(&food).unwrap();

        // Pre-existing file in destination folder to verify non-clobbering
        fs::write(food.join("IMG_1.JPG"), b"existing").unwrap();
        let src1 = fallback.join("IMG_1.JPG");
        let src2 = fallback.join("IMG_2.JPG");
        fs::write(&src1, b"new1").unwrap();
        fs::write(&src2, b"new2").unwrap();

        // 1. Copy mode
        let cfg_copy = AppConfig {
            dest_dir: root.to_string_lossy().to_string(),
            fallback_folder: "da_rivedere".to_string(),
            action: "copy".to_string(),
            ..Default::default()
        };
        let res_copy = apply_review_decisions(
            &cfg_copy,
            &[
                ReviewDecision {
                    file_path: src1.to_string_lossy().to_string(),
                    target_category: "food_drinks".into(),
                },
                ReviewDecision {
                    file_path: src2.to_string_lossy().to_string(),
                    target_category: "da_rivedere".into(),
                },
            ],
        )
        .unwrap();
        assert_eq!(res_copy.applied, 1);
        assert_eq!(res_copy.skipped, 1);
        assert!(res_copy.errors.is_empty());
        assert!(src1.exists());
        assert_eq!(fs::read(food.join("IMG_1.JPG")).unwrap(), b"existing");
        assert_eq!(fs::read(food.join("IMG_1_2.JPG")).unwrap(), b"new1");

        // 2. Move mode
        let cfg_move = AppConfig {
            action: "move".to_string(),
            ..cfg_copy
        };
        let res_move = apply_review_decisions(
            &cfg_move,
            &[ReviewDecision {
                file_path: src2.to_string_lossy().to_string(),
                target_category: "vehicles".into(),
            }],
        )
        .unwrap();
        assert_eq!(res_move.applied, 1);
        assert!(!src2.exists());
        assert_eq!(fs::read(root.join("vehicles").join("IMG_2.JPG")).unwrap(), b"new2");

        let _ = fs::remove_dir_all(&root);
    }
}
