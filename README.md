# CyberSort (`Smista Foto Cyber`)

Applicazione desktop per Windows sviluppata in **Rust + Tauri v2** con interfaccia **Cyber UI Kit v0.4**, progettata per classificare e organizzare automaticamente raccolte fotografiche tramite un'API locale o remota di visione/classificazione (`/v1/systemone`), senza alcuna dipendenza da Python a runtime.

---

## Download e Installazione

### Opzione 1 — Scaricare l'eseguibile pronto (consigliata, nessuna installazione)

1. Vai alla pagina delle release su GitHub:  
   **https://github.com/iLGentz/CyberSort/releases**
2. Scarica l'eseguibile **`smista-foto-cyber.exe`**.
3. Avvialo direttamente con un doppio clic: interfaccia HTML/CSS/JS, font, icone SVG e motore Rust sono già tutti incorporati dentro quel singolo file `.exe`.

#### Requisiti sul PC di destinazione
- **Sistema operativo:** Windows 10 / 11 (64-bit).
- **Microsoft Edge WebView2 Runtime:** già preinstallato su Windows 11 e sulla maggior parte dei PC Windows 10 (in caso mancasse, Windows propone l'installazione automatica).
- **Endpoint API del modello attivo:** un server compatibile con `/v1/systemone` (di default `http://localhost:8888/v1/systemone`, configurabile anche su IP in rete locale dalla tab **Impostazioni**).
- **Codec Windows opzionali per foto Apple:** per `.JPG`, `.PNG`, `.WEBP`, `.BMP`, `.JFIF` non serve nulla; per decodificare file `.HEIC` / `.HEIF` ed eventuali clip video QuickTime (`hvc1`) rinominati `.HEIC` servono le estensioni gratuite Microsoft Store **HEIF Image Extensions** e **HEVC Video Extensions**.

---

### Opzione 2 — Compilare da sorgente

#### Prerequisiti
1. **Git**
2. **Rust toolchain (`rustup` + `cargo`)**:
   ```powershell
   winget install --id Rustlang.Rustup -e --accept-source-agreements --accept-package-agreements
   ```
3. **Visual Studio 2022 Build Tools** (workload C++ per il linker `link.exe` di MSVC):
   ```powershell
   winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
   ```

#### Comandi di build, test e lint (PowerShell)
```powershell
git clone https://github.com/iLGentz/CyberSort.git
cd CyberSort\src-tauri

# Controllo statico (0 warning ammessi)
cargo clippy --release --all-targets -- -D warnings

# Esecuzione della suite di test
cargo test --release --lib

# Compilazione eseguibile ottimizzato
cargo build --release
```

Al termine, l'eseguibile finale si trova in:
```text
src-tauri\target\release\smista-foto-cyber.exe
```

---

## Funzionalità principali

- **Modalità `COPY` e `MOVE`:** copia sicura (mantiene gli originali) oppure spostamento diretto, con avviso visivo in modalità `MOVE`.
- **Scansione ricorsiva (`Includi sottocartelle`):** analizza un'intera gerarchia di cartelle evitando automaticamente loop se la cartella di destinazione è interna alla sorgente.
- **Soglia di confidenza & fallback (`da_rivedere`):** se la probabilità restituita dal modello è inferiore alla soglia impostata (default `60%`), il file viene inviato nella cartella di fallback personalizzabile.
- **Gestione automatica dei file esclusi (`esclusi`):** tutti i file con estensione non presente tra le `Estensioni valide` vengono comunque copiati o spostati in `<destinazione>\esclusi\`.
- **Telemetria in tempo reale:** barra di avanzamento per singola foto, **anteprima live a bassa risoluzione (`96×96`)** dell'immagine in elaborazione, contatore `FOTO X / Y`, contatori live per categoria e **Tempo totale di elaborazione** (`mm:ss.d` + media `s / file`).
- **Browser cartelle integrato con anteprime reali:** il pulsante **Sfoglia** apre un selettore Cyber UI scrollabile che mostra sia le sottocartelle sia tutti i file con miniature reali (`.JPG`, `.PNG`, `.WEBP`, `.BMP`, `.HEIC`, `.HEIF`, `.DNG`, ecc.) e badge di validità.
- **Categorie ordinate per priorità + ricerca + profili JSON:**
  - Riordino `▲ / ▼` con preservazione dell'ordine esatto inviato al modello.
  - Ricerca istantanea per nome categoria.
  - Profili multipli JSON (`default.json` e profili personalizzati) con apertura diretta nell'editor di sistema, importazione e ricarica da disco.
- **Modalità Revisione (`da_rivedere`):** tab dedicata per ispezionare i file finiti nella cartella fallback con miniatura cliccabile (zoom lightbox), suggerimenti AI Top-3 salvati nella cronologia, cambio o conferma categoria e applicazione in modalità `COPY` o `MOVE` coerente con la configurazione attiva.
- **Profili API & Autenticazione multipli:** menu a tendina per cambiare endpoint/chiave/modello al volo, tasto `+` per crearne di nuovi senza perdere il profilo attivo e **Test connessione** end-to-end con immagine sintetica.
- **Risultati, Log & Cronologia persistente:**
  - Conteggio inline per categoria nella riga del titolo (`Risultati & Log // ...`).
  - Clic sulla singola foto per espandere le **Top 3 probabilità** restituite dal modello.
  - Pulsante **Copia nome file** su ogni riga dei log e **Apri** per selezionare il file direttamente in Esplora File (`explorer.exe /select`).
  - Pulizia automatica dei log ad ogni nuovo smistamento e sezione espandibile **Cronologia smistamenti precedenti** nel formato `[nome_cartella]_[HH:mm:ss_gg/mm/aa]`.

---

## Come funziona a livello informatico

### Architettura generale
**CyberSort** è un'applicazione **Tauri v2** composta da due livelli che comunicano tramite IPC (`invoke` per comandi request/response ed `emit`/`listen` per eventi asincroni):

1. **Backend nativo Rust (`src-tauri/src/`):** gestisce filesystem, decodifica immagini/video, chiamate HTTP asincrone, stato concorrente e persistenza su disco.
2. **Frontend WebView2 (`ui/`):** interfaccia HTML/CSS/JS vanilla basata sui token e componenti di **Cyber UI Kit v0.4**, senza bundler Node a runtime. In compilazione, `tauri_build` incorpora tutta la cartella `ui/` dentro il binario finale.

### Struttura del codice

```text
CyberSort/
├── src-tauri/
│   ├── Cargo.toml                 # Dipendenze Rust (tauri, reqwest, image, kamadak-exif, windows, chrono...)
│   ├── tauri.conf.json            # Configurazione finestra, bundle e frontendDist
│   ├── capabilities/default.json  # Permessi Tauri (core, dialog)
│   └── src/
│       ├── main.rs                # Entrypoint binario Windows
│       ├── lib.rs                 # Registrazione comandi Tauri e stato condiviso SorterState
│       ├── config.rs              # AppConfig, ApiPreset, validazione e gestione profili JSON categorie
│       ├── sorter.rs              # Sniffing magic bytes, decodifica WIC/MF, chiamate API, preview e job smistamento
│       ├── browser.rs             # Navigazione cartelle, drive/root OS e creazione sottocartelle
│       ├── review.rs              # Scansione cartella fallback (da_rivedere) e applicazione conferme COPY/MOVE
│       └── history.rs             # Modello e persistenza cronologia sessioni (history.json)
└── ui/
    ├── index.html                 # Layout a 5 tab (incl. Revisione) + modali Folder Browser e Lightbox
    ├── assets/                    # Font Neuromax (.otf) e sprite SVG (93 icone)
    ├── css/
    │   ├── tokens.css             # Palette e design token Cyber UI Kit v0.4
    │   ├── style.css              # Componenti base del kit (.rail-panel, .cp-toggle, .cp-selector...)
    │   └── app.css                # Stili specifici di CyberSort (modale explorer, top-3 log, timer)
    └── js/
        └── app.js                 # Controller UI, gestione eventi Tauri e coda lazy thumbnail
```

---

### Pipeline di decodifica immagini (multi-formato su Windows)
Prima di inviare una foto all'API, `sorter.rs` esegue `prepare_image_data_url` all'interno di `tokio::task::spawn_blocking` per non bloccare il runtime asincrono né la UI:

1. **Sniffing dei magic bytes (`sniff_file_kind`):** legge i primi 32 byte reali del file invece di fidarsi ciecamente dell'estensione:
   - **Raster standard** (`JPEG`, `PNG`, `WEBP`, `BMP`, `GIF`): decodificati con `image::ImageReader::with_guessed_format()`. L'orientamento viene corretto leggendo il tag EXIF `Orientation` (valori `2..=8`) tramite `kamadak-exif`.
   - **`HEIC` / `HEIF` / `AVIF` e RAW `DNG`/`TIFF`:** decodificati nativamente via COM usando **Windows Imaging Component (`IWICImagingFactory`)** convertendo il frame 0 a `GUID_WICPixelFormat24bppRGB` (WIC gestisce nativamente anche la rotazione `irot` del container HEIF).
   - **Video QuickTime / MP4 rinominati `.HEIC`** (tipico dei Live Photo esportati da iOS, con atom `ftypqt  ` e codec `hvc1`): estratti tramite **Windows Media Foundation (`IMFSourceReader`)** impostando `MF_BYTESTREAM_CONTENT_TYPE` e `MFVideoFormat_RGB32`, gestendo stride negativo/positivo e rotazione `MF_MT_VIDEO_ROTATION` per ricavare il primo frame RGB.
   - **File metadata Apple `.AAE` / XML o file vuoti:** riconosciuti e segnalati con errore diagnostico leggibile invece di un crash generico del decoder.
2. **Ridimensionamento e codifica:** l'immagine viene ridimensionata proporzionalmente entro `max_size` (default `768px`) con `FilterType::Triangle`, compressa in JPEG in memoria (`jpeg_quality` default `85`) e trasformata in Data URL (`data:image/jpeg;base64,...`).

---

### Protocollo API & ordine delle categorie
Il payload inviato in `POST` tramite `reqwest` (`rustls-tls`) verso `api_url` (con header opzionale `Authorization: Bearer <api_key>`) ha questa struttura:

```json
{
  "model": "default",
  "state": "Classifica la fotografia allegata.",
  "images": ["data:image/jpeg;base64,..."],
  "questions": {
    "categoria": {
      "type": "choice",
      "instructions": "Qual è la categoria principale di questa fotografia?",
      "criteria": {
        "prima_categoria": "descrizione...",
        "seconda_categoria": "descrizione..."
      }
    }
  }
}
```

- **Preservazione dell'ordine (`preserve_order`):** `serde_json` è compilato con la feature `preserve_order` (basata su `IndexMap`), garantendo che l'oggetto JSON `"criteria"` mantenga **esattamente** l'ordine impostato dall'utente invece di essere riordinato alfabeticamente.
- **Soglia e Top-3 (`extract_top_scores`):** dalla risposta `answers.categoria` legge `choice` e `probabilities`. Se la probabilità della scelta è `< threshold`, assegna la cartella `fallback_folder` (`da_rivedere`); in parallelo ordina tutte le probabilità in ordine decrescente ed estrae le prime 3 (`CategoryScore`) da mostrare espandendo la riga nei log.
- **Test connessione (`test_api_endpoint`):** invia una vera `POST` con una mini-immagine sintetica JPEG `64x64` così da verificare l'intera pipeline (autenticazione, URL e formato della risposta) ed evitare falsi errori `404`/`405` tipici di una semplice `GET`.

---

### Concorrenza, sicurezza sul filesystem e bus eventi
- **Mutua esclusione e cancellazione:** `SorterState` mantiene due `Arc<AtomicBool>` (`running` acquisito tramite `compare_exchange` e rilasciato da un RAII `RunningGuard`, e `cancel` controllato prima di ogni file e prima di ogni scrittura).
- **Protezione percorso sorgente/destinazione:** `collect_files` esclude la cartella `dest_dir` canonica quando incontra sottocartelle per evitare loop infiniti.
- **Gestione collisioni (`resolve_dest_path`):** se due file in sottocartelle diverse hanno lo stesso nome, viene aggiunto un suffisso incrementale (`nome_2.ext`, `nome_3.ext`, ...).
- **Protezione da auto-copia/auto-spostamento (`paths_refer_to_same_file`):** confronta i percorsi canonici (`fs::canonicalize`) prima di eseguire copia o spostamento; se sorgente e destinazione puntano allo stesso identico file (es. rismistando `da_rivedere` dentro la sua cartella padre), il file viene lasciato sul posto (`Ok(false)` → stato `in_place`), evitando l'errore Windows `os error 32` e possibili cancellazioni accidentali in modalità `move`.
- **Eventi live:** il backend emette eventi `sort-event` (`started`, `photo_stage`, `processed`, `error`, `finished`) consumati dal frontend in `app.js`.

---

### Browser cartelle integrato e anteprime lazy
- Il modale **Sfoglia** interroga `browse_directory` (che separa cartelle e file con `is_valid_image` e `is_previewable`) e `get_browser_roots` (cartelle utente + dischi attivi).
- Le miniature vengono caricate tramite `get_image_thumbnail` (`maxSize = 180`, qualità JPEG `72`) usando un `IntersectionObserver` (`rootMargin: '200px'`), una coda limitata a **3 richieste simultanee**, un contatore di generazione per scartare risposte obsolete al cambio cartella e una cache LRU in memoria fino a **200 miniature**.

---

### Persistenza su disco
Tutti i file di configurazione e cronologia vengono salvati nella directory utente gestita da Tauri (`%APPDATA%\com.riccardo.smistafoto\`):

| File / Cartella | Scopo |
| :--- | :--- |
| `config.json` | Configurazione attiva (`source_dir`, `dest_dir`, `action`, `threshold`, `api_presets`, estensioni, prompt, profilo attivo) |
| `categorie\*.json` | Profili JSON delle categorie (in ingresso accetta sia array `[{"name", "description"}]`, sia `{"categories": [...]}` sia mappa `{"nome": "descrizione"}`) |
| `history.json` | Archivio delle ultime **50** esecuzioni complete di stato, contatori e dettaglio file |
