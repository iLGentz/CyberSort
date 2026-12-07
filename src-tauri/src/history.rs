use crate::sorter::CategoryScore;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunHistoryItem {
    pub index: usize,
    pub filename: String,
    pub file_path: String,
    pub category: String,
    pub probability: Option<f64>,
    pub status: String,
    pub action: String,
    pub message: Option<String>,
    pub top_scores: Vec<CategoryScore>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunHistoryEntry {
    pub id: String,
    pub label: String,
    pub source_dir: String,
    pub dest_dir: String,
    pub action: String,
    pub processed: usize,
    #[serde(default)]
    pub excluded: usize,
    pub errors: usize,
    pub cancelled: bool,
    pub counts: BTreeMap<String, usize>,
    pub items: Vec<RunHistoryItem>,
}

pub fn format_run_label(source_dir: &str, when: DateTime<Local>) -> String {
    let trimmed = source_dir.trim().trim_end_matches(['\\', '/']);
    let folder = Path::new(trimmed)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("cartella");
    format!("{folder}_{}", when.format("%H:%M:%S_%d/%m/%y"))
}

pub fn load_history_from(path: &Path) -> Vec<RunHistoryEntry> {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(entries) = serde_json::from_str::<Vec<RunHistoryEntry>>(&content) {
            return entries;
        }
    }
    Vec::new()
}

pub fn save_history_to(path: &Path, entries: &[RunHistoryEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Impossibile creare la cartella cronologia: {e}"))?;
    }
    let json = serde_json::to_string_pretty(entries)
        .map_err(|e| format!("Errore serializzazione cronologia: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Errore scrittura cronologia: {e}"))
}

pub fn append_history_entry(
    path: &Path,
    entry: RunHistoryEntry,
    max_entries: usize,
) -> Result<Vec<RunHistoryEntry>, String> {
    let mut entries = load_history_from(path);
    entries.insert(0, entry);
    if entries.len() > max_entries {
        entries.truncate(max_entries);
    }
    save_history_to(path, &entries)?;
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn format_run_label_matches_expected_pattern() {
        let dt = Local.with_ymd_and_hms(2026, 12, 7, 15, 6, 46).unwrap();
        let label = format_run_label(r"C:\Users\Riccardo\Desktop\tmp\IMG\", dt);
        assert_eq!(label, "IMG_15:06:46_07/12/26");
    }

    #[test]
    fn append_history_respects_order_and_limit() {
        let tmp = std::env::temp_dir().join("smista_foto_history_test.json");
        let _ = fs::remove_file(&tmp);

        for idx in 1..=4 {
            let entry = RunHistoryEntry {
                id: format!("run_{idx}"),
                label: format!("cartella_{idx}"),
                source_dir: "src".into(),
                dest_dir: "dst".into(),
                action: "copy".into(),
                processed: idx,
                excluded: 1,
                errors: 0,
                cancelled: false,
                counts: BTreeMap::new(),
                items: vec![],
            };
            append_history_entry(&tmp, entry, 2).unwrap();
        }

        let loaded = load_history_from(&tmp);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, "run_4");
        assert_eq!(loaded[1].id, "run_3");

        let _ = fs::remove_file(&tmp);
    }
}
