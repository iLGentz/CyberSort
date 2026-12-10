mod browser;
mod config;
mod dedup;
mod history;
mod review;
mod sorter;

use browser::{
    browse_dir, create_subfolder, list_drive_roots, resolve_existing_dir, BrowseResult,
    BrowserRoot,
};
use config::{
    ensure_default_profile, list_category_profiles, load_categories_profile, load_config_from,
    parse_categories_json, profile_file_path, sanitize_profile_name, save_categories_profile,
    save_config_to, AppConfig, CategoryItem, CategoryProfileInfo,
};
use dedup::{
    clear_dedup_cache, move_duplicates_to_folder, run_dedup_job, scan_dedup_folder,
    DedupMoveResult, DedupRequest, DedupScanSummary,
};
use history::{load_history_from, save_history_to, RunHistoryEntry};
use review::{apply_review_decisions, list_review_items, ReviewApplyResult, ReviewDecision, ReviewItem};
use sorter::{
    prepare_image_data_url, run_sorting_job, scan_source_dir, test_api_endpoint, ApiTestResult,
    ScanSummary,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager, State};

struct SorterState {
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

struct DedupState {
    running: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

fn app_data_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn config_file_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("config.json")
}

fn profiles_dir_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("categorie")
}

fn history_file_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("history.json")
}

fn dedup_cache_file_path(app: &AppHandle) -> PathBuf {
    app_data_dir(app).join("dedup_cache.json")
}

fn open_file_or_dir_with_os(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        if path.is_dir() {
            Command::new("explorer.exe")
                .arg(path)
                .spawn()
                .map_err(|e| format!("Impossibile aprire Esplora File: {e}"))?;
        } else {
            Command::new("cmd")
                .args(["/C", "start", "", &path.to_string_lossy()])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Impossibile aprire il file: {e}"))?;
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Impossibile aprire il percorso: {e}"))?;
    }

    Ok(())
}

#[tauri::command]
fn get_config(app: AppHandle) -> AppConfig {
    let cfg_path = config_file_path(&app);
    let profiles_dir = profiles_dir_path(&app);
    let mut cfg = load_config_from(&cfg_path);

    ensure_default_profile(&profiles_dir, &cfg.categories);

    if cfg.active_category_profile.trim().is_empty() {
        cfg.active_category_profile = "default".to_string();
    }

    if let Ok(profile_cats) = load_categories_profile(&profiles_dir, &cfg.active_category_profile) {
        cfg.categories = profile_cats;
    }

    cfg
}

#[tauri::command]
fn save_config(app: AppHandle, mut config: AppConfig) -> Result<AppConfig, String> {
    let profile_id = sanitize_profile_name(if config.active_category_profile.trim().is_empty() {
        "default"
    } else {
        &config.active_category_profile
    })?;
    config.active_category_profile = profile_id.clone();
    config.ensure_api_presets();
    config.validate()?;

    let profiles_dir = profiles_dir_path(&app);
    save_categories_profile(&profiles_dir, &profile_id, &config.categories)?;

    let path = config_file_path(&app);
    save_config_to(&path, &config)?;
    Ok(config)
}

#[tauri::command]
fn reset_config(app: AppHandle) -> Result<AppConfig, String> {
    let cfg = AppConfig::default();
    let profiles_dir = profiles_dir_path(&app);
    save_categories_profile(&profiles_dir, "default", &cfg.categories)?;
    let path = config_file_path(&app);
    save_config_to(&path, &cfg)?;
    Ok(cfg)
}

#[tauri::command]
fn list_profiles(app: AppHandle) -> Vec<CategoryProfileInfo> {
    let profiles_dir = profiles_dir_path(&app);
    let cfg = load_config_from(&config_file_path(&app));
    ensure_default_profile(&profiles_dir, &cfg.categories);
    list_category_profiles(&profiles_dir)
}

#[tauri::command]
fn switch_profile(app: AppHandle, profile_id: String) -> Result<AppConfig, String> {
    let clean = sanitize_profile_name(&profile_id)?;
    let profiles_dir = profiles_dir_path(&app);
    let cats = load_categories_profile(&profiles_dir, &clean)?;

    let cfg_path = config_file_path(&app);
    let mut cfg = load_config_from(&cfg_path);
    cfg.active_category_profile = clean;
    cfg.categories = cats;
    cfg.validate()?;
    save_config_to(&cfg_path, &cfg)?;
    Ok(cfg)
}

