use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryItem {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryProfileInfo {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiPreset {
    pub name: String,
    pub api_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_secs: u64,
}

impl Default for ApiPreset {
    fn default() -> Self {
        Self {
            name: "Default".to_string(),
            api_url: "http://localhost:8888/v1/systemone".to_string(),
            api_key: "sk-unsloth-e466ed4cf68f02af64051a33c3404acb".to_string(),
            model: "default".to_string(),
            timeout_secs: 60,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub source_dir: String,
    pub dest_dir: String,
    pub include_subfolders: bool,
    pub active_category_profile: String,
    pub active_api_preset: String,
    pub api_presets: Vec<ApiPreset>,
    pub api_url: String,
    pub api_key: String,
    pub action: String,
    pub threshold: f64,
    pub fallback_folder: String,
    pub categories: Vec<CategoryItem>,
    pub valid_extensions: Vec<String>,
    pub max_size: u32,
    pub jpeg_quality: u8,
    pub model: String,
    pub timeout_secs: u64,
    pub state_prompt: String,
    pub instructions_prompt: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            source_dir: r"C:\Users\Riccardo\Desktop\img test\sorgente".to_string(),
            dest_dir: r"C:\Users\Riccardo\Desktop\img test\divise".to_string(),
            include_subfolders: false,
            active_category_profile: "default".to_string(),
            active_api_preset: "Default".to_string(),
            api_presets: vec![ApiPreset::default()],
            api_url: "http://localhost:8888/v1/systemone".to_string(),
            api_key: "sk-unsloth-e466ed4cf68f02af64051a33c3404acb".to_string(),
            action: "copy".to_string(),
            threshold: 0.60,
            fallback_folder: "da_rivedere".to_string(),
            categories: vec![
                CategoryItem {
                    name: "softair".to_string(),
                    description: "Giocatori di softair, repliche di armi, equipaggiamento tattico, mimetiche o campi di gioco".to_string(),
                },
                CategoryItem {
                    name: "persone".to_string(),
                    description: "Ritratti, selfie, amici o gruppi di persone in situazioni quotidiane".to_string(),
                },
                CategoryItem {
                    name: "macchine".to_string(),
                    description: "Automobili, moto, interni auto o veicoli".to_string(),
                },
                CategoryItem {
                    name: "altro".to_string(),
                    description: "Paesaggi, oggetti, screenshot, documenti o tutto ciò che non rientra nelle altre categorie".to_string(),
                },
            ],
            valid_extensions: vec![
                ".jpg".to_string(),
                ".jpeg".to_string(),
                ".png".to_string(),
                ".webp".to_string(),
                ".bmp".to_string(),
                ".jfif".to_string(),
                ".heic".to_string(),
                ".heif".to_string(),
            ],
            max_size: 768,
            jpeg_quality: 85,
            model: "default".to_string(),
            timeout_secs: 60,
            state_prompt: "Classifica la fotografia allegata.".to_string(),
            instructions_prompt: "Qual è la categoria principale di questa fotografia?".to_string(),
        }
    }
}

pub fn is_valid_folder_segment(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." || trimmed.contains("..") {
        return false;
    }
    if trimmed.ends_with('.') {
        return false;
    }
    const FORBIDDEN: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    !trimmed.chars().any(|c| FORBIDDEN.contains(&c) || c.is_control())
}

pub fn sanitize_profile_name(raw: &str) -> Result<String, String> {
    let mut trimmed = raw.trim();
    if let Some(stripped) = trimmed.strip_suffix(".json") {
        trimmed = stripped.trim();
    } else if let Some(stripped) = trimmed.strip_suffix(".JSON") {
        trimmed = stripped.trim();
    }
    if !is_valid_folder_segment(trimmed) {
        return Err("Nome profilo JSON non valido (evita caratteri speciali o percorsi).".to_string());
    }
    Ok(trimmed.to_string())
}

pub fn validate_categories_list(categories: &[CategoryItem]) -> Result<(), String> {
    if categories.is_empty() {
        return Err("Devi definire almeno una categoria.".to_string());
    }
    let mut seen_names = HashSet::new();
    for cat in categories {
        let name = cat.name.trim();
        if !is_valid_folder_segment(name) {
            return Err(format!(
                "Nome categoria non valido (caratteri non ammessi): '{name}'"
            ));
        }
        if !seen_names.insert(name.to_lowercase()) {
            return Err(format!("Categoria duplicata: '{name}'"));
        }
    }
    Ok(())
}

impl AppConfig {
    pub fn ensure_api_presets(&mut self) {
        if self.api_presets.is_empty() {
            self.api_presets.push(ApiPreset {
                name: "Default".to_string(),
                api_url: self.api_url.clone(),
                api_key: self.api_key.clone(),
                model: self.model.clone(),
                timeout_secs: self.timeout_secs,
            });
            self.active_api_preset = "Default".to_string();
        } else {
            let active = self.active_api_preset.trim();
            let exists = !active.is_empty()
                && self
                    .api_presets
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(active));
            if !exists {
                self.active_api_preset = self.api_presets[0].name.clone();
            }
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.source_dir.trim().is_empty() {
            return Err("La cartella sorgente non può essere vuota.".to_string());
        }
        if self.dest_dir.trim().is_empty() {
            return Err("La cartella destinazione non può essere vuota.".to_string());
        }
        if self.api_url.trim().is_empty() {
            return Err("L'URL API non può essere vuoto.".to_string());
        }
        if !self.api_presets.is_empty() {
            let mut seen_presets = HashSet::new();
            for preset in &self.api_presets {
                let pname = preset.name.trim();
                if pname.is_empty() {
                    return Err("Il nome di una configurazione API non può essere vuoto.".to_string());
                }
                if preset.api_url.trim().is_empty() {
                    return Err(format!(
                        "L'URL API della configurazione '{pname}' non può essere vuoto."
                    ));
                }
                if !seen_presets.insert(pname.to_lowercase()) {
                    return Err(format!("Configurazione API duplicata: '{pname}'"));
                }
            }
        }
        if !matches!(self.action.as_str(), "copy" | "move") {
            return Err(format!("Modalità operazione non valida: '{}'", self.action));
        }
        validate_categories_list(&self.categories)?;
        let fb = self.fallback_folder.trim();
        if !is_valid_folder_segment(fb) {
            return Err("Nome cartella fallback non valido.".to_string());
        }
        if !(0.0..=1.0).contains(&self.threshold) || self.threshold.is_nan() {
            return Err("La soglia di probabilità deve essere tra 0% e 100%.".to_string());
        }
        if self.valid_extensions.is_empty() {
            return Err("Seleziona almeno un'estensione valida.".to_string());
        }
        if self.max_size < 64 {
            return Err("Il lato massimo dell'immagine deve essere almeno 64 px.".to_string());
        }
        if !(10..=100).contains(&self.jpeg_quality) {
            return Err("La qualità JPEG deve essere compresa tra 10 e 100.".to_string());
        }
        if self.timeout_secs < 5 {
            return Err("Il timeout deve essere di almeno 5 secondi.".to_string());
        }
        Ok(())
    }
}

pub fn parse_categories_json(content: &str) -> Result<Vec<CategoryItem>, String> {
    let val: Value = serde_json::from_str(content)
        .map_err(|e| format!("JSON categorie non valido: {e}"))?;

    let list: Vec<CategoryItem> = match val {
        Value::Array(_) => serde_json::from_value(val)
            .map_err(|e| format!("Formato array categorie non valido: {e}"))?,
        Value::Object(ref map) if map.contains_key("categories") => {
            serde_json::from_value(map["categories"].clone())
                .map_err(|e| format!("Campo 'categories' non valido: {e}"))?
        }
        Value::Object(map) => {
            let mut items = Vec::with_capacity(map.len());
            for (k, v) in map {
                let desc = v
                    .as_str()
                    .ok_or_else(|| format!("La descrizione per '{k}' deve essere una stringa."))?;
                items.push(CategoryItem {
                    name: k,
                    description: desc.to_string(),
                });
            }
            items
        }
        _ => {
            return Err(
                "Il JSON deve essere una lista di oggetti {name, description} oppure una mappa {categoria: descrizione}."
                    .to_string(),
            )
        }
    };

    validate_categories_list(&list)?;
    Ok(list)
}

pub fn profile_file_path(profiles_dir: &Path, profile_id: &str) -> Result<PathBuf, String> {
    let clean = sanitize_profile_name(profile_id)?;
    Ok(profiles_dir.join(format!("{clean}.json")))
}

pub fn save_categories_profile(
    profiles_dir: &Path,
    profile_id: &str,
    categories: &[CategoryItem],
) -> Result<PathBuf, String> {
    validate_categories_list(categories)?;
    fs::create_dir_all(profiles_dir)
        .map_err(|e| format!("Impossibile creare la cartella profili JSON: {e}"))?;
    let path = profile_file_path(profiles_dir, profile_id)?;
    let json = serde_json::to_string_pretty(categories)
        .map_err(|e| format!("Errore serializzazione JSON categorie: {e}"))?;
    fs::write(&path, json).map_err(|e| format!("Errore scrittura JSON categorie: {e}"))?;
    Ok(path)
}

pub fn load_categories_profile(
    profiles_dir: &Path,
    profile_id: &str,
) -> Result<Vec<CategoryItem>, String> {
    let path = profile_file_path(profiles_dir, profile_id)?;
    let content = fs::read_to_string(&path)
        .map_err(|e| format!("Impossibile leggere '{}': {e}", path.display()))?;
    parse_categories_json(&content)
}

pub fn ensure_default_profile(profiles_dir: &Path, fallback_categories: &[CategoryItem]) -> PathBuf {
    let _ = fs::create_dir_all(profiles_dir);
    let default_path = profiles_dir.join("default.json");
    if !default_path.exists() {
        let _ = save_categories_profile(profiles_dir, "default", fallback_categories);
    }
    default_path
}

pub fn list_category_profiles(profiles_dir: &Path) -> Vec<CategoryProfileInfo> {
    let mut items = Vec::new();
    if let Ok(entries) = fs::read_dir(profiles_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
            {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    items.push(CategoryProfileInfo {
                        id: stem.to_string(),
                        path: path.to_string_lossy().to_string(),
                    });
                }
            }
        }
    }
    items.sort_by(|a, b| match (a.id == "default", b.id == "default") {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.id.to_lowercase().cmp(&b.id.to_lowercase()),
    });
    items
}

