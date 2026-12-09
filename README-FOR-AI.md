# MinervaAIA (`smista-foto-cyber`) — Technical Guide for AI Agents

This document captures the architecture, invariants, IPC contracts, external API protocols, persistence layout, and build/test pitfalls of **MinervaAIA** so an AI assistant can safely modify or extend the project without rediscovering them from scratch.

---

## 1. Stack & High-Level Architecture

- **Product / Crate:** `MinervaAIA` (`v0.5.0`, binary `MinervaAIA.exe`, crate `smista-foto-cyber`), Tauri identifier `com.riccardo.smistafoto`, Rust `edition = "2021"`.
  - **Versioning Rule (MANDATORY):** Starting from `0.4.0`, **every** modification/update must bump the version (e.g. `0.4.0` → `0.4.1`) consistently across `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `ui/index.html` (`<span class="version">vX.Y.Z-RUST</span>`), and this `README-FOR-AI.md` line.
- **Backend:** Native Rust + Tauri v2 (`src-tauri/src/`), compiled into a single standalone Windows executable (`MinervaAIA.exe`) with `ui/` embedded at compile time via `tauri_build` (`frontendDist: "../ui"`).
- **Frontend:** Zero-bundler vanilla HTML/CSS/JS (`ui/index.html`, `ui/css/*.css`, `ui/js/app.js`) using `window.__TAURI__` (`withGlobalTauri: true` in `src-tauri/tauri.conf.json`).
- **Design System:** **Cyber UI Kit v0.4** (`ui/css/tokens.css`, `ui/css/style.css`, font `NeuromaxCoolFuturisticGamingLogo-KV6LZ.otf`, 93-symbol SVG sprite `ui/assets/icons/sprite.svg`).
  - **Rule:** Treat `tokens.css` and `style.css` as read-only design-system primitives. Put all MinervaAIA-specific styling inside `ui/css/app.css`.
- **Target OS specifics:** Primary target is **Windows 10/11 (64-bit)** using WebView2, COM Windows Imaging Component (WIC), Windows Media Foundation (MF), and `explorer.exe`. Non-Windows `#[cfg(not(target_os = "windows"))]` stubs exist so library code stays portable where possible, while `HEIC`/RAW/video decoding depends on Windows COM APIs.

---

## 2. Repository Map & Module Responsibilities

```text
C:\GIT\CyberSort\
├── build-and-run.ps1              # Stop running exe, node --check, clippy (-D warnings), test, build, launch
├── README.md                      # User-facing documentation & visual overview of dedup pipeline
├── README-FOR-AI.md               # This technical reference for AI coding agents
├── src-tauri/
│   ├── Cargo.toml                 # Dependencies & crate metadata
│   ├── Cargo.lock                 # Locked dependency tree
│   ├── build.rs                   # tauri_build::build()
│   ├── tauri.conf.json            # Window config, bundle targets, identifier, frontendDist
│   ├── capabilities/default.json  # Tauri capabilities (core, dialog)
│   ├── gen/schemas/               # Generated Tauri capability schemas
│   ├── icons/                     # icon.ico / icon.png
│   └── src/
│       ├── main.rs                # Calls smista_foto_cyber_lib::run()
│       ├── lib.rs                 # AppState (SorterState, DedupState), 29 #[tauri::command] handlers
│       ├── config.rs              # AppConfig, ApiPreset, category profile CRUD, validation
│       ├── sorter.rs              # Magic-byte sniffing, WIC/MF+EXIF decoding, sorting job & API client
│       ├── browser.rs             # Embedded Folder Browser (OS roots/drives, file flags, mkdir)
│       ├── history.rs             # Session history persistence (max 50 runs, formatted labels)
│       ├── review.rs              # Fallback folder review (da_rivedere) with AI Top-3 hints & apply
│       └── dedup.rs               # 3-stage duplicate engine (BLAKE3, dHash+pHash, AI clusters, cache v2, log)
└── ui/
    ├── index.html                 # 6-tab SPA layout + #folder-modal + #lightbox-modal + #toast-stack
    ├── assets/                    # Font .otf & sprite.svg
    ├── css/
    │   ├── tokens.css             # Cyber UI Kit v0.4 tokens (do not alter)
    │   ├── style.css              # Cyber UI Kit v0.4 components (do not alter)
    │   └── app.css                # All application-specific styles
    └── js/
        └── app.js                 # Full IIFE frontend controller
```

---

## 3. Cargo Dependencies (`src-tauri/Cargo.toml`)

Key crates & features to respect:
- `serde_json = { version = "1", features = ["preserve_order"] }` — **Critical invariant:** enables `IndexMap` backing so JSON object keys in `"criteria"` preserve user-defined category order instead of alphabetical sorting (small models bias heavily toward earlier criteria). Do NOT remove `preserve_order`.
- `tokio = { version = "1", features = ["sync", "time", "rt-multi-thread"] }` — **Note:** `macros` feature is NOT enabled, so `#[tokio::test]` does NOT compile. Async unit tests must use `#[test]` + `tokio::runtime::Runtime::new().unwrap().block_on(...)`.
- `reqwest = { version = "0.12", default-features = false, features = ["json", "rustls-tls"] }` — uses `rustls-tls` (no OpenSSL dependency).
- `image = { version = "0.25", default-features = false, features = ["jpeg", "png", "webp", "bmp"] }`.
- `kamadak-exif = "0.6"` — EXIF `Orientation` parsing.
- `blake3 = "1"` & `rayon = "1"` — parallel exact hashing and perceptual hashing in `dedup.rs`.
- `chrono = { version = "0.4", default-features = false, features = ["clock"] }`.
- `windows = "0.62"` (Windows only) — `Win32_Foundation`, `Win32_Graphics_Imaging`, `Win32_Media_MediaFoundation`, `Win32_Storage_FileSystem`, `Win32_System_Com`.

*(Historical note: do NOT add `img_hash` — it pulls legacy `image 0.23` and lacks HEIC/DNG decoding. SQLite is also intentionally absent; persistence uses JSON files in `%APPDATA%`.)*

---

## 4. Tauri IPC Contract (`src-tauri/src/lib.rs`)

### Managed States
- `SorterState { running: Arc<AtomicBool>, cancel: Arc<AtomicBool> }`
- `DedupState { running: Arc<AtomicBool>, cancel: Arc<AtomicBool> }`
Both use atomic `compare_exchange(false, true, ...)` mutual exclusion and RAII `RunningGuard` structs that reset `running` to `false` on any return path.

### Registered Commands (30 total)
Tauri maps Rust snake_case parameter names to camelCase in JS `invoke(cmd, args)`:

1. **Config & API Presets**
   - `get_config() -> AppConfig` (ensures `default.json` exists and loads active category profile)
   - `save_config(config: AppConfig) -> Result<AppConfig, String>` (validates, saves active profile `.json` + `config.json`)
   - `reset_config() -> Result<AppConfig, String>`
2. **Category Profiles (`%APPDATA%\com.riccardo.smistafoto\categorie\*.json`)**
   - `list_profiles() -> Vec<CategoryProfileInfo>` (`default` first, then case-insensitive sorted)
   - `switch_profile(profile_id: String) -> Result<AppConfig, String>`
   - `create_profile(name: String, categories: Vec<CategoryItem>) -> Result<AppConfig, String>`
   - `reload_active_profile() -> Result<AppConfig, String>`
   - `import_profile(source_path: String) -> Result<AppConfig, String>` (supports array `[{name, description}]`, `{"categories": [...]}`, or `{name: description}` map)
   - `delete_profile(profile_id: String) -> Result<AppConfig, String>` (`default` cannot be deleted)
   - `open_category_json(profile_id: String) -> Result<String, String>`
   - `open_categories_folder() -> Result<String, String>`
3. **Folder Browser & Thumbnails**
   - `get_browser_roots() -> Vec<BrowserRoot>`
   - `browse_directory(path: String, valid_extensions: Vec<String>) -> Result<BrowseResult, String>`
   - `create_folder_in(parent_path: String, name: String) -> Result<String, String>`
   - `get_image_thumbnail(path: String, max_size: Option<u32>) -> Result<String, String>` (`max_size` clamped `64..=1024`, JPEG quality `72`, blocking work offloaded to `tokio::task::spawn_blocking`)
4. **Sorting**
   - `scan_source(config: AppConfig) -> ScanSummary`
   - `test_api(config: AppConfig) -> ApiTestResult` (sends synthetic `64x64` JPEG `POST` to verify full endpoint pipeline)
   - `start_sorting(config: AppConfig) -> Result<(), String>`
   - `stop_sorting() -> bool`
5. **History & Fallback Review**
   - `get_history() -> Vec<RunHistoryEntry>`
   - `clear_history() -> Result<(), String>`
   - `get_review_items(config: AppConfig) -> Result<Vec<ReviewItem>, String>` (reads `<dest_dir>/<fallback_folder>` and joins newest Top-3 scores from `history.json`)
   - `apply_review(config: AppConfig, decisions: Vec<ReviewDecision>) -> Result<ReviewApplyResult, String>` (uses `config.action` `copy` or `move` with collision protection)
6. **Duplicates (3-Stage Dedup)**
   - `scan_dedup_dir(config: AppConfig, target_dir: String, include_subfolders: bool) -> DedupScanSummary` (counts valid/ignored/cached images skipping `_duplicates`)
   - `start_dedup(config: AppConfig, request: DedupRequest) -> Result<(), String>`
   - `stop_dedup() -> bool`
   - `move_duplicates(target_dir: String, file_paths: Vec<String>) -> Result<DedupMoveResult, String>`
   - `reset_dedup_cache() -> Result<(), String>`
7. **OS Explorer Helpers**
   - `open_in_explorer(path: String) -> Result<(), String>`
   - `reveal_in_explorer(path: String) -> Result<(), String>` (uses `explorer.exe /select,"<path>"` on Windows)

### Asynchronous Event Channels
- **`sort-event`** (`sorter::SortEvent`, tagged `"kind"`):
  - `started { total }`
  - `photo_stage { index, total, filename, percent, stage, preview_data_url }` (`preview_data_url` is `Some` at 45% with max 192px JPEG q65)
  - `processed { index, total, filename, file_path, category, probability, is_fallback, is_excluded, action, top_scores }`
  - `error { index, total, filename, file_path, message }`
  - `finished { processed, excluded, errors, cancelled, counts, history_id }`
- **`dedup-event`** (`dedup::DedupEvent`, tagged `"kind"`):
  - `stage { stage, title, detail, current, total }`
  - `finished { report: Box<DedupReport> }` (serialized identically as `{ kind: "finished", report: { ... } }`; `Box` keeps enum size Clippy-clean)
  - `error { message }`

---

## 5. External `/v1/systemone` AI Protocol

MinervaAIA does **not** use OpenAI chat-completions free-text JSON. It talks to a structured classification endpoint (`/v1/systemone`, e.g., `http://127.0.0.1:1234/v1/systemone` or `http://localhost:8888/v1/systemone`) with optional `Authorization: Bearer <api_key>`.

### A. Single-Image Sorting (`sorter.rs`)
- **Request:**
  ```json
  {
    "model": "<cfg.model>",
    "state": "<cfg.state_prompt>",
    "images": ["data:image/jpeg;base64,..."],
    "questions": {
      "categoria": {
        "type": "choice",
        "instructions": "<cfg.instructions_prompt>",
        "criteria": { "<cat1>": "<desc1>", "<cat2>": "<desc2>" }
      }
    }
  }
  ```
- **Response:** parses `answers.categoria.{choice, probabilities}`. Extracts Top-3 sorted scores; if `prob < cfg.threshold`, assigns `cfg.fallback_folder` (e.g. `da_rivedere`).

### B. Dedup Stage 3 Pair Arbitration (`dedup.rs`)
- **Primary Request:** sends `"images": [data_url_a, data_url_b]`, metadata in `"state"` (filename, W×H, size, category, distance), and two `choice` questions:
  - `questions.verdict`: `duplicate | burst_keep_best | different`
  - `questions.preferred_file`: `A | B`
- **Multi-image Fallback:** if the server returns HTTP `400` or `422` (single-image backends), `arbitrate_pair_with_ai` builds a side-by-side JPEG composite `[Foto A | Foto B]` (`encode_side_by_side_composite`, max 512px per side + 4px dark divider) and retries once.
- **Parser:** supports both `/v1/systemone` (`answers.verdict` + `answers.preferred_file`) and direct `{ "verdict", "preferred_file", "reason", "confidence" }` JSON.
- **Safety:** HTTP/network/timeout errors emit `ai_error_fallback` (`verdict: Some(Different)`, `preferred_file: "NONE"`) keeping both files untouched, and are **never** cached.

### C. Dedup Stage 3 Single-Image Quality Scoring (`evaluate_photo_quality_ai`)
- Small vision models (e.g. `d1-2b`) exhibit strong positional bias toward `"B"` in A/B comparisons.
- For each merged duplicate cluster, each member is also scored individually via `questions.photo_quality` (`excellent | good | poor`), computing `ai_score = (P(excellent) + 0.5 * P(good)).clamp(0.0, 1.0)`. Errors return `None` cleanly so objective metrics take over.

---

## 6. Image & Video Decoding Pipeline (`sorter.rs`)

Both sorting and dedup reuse `sorter::open_image_any(path)`:
1. **`sniff_file_kind(path)`** inspects the first 32 magic bytes rather than trusting extensions:
   - `StandardRaster` (`JPEG`, `PNG`, `WEBP`, `BMP`, `GIF`): `image::ImageReader::with_guessed_format()` + `read_exif_orientation` + `apply_exif_orientation`, falling back to `decode_with_wic`.
   - `HeifImage` (`ftyp` brands `heic`, `heix`, `hevc`, `hevx`, `heim`, `heis`, `mif1`, `msf1`, `avif`, `avis`): decoded via Windows WIC (`decode_with_wic`, WIC applies HEIF `irot` rotation automatically).
   - `RawOrTiff` (`II*\0`, `MM\0*`, Apple ProRAW `.DNG`): decoded via `decode_with_wic` **followed by** explicit `read_exif_orientation` + `apply_exif_orientation` (WIC does NOT auto-rotate `.DNG` frames cleanly).
   - `VideoQuickTimeOrMp4` (`ftyp` brands `qt  `, `mp41`, `mp42`, `isom`, `iso2`, `M4V `, `avc1`, `3gp*` — e.g. iOS Live Photos misnamed `.HEIC`): frame 0 extracted via **Windows Media Foundation** (`IMFSourceReader`, RGB32, honoring `MF_MT_DEFAULT_STRIDE` and `MF_MT_VIDEO_ROTATION`).
   - `XmlOrPlist` / `Empty`: rejected with clean diagnostic error strings instead of opaque decoder crashes.
2. **Thread safety / async blocking:** Image decode & resize always run inside `tokio::task::spawn_blocking` or `rayon` worker threads, never on the async runtime or UI thread.

---

## 7. Deduplication Engine Deep Dive (`src-tauri/src/dedup.rs`)

- **Scan Exclusion:** `collect_valid_images_skipping_duplicates` always skips any directory named `_duplicates` (case-insensitive) so re-runs never re-scan quarantined copies.
- **Stage 1 (Exact Byte Duplicates):**
  - Groups by `size_bytes`, discards singletons, computes streaming 64KB-buffered `blake3` in parallel via `rayon`.
  - Canonical selection order: `(mtime_secs, mtime_nanos, path.len(), path.to_lowercase())`. Non-canonical duplicates are suppressed from Stage 2.
- **Stage 2 (`dHash` + `pHash` + Center-Crop 70% + RGB Histogram + Temporal Proximity):**
  - `compute_dhash_64`: 9×8 grayscale downsample, 64 horizontal gradient bits.
  - `compute_phash_64`: 32×32 grayscale 2D DCT-II top-left 8×8, 63 AC coefficients compared against the **AC mean** (avoiding median collapse on flat/gradient images).
  - `compute_center_dhash_64`: 64-bit `dHash` on the central `70% × 70%` crop (`crop_imm` from `15%` margin), matching zoomed/cropped pairs via `crop_dist = min(hamming(A.center, B.full), hamming(A.full, B.center), ...)` without loosening global thresholds.
  - `compute_color_hist` / `color_hist_distance`: 27-bin trilinear RGB color histogram on a `48×48` downsample (`u16` summing to `1000`, normalized L1 distance `0.0..=1.0`) to reject gray-similar but color-mismatched false positives before AI arbitration.
  - `compute_image_quality_score`: 512px max grayscale, combines Laplacian variance (`0.7`) and luma std-dev (`0.3`) times an exposure clipping factor.
  - **Temporal / Sequence Proximity & No-Metadata Fallback (`PairProximity`):**
    1. `ExifClose` (`|exif_a - exif_b| <= 300s` via `read_exif_capture_timestamp` reading `DateTimeOriginal` / `DateTimeDigitized` / `DateTime`) or `Distant` (`> 300s`).
    2. When EXIF is missing on either side: `SequenceClose` (same normalized filename prefix + trailing number gap `<= 25`, with Apple `IMG_E` normalized to `img_`), else `MtimeClose` (`<= 120s` ONLY when `compute_mtime_reliability` confirms timestamps are not bulk-copied), else conservative `NoMeta`.
  - **Dual Thresholds (`Stage2Thresholds`):**
    - `DEFAULT_VISUAL_THRESHOLD = 4` (auto fast-path additionally requires `full_dist <= 4 && dhash_dist.max(phash_dist) <= 20 && color_dist <= COLOR_VISUAL_MAX (0.25)`).
    - `ExifClose | SequenceClose | MtimeClose`: `eff_dist <= DEFAULT_AMBIGUOUS_CLOSE_MAX (22)` and `color_dist <= COLOR_CLOSE_MAX (0.50)`.
    - `NoMeta`: `full_dist <= DEFAULT_AMBIGUOUS_NOMETA_MAX (13)` (`color_dist <= 0.34`) or `crop_asym <= DEFAULT_CROP_NOMETA_MAX (10)` (`color_dist <= 0.30`).
    - `Distant`: `full_dist <= DEFAULT_AMBIGUOUS_DISTANT_MAX (12)` (`color_dist <= 0.32`) or `crop_asym <= DEFAULT_CROP_DISTANT_MAX (8)` (`color_dist <= 0.28`).
    - Pairs with `eff_dist > 10` (or `> 12` when close) require `aspect_ratio_compatible <= 1.6`.
  - `DedupRequest` supports `visual_threshold`, `ambiguous_max` (close max), `ambiguous_distant_max`, and `max_ai_pairs` (`DEFAULT_MAX_AI_PAIRS = 200`).
  - `StageStats` also tracks `stage2_close_pairs`, `stage2_distant_pairs`, `stage2_color_rejected`.
- **Stage 3 (Transitive Clustering + Single Winner):**
  - `DisjointSet` Union-Find is pre-seeded with Stage 2 `visual_duplicate` edges.
  - Ambiguous pairs are processed sorted by `eff_dist` ascending; pairs already in the same component skip HTTP calls (`stats.stage3_transitive_skipped += 1`).
  - Confirmed `Duplicate` / `BurstKeepBest` edges call `uf.union(...)`.
  - Connected components of size `>= 2` become `DuplicateCluster` objects. Within each cluster, objective score `0.60*norm_sharpness + 0.25*norm_log_pixels + 0.15*norm_log_bytes` combines with single-image `ai_score`: `0.60*ai + 0.40*obj` (or `obj` alone when AI is off/unavailable). Highest score is `best` (`is_best = true`), rest are `duplicates`.
  - Only non-merged pairs (`ai_different`, `ai_error_fallback`, `ambiguous_pending`) remain in `DedupReport.similar_pairs` for the UI; all evaluated edges are still logged in `dedup_last.log`.
- **Safe Move (`move_duplicates_to_folder`):** moves selected paths into `<target_dir>/_duplicates/` using `sorter::copy_or_move_file` (`"move"`) with `resolve_unique_dest_in_dir` (`name_2.ext`, etc.), skipping files already inside `_duplicates/` or non-existent paths.
- **Persistent Cache (`DEDUP_CACHE_VERSION = 3`):**
  - Stored at `%APPDATA%\com.riccardo.smistafoto\dedup_cache.json`.
  - Auto-wipes on load if `version != DEDUP_CACHE_VERSION`.
  - File cache entry matches `(size_bytes, mtime_secs, mtime_nanos)` and stores `blake3`, `dhash`, `phash`, `center_dhash`, `color_hist`, `exif_timestamp`, `exif_checked`, `sharpness`, `width`, `height`.
  - Pair verdicts use symmetric key `(min_fp, max_fp, model)` flipping `"A" <-> "B"` cleanly. Single-image quality cache uses `"{fp}::{model}"`.

---

## 8. Frontend Conventions (`ui/index.html`, `ui/css/app.css`, `ui/js/app.js`)

- **6 Tabs:** `dashboard` (`Smistamento`), `categories` (`Categorie`), `review` (`Revisione`), `dedup` (`Duplicati`), `logs` (`Risultati & Log`), `settings` (`Impostazioni`, `.tab--right`).
- **Thumbnails & Modals:**
  - `#folder-modal` uses `.rail-panel` constrained by `grid-template-rows: minmax(0, 1fr)` and `min-height: 0` so internal grids scroll smoothly without pushing footer buttons off-screen.
  - `#lightbox-modal` requests up to `960px` via `get_image_thumbnail` (`clamp(64, 1024)`).
  - Lazy grid/cluster thumbnails share `thumbCache` (LRU capped at `200` data URLs) and `IntersectionObserver` (`rootMargin: '200px'`).
- **Dedup UI Layout & Cluster State:** `data-screen="dedup"` mirrors the `dashboard` tab (`kpi-grid` of 4 rail-panels + `grid-wide` `DEDUP IO` & `PIPELINE` panels + `RESULTS` rail-panel). State uses `dedupExactChecks` (`Set`), `dedupClusterKeepers` (`Map<clusterId, keptPath>`), `dedupClusterMoves` (`Set`), `dedupExcludedClusters` (`Set`), `dedupExcludedExactGroups` (`Set`), `dedupPairChoices` (`Map`). `ai_different` pairs are hidden from `Tutti` and shown in `Diversi / Sicuri` (`#dedup-diff-count`). Clicking `Escludi cluster` / `Escludi gruppo` dims the card and removes its paths from pending moves without deleting anything. Clicking `Tieni questa` on an active cluster member swaps the keeper and marks the other `N - 1` files.
- **Filesystem Safety:** When `source_dir` overlaps `dest_dir` (e.g. re-sorting `da_rivedere`), `sorter::paths_refer_to_same_file` checks canonical paths before moving/copying and returns `Ok(false)` (`in_place`) to prevent Windows `os error 32` self-overwrite/deletion.

---

## 9. Persistence Layout (`%APPDATA%\com.riccardo.smistafoto\`)

| File / Folder | Owner Module | Purpose |
| :--- | :--- | :--- |
| `config.json` | `config.rs` | Active settings, API presets, valid extensions, prompts, active profile ID |
| `categorie\*.json` | `config.rs` | Ordered category JSON profiles (`default.json` auto-created if missing) |
| `history.json` | `history.rs` | Last 50 sorting runs with per-file `top_scores` (used by logs & `Revisione` tab) |
| `dedup_cache.json` | `dedup.rs` | Cache v3 for file hashes/crop/color/exif/sharpness + symmetric AI verdicts + single-image quality |
| `dedup_last.log` | `dedup.rs` | Overwritten on every dedup run; lists stage timings, cluster scores, and 1 line per file |

---

## 10. Build, Test, Lint & Pitfalls Checklist

1. **Standard Build Script:** Run `powershell .\build-and-run.ps1` from `C:\GIT\CyberSort` (supports `-SkipTests` and `-NoLaunch`).
2. **Stop Running App First:** On Windows, `target\release\MinervaAIA.exe` is file-locked while open (and WebView2 returns `0x800700AA` if a second instance tries to share the same WebView2 user-data dir). Always `Stop-Process -Name "MinervaAIA" -Force` before `cargo build --release`.
3. **Strict Clippy Gate:** `cargo clippy --release --all-targets -- -D warnings` must pass with **zero warnings** (`clippy::too_many_arguments`, `large_enum_variant`, `manual_clamp`, `type_complexity`, `manual_flatten` are enforced).
4. **Test Suite:** `cargo test --release --lib` (currently 28 unit tests across `config`, `sorter`, `browser`, `history`, `review`, `dedup`). Use `node --check ui\js\app.js` for frontend syntax checks.
5. **Windows PowerShell 5.1 Shell Rules:** Do not chain commands with `&&` or `||` in PowerShell scripts meant for Windows 10/11 default shell; use `; if ($LASTEXITCODE -ne 0) { ... }`.
6. **Public Repo Hygiene Note:** `ApiPreset::default()` / `AppConfig::default()` in `src-tauri/src/config.rs` retains legacy default values (`api_key`, default Desktop paths) for backwards compatibility; inspect before making sensitive-credential changes.