#[tauri::command]
fn create_profile(
    app: AppHandle,
    name: String,
    categories: Vec<CategoryItem>,
) -> Result<AppConfig, String> {
    let clean = sanitize_profile_name(&name)?;
    let profiles_dir = profiles_dir_path(&app);
    let target = profile_file_path(&profiles_dir, &clean)?;
    if target.exists() {
        return Err(format!("Esiste già un file JSON chiamato '{clean}.json'."));
    }

    save_categories_profile(&profiles_dir, &clean, &categories)?;

    let cfg_path = config_file_path(&app);
    let mut cfg = load_config_from(&cfg_path);
    cfg.active_category_profile = clean;
    cfg.categories = categories;
    cfg.validate()?;
    save_config_to(&cfg_path, &cfg)?;
    Ok(cfg)
}

#[tauri::command]
fn reload_active_profile(app: AppHandle) -> Result<AppConfig, String> {
    let cfg_path = config_file_path(&app);
    let mut cfg = load_config_from(&cfg_path);
    let profile_id = if cfg.active_category_profile.trim().is_empty() {
        "default".to_string()
    } else {
        cfg.active_category_profile.clone()
    };
    let profiles_dir = profiles_dir_path(&app);
    let cats = load_categories_profile(&profiles_dir, &profile_id)?;
    cfg.active_category_profile = profile_id;
    cfg.categories = cats;
    save_config_to(&cfg_path, &cfg)?;
    Ok(cfg)
}

#[tauri::command]
fn import_profile(app: AppHandle, source_path: String) -> Result<AppConfig, String> {
    let src = PathBuf::from(source_path.trim());
    let content = fs::read_to_string(&src)
        .map_err(|e| format!("Impossibile leggere il file selezionato: {e}"))?;
    let cats = parse_categories_json(&content)?;

    let raw_stem = src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("importato");
    let clean_base = sanitize_profile_name(raw_stem).unwrap_or_else(|_| "importato".to_string());
    let profiles_dir = profiles_dir_path(&app);

    let mut chosen = clean_base.clone();
    let mut idx = 2u32;
    while profile_file_path(&profiles_dir, &chosen)
        .map(|p| p.exists())
        .unwrap_or(false)
    {
        chosen = format!("{clean_base}_{idx}");
        idx += 1;
    }

    save_categories_profile(&profiles_dir, &chosen, &cats)?;

    let cfg_path = config_file_path(&app);
    let mut cfg = load_config_from(&cfg_path);
    cfg.active_category_profile = chosen;
    cfg.categories = cats;
    save_config_to(&cfg_path, &cfg)?;
    Ok(cfg)
}

#[tauri::command]
fn delete_profile(app: AppHandle, profile_id: String) -> Result<AppConfig, String> {
    let clean = sanitize_profile_name(&profile_id)?;
    if clean == "default" {
        return Err("Il profilo 'default.json' non può essere eliminato.".to_string());
    }
    let profiles_dir = profiles_dir_path(&app);
    let path = profile_file_path(&profiles_dir, &clean)?;
    if !path.exists() {
        return Err(format!("Profilo '{clean}.json' non trovato."));
    }
    fs::remove_file(&path).map_err(|e| format!("Impossibile eliminare il file JSON: {e}"))?;

    let cfg_path = config_file_path(&app);
    let mut cfg = load_config_from(&cfg_path);
    if cfg.active_category_profile == clean {
        cfg.active_category_profile = "default".to_string();
        if let Ok(cats) = load_categories_profile(&profiles_dir, "default") {
            cfg.categories = cats;
        }
        save_config_to(&cfg_path, &cfg)?;
    }
    Ok(cfg)
}