pub fn load_config_from(path: &Path) -> AppConfig {
    if let Ok(content) = fs::read_to_string(path) {
        if let Ok(mut cfg) = serde_json::from_str::<AppConfig>(&content) {
            cfg.ensure_api_presets();
            return cfg;
        }
    }
    AppConfig::default()
}

pub fn save_config_to(path: &Path, cfg: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Impossibile creare la cartella config: {e}"))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Errore serializzazione config: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Errore scrittura config: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let cfg = AppConfig::default();
        assert!(cfg.validate().is_ok());
        assert!(cfg.valid_extensions.contains(&".heic".to_string()));
        assert!(cfg.valid_extensions.contains(&".heif".to_string()));
        assert_eq!(cfg.active_category_profile, "default");
    }

    #[test]
    fn validate_rejects_invalid_and_duplicate_categories() {
        let mut cfg = AppConfig::default();
        cfg.categories[0].name = "bad:name".to_string();
        assert!(cfg.validate().is_err());

        let mut cfg2 = AppConfig::default();
        cfg2.categories.push(CategoryItem {
            name: "SOFTAIR".to_string(),
            description: "dup".to_string(),
        });
        assert!(cfg2.validate().is_err());

        let cfg3 = AppConfig {
            threshold: 1.5,
            ..Default::default()
        };
        assert!(cfg3.validate().is_err());
    }

    #[test]
    fn config_save_and_load_roundtrip() {
        let tmp = std::env::temp_dir().join("smista_foto_test_cfg.json");
        let _ = fs::remove_file(&tmp);

        let cfg = AppConfig {
            include_subfolders: true,
            threshold: 0.75,
            fallback_folder: "incerte".to_string(),
            ..Default::default()
        };

        save_config_to(&tmp, &cfg).expect("save should succeed");
        let loaded = load_config_from(&tmp);
        assert!(loaded.include_subfolders);
        assert!((loaded.threshold - 0.75).abs() < 1e-6);
        assert_eq!(loaded.fallback_folder, "incerte");

        // Corrupt JSON gracefully falls back to default
        fs::write(&tmp, "{ invalid json").unwrap();
        let fallback = load_config_from(&tmp);
        assert_eq!(fallback.fallback_folder, "da_rivedere");

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn parse_categories_json_supports_array_wrapped_and_map() {
        let arr = r#"[{"name":"zeta","description":"d1"},{"name":"alfa","description":"d2"}]"#;
        let parsed_arr = parse_categories_json(arr).unwrap();
        assert_eq!(parsed_arr[0].name, "zeta");
        assert_eq!(parsed_arr[1].name, "alfa");

        let wrapped = r#"{"categories":[{"name":"softair","description":"gear"}]}"#;
        let parsed_wrapped = parse_categories_json(wrapped).unwrap();
        assert_eq!(parsed_wrapped[0].name, "softair");

        let map = r#"{"primo":"desc 1","secondo":"desc 2"}"#;
        let parsed_map = parse_categories_json(map).unwrap();
        assert_eq!(parsed_map[0].name, "primo");
        assert_eq!(parsed_map[1].name, "secondo");
    }

    #[test]
    fn category_profiles_crud_roundtrip() {
        let dir = std::env::temp_dir().join("smista_foto_profiles_test");
        let _ = fs::remove_dir_all(&dir);

        let defaults = AppConfig::default().categories;
        ensure_default_profile(&dir, &defaults);
        save_categories_profile(
            &dir,
            "json-only-softair.json",
            &[CategoryItem {
                name: "softair".to_string(),
                description: "Solo repliche".to_string(),
            }],
        )
        .unwrap();

        let list = list_category_profiles(&dir);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "default");
        assert_eq!(list[1].id, "json-only-softair");

        let loaded = load_categories_profile(&dir, "json-only-softair").unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "softair");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_api_presets_migrates_legacy_and_rejects_duplicates() {
        let mut legacy = AppConfig {
            api_presets: Vec::new(),
            active_api_preset: String::new(),
            api_url: "http://192.168.1.50:8888/v1/systemone".to_string(),
            api_key: "sk-custom".to_string(),
            model: "qwen".to_string(),
            timeout_secs: 90,
            ..Default::default()
        };
        legacy.ensure_api_presets();
        assert_eq!(legacy.api_presets.len(), 1);
        assert_eq!(legacy.active_api_preset, "Default");
        assert_eq!(
            legacy.api_presets[0].api_url,
            "http://192.168.1.50:8888/v1/systemone"
        );
        assert_eq!(legacy.api_presets[0].api_key, "sk-custom");
        assert!(legacy.validate().is_ok());

        legacy.api_presets.push(ApiPreset {
            name: "default".to_string(),
            ..Default::default()
        });
        assert!(legacy.validate().is_err());
    }
}