#[tauri::command]
fn open_category_json(app: AppHandle, profile_id: String) -> Result<String, String> {
    let clean = sanitize_profile_name(if profile_id.trim().is_empty() {
        "default"
    } else {
        &profile_id
    })?;
    let profiles_dir = profiles_dir_path(&app);
    let cfg = load_config_from(&config_file_path(&app));
    ensure_default_profile(&profiles_dir, &cfg.categories);

    let path = profile_file_path(&profiles_dir, &clean)?;
    if !path.exists() {
        return Err(format!("File '{clean}.json' non trovato."));
    }
    open_file_or_dir_with_os(&path)?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn open_categories_folder(app: AppHandle) -> Result<String, String> {
    let profiles_dir = profiles_dir_path(&app);
    let cfg = load_config_from(&config_file_path(&app));
    ensure_default_profile(&profiles_dir, &cfg.categories);
    open_file_or_dir_with_os(&profiles_dir)?;
    Ok(profiles_dir.to_string_lossy().to_string())
}

#[tauri::command]
fn get_browser_roots(app: AppHandle) -> Vec<BrowserRoot> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    let resolver = app.path();

    let candidates: [(&str, Option<PathBuf>, &str); 5] = [
        ("Desktop", resolver.desktop_dir().ok(), "monitor"),
        ("Immagini", resolver.picture_dir().ok(), "image"),
        ("Documenti", resolver.document_dir().ok(), "file-text"),
        ("Download", resolver.download_dir().ok(), "download"),
        ("Home", resolver.home_dir().ok(), "house"),
    ];

    for (label, maybe_dir, icon) in candidates {
        if let Some(dir) = maybe_dir {
            if dir.is_dir() {
                let path_str = dir.to_string_lossy().to_string();
                if seen.insert(path_str.to_lowercase()) {
                    roots.push(BrowserRoot {
                        label: label.to_string(),
                        path: path_str,
                        icon: icon.to_string(),
                    });
                }
            }
        }
    }

    for drive in list_drive_roots() {
        if seen.insert(drive.path.to_lowercase()) {
            roots.push(drive);
        }
    }

    roots
}

#[tauri::command]
fn browse_directory(
    app: AppHandle,
    path: String,
    valid_extensions: Vec<String>,
) -> Result<BrowseResult, String> {
    let fallback = app
        .path()
        .desktop_dir()
        .or_else(|_| app.path().home_dir())
        .unwrap_or_else(|_| PathBuf::from("."));
    let resolved = resolve_existing_dir(&path, &fallback);
    browse_dir(&resolved, &valid_extensions)
}

#[tauri::command]
fn create_folder_in(parent_path: String, name: String) -> Result<String, String> {
    let created = create_subfolder(Path::new(parent_path.trim()), &name)?;
    Ok(created.to_string_lossy().to_string())
}

#[tauri::command]
async fn get_image_thumbnail(path: String, max_size: Option<u32>) -> Result<String, String> {
    let p = PathBuf::from(path.trim());
    let size = max_size.unwrap_or(180).clamp(64, 1024);
    tokio::task::spawn_blocking(move || prepare_image_data_url(&p, size, 72))
        .await
        .map_err(|e| format!("Errore thread anteprima: {e}"))?
}

#[tauri::command]
fn scan_source(config: AppConfig) -> ScanSummary {
    scan_source_dir(&config)
}

#[tauri::command]
async fn test_api(config: AppConfig) -> ApiTestResult {
    test_api_endpoint(&config).await
}

#[tauri::command]
async fn start_sorting(
    app: AppHandle,
    state: State<'_, SorterState>,
    config: AppConfig,
) -> Result<(), String> {
    config.validate()?;

    if state
        .running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Un'elaborazione è già in corso.".to_string());
    }

    state.cancel.store(false, Ordering::SeqCst);

    // Persist config & active profile JSON automatically on start
    let profile_id = sanitize_profile_name(if config.active_category_profile.trim().is_empty() {
        "default"
    } else {
        &config.active_category_profile
    })
    .unwrap_or_else(|_| "default".to_string());
    let _ = save_categories_profile(&profiles_dir_path(&app), &profile_id, &config.categories);
    let path = config_file_path(&app);
    let _ = save_config_to(&path, &config);

    let running = Arc::clone(&state.running);
    let cancel = Arc::clone(&state.cancel);
    let hist_path = history_file_path(&app);

    tauri::async_runtime::spawn(async move {
        run_sorting_job(app, config, hist_path, running, cancel).await;
    });

    Ok(())
}

#[tauri::command]
fn get_history(app: AppHandle) -> Vec<RunHistoryEntry> {
    load_history_from(&history_file_path(&app))
}

#[tauri::command]
fn clear_history(app: AppHandle) -> Result<(), String> {
    save_history_to(&history_file_path(&app), &[])
}

#[tauri::command]
fn get_review_items(app: AppHandle, config: AppConfig) -> Result<Vec<ReviewItem>, String> {
    let hist = load_history_from(&history_file_path(&app));
    list_review_items(&config, &hist)
}

#[tauri::command]
fn apply_review(
    config: AppConfig,
    decisions: Vec<ReviewDecision>,
) -> Result<ReviewApplyResult, String> {
    apply_review_decisions(&config, &decisions)
}

#[tauri::command]
async fn start_dedup(
    app: AppHandle,
    state: State<'_, DedupState>,
    config: AppConfig,
    request: DedupRequest,
) -> Result<(), String> {
    if request.target_dir.trim().is_empty() {
        return Err("Seleziona una cartella da analizzare per i duplicati.".to_string());
    }
    if state
        .running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Una ricerca duplicati è già in corso.".to_string());
    }
    state.cancel.store(false, Ordering::SeqCst);

    let history = load_history_from(&history_file_path(&app));
    let cache_path = dedup_cache_file_path(&app);
    let running = Arc::clone(&state.running);
    let cancel = Arc::clone(&state.cancel);

    tauri::async_runtime::spawn(async move {
        run_dedup_job(app, config, request, history, cache_path, running, cancel).await;
    });

    Ok(())
}

#[tauri::command]
fn stop_dedup(state: State<'_, DedupState>) -> bool {
    if state.running.load(Ordering::SeqCst) {
        state.cancel.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

#[tauri::command]
fn move_duplicates(target_dir: String, file_paths: Vec<String>) -> Result<DedupMoveResult, String> {
    let dir = PathBuf::from(target_dir.trim());
    move_duplicates_to_folder(&dir, &file_paths)
}

#[tauri::command]
fn reset_dedup_cache(app: AppHandle) -> Result<(), String> {
    clear_dedup_cache(&dedup_cache_file_path(&app))
}

#[tauri::command]
fn scan_dedup_dir(
    app: AppHandle,
    config: AppConfig,
    target_dir: String,
    include_subfolders: bool,
) -> DedupScanSummary {
    let cache_path = dedup_cache_file_path(&app);
    scan_dedup_folder(&config, &target_dir, include_subfolders, &cache_path)
}

#[tauri::command]
fn stop_sorting(state: State<'_, SorterState>) -> bool {
    if state.running.load(Ordering::SeqCst) {
        state.cancel.store(true, Ordering::SeqCst);
        true
    } else {
        false
    }
}

#[tauri::command]
fn open_in_explorer(path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Percorso vuoto.".to_string());
    }
    let p = PathBuf::from(trimmed);
    if !p.exists() {
        return Err(format!("Il percorso non esiste: {trimmed}"));
    }
    open_file_or_dir_with_os(&p)
}

#[tauri::command]
fn reveal_in_explorer(path: String) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("Percorso file non disponibile.".to_string());
    }
    let p = PathBuf::from(trimmed);

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        if p.is_file() {
            Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{}\"", p.display()))
                .spawn()
                .map_err(|e| format!("Impossibile aprire Esplora File: {e}"))?;
            return Ok(());
        }
        if p.is_dir() {
            Command::new("explorer.exe")
                .arg(&p)
                .spawn()
                .map_err(|e| format!("Impossibile aprire Esplora File: {e}"))?;
            return Ok(());
        }
        if let Some(parent) = p.parent().filter(|parent| parent.exists()) {
            Command::new("explorer.exe")
                .arg(parent)
                .spawn()
                .map_err(|e| format!("Impossibile aprire la cartella padre: {e}"))?;
            return Ok(());
        }
        Err(format!("File non trovato: {trimmed}"))
    }

    #[cfg(not(target_os = "windows"))]
    {
        let target = if p.is_dir() {
            p
        } else {
            p.parent().map(PathBuf::from).unwrap_or(p)
        };
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Impossibile aprire la cartella: {e}"))?;
        Ok(())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(SorterState {
            running: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        })
        .manage(DedupState {
            running: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        })
        .invoke_handler(tauri::generate_handler![
            get_config,
            save_config,
            reset_config,
            list_profiles,
            switch_profile,
            create_profile,
            reload_active_profile,
            import_profile,
            delete_profile,
            open_category_json,
            open_categories_folder,
            get_browser_roots,
            browse_directory,
            create_folder_in,
            get_image_thumbnail,
            scan_source,
            test_api,
            start_sorting,
            stop_sorting,
            get_history,
            clear_history,
            get_review_items,
            apply_review,
            start_dedup,
            stop_dedup,
            scan_dedup_dir,
            move_duplicates,
            reset_dedup_cache,
            open_in_explorer,
            reveal_in_explorer
        ])
        .run(tauri::generate_context!())
        .expect("Errore durante l'avvio dell'applicazione Tauri");
}
