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
# Esecuzione rapida completa (verifica JS + clippy + test + build + avvio app)
.\build-and-run.ps1
```

Oppure manualmente:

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
- **Controllo Foto Duplicate a 3 stadi (`Duplicati`):** individua file identici (BLAKE3), duplicati visivi e scatti a raffica (`dHash` + `pHash`), raggruppa le catene simili in cluster unici, elegge la foto migliore per nitidezza/qualità AI e sposta in sicurezza le altre copie in `_duplicates\`.
- **Profili API & Autenticazione multipli:** menu a tendina per cambiare endpoint/chiave/modello al volo, tasto `+` per crearne di nuovi senza perdere il profilo attivo e **Test connessione** end-to-end con immagine sintetica.
- **Risultati, Log & Cronologia persistente:**
  - Conteggio inline per categoria nella riga del titolo (`Risultati & Log // ...`).
  - Clic sulla singola foto per espandere le **Top 3 probabilità** restituite dal modello.
  - Pulsante **Copia nome file** su ogni riga dei log e **Apri** per selezionare il file direttamente in Esplora File (`explorer.exe /select`).
  - Pulizia automatica dei log ad ogni nuovo smistamento e sezione espandibile **Cronologia smistamenti precedenti** nel formato `[nome_cartella]_[HH:mm:ss_gg/mm/aa]`.

---

## Foto Duplicate

La tab **Duplicati** trova sia le **copie identiche** sia le **foto visivamente uguali o scatti a raffica molto simili** (es. 5 foto scattate di fila allo stesso soggetto), scegliendo **una sola foto migliore da tenere** e spostando tutte le altre in una cartella separata `_duplicates\` senza mai cancellare nulla.

Per restare velocissimo anche su migliaia di foto (e non sovraccaricare l'AI), il controllore ragiona come un **imbuto a 3 stadi**: filtra prima ciò che è facilissimo da capire matematicamente e chiama l'AI solo sui casi davvero dubbi.

```mermaid
flowchart TD
    Start["Scansione immagini valide (esclude sempre _duplicates\\)"] --> S1

    subgraph S1["STADIO 1 · Copie identiche al 100% (Millisecondi)"]
        A1["Raggruppa per peso esatto in byte"] -->|"Peso unico"| S2Input["Passa allo Stadio 2"]
        A1 -->|"Stesso peso"| A2["Calcola impronta BLAKE3 in parallelo"]
        A2 -->|"Hash uguale"| A3["Duplicato esatto -> tieni il file canonico, sposta le copie"]
        A2 -->|"Hash diverso"| S2Input
    end

    subgraph S2["STADIO 2 · Somiglianza visiva (dHash + pHash + Crop 70% + Colore)"]
        S2Input --> B1["Decodifica immagine (JPG, PNG, HEIC, DNG...) + raddrizza EXIF"]
        B1 --> B2["Calcola dHash, pHash, Crop centrale 70%, Firma Colore 27-bin, EXIF/Sequenza"]
        B2 --> B3{"Doppia soglia + Filtro Colore"}
        B3 -->|"0 .. 4 bit + colore ok"| V["Duplicato visivo sicuro -> unisci subito nel cluster"]
        B3 -->|"Vicine ≤22 · No-Meta ≤13 · Lontane ≤12"| Q["Zona dubbia / zoom / raffica -> Arbitro AI"]
        B3 -->|"Oltre soglia o colore diverso"| U["Foto diversa -> ignorata (resta unica)"]
    end

    subgraph S3["STADIO 3 · Arbitro AI + Foto migliore"]
        Q -->|"Gia nello stesso cluster"| Skip["Salta chiamata AI (transitivita)"]
        Q -->|"Coppia non ancora unita"| AI["Chiede al Decision Model: duplicate | burst_keep_best | different"]
        AI -->|"duplicate / burst"| Merge["Unisci tutte le foto collegate in 1 Cluster"]
        AI -->|"different o errore AI"| KeepBoth["Mantieni entrambe al sicuro"]
        V --> Merge
        Merge --> Best["Valuta ogni foto del cluster (AI qualità + nitidezza + risoluzione)"]
        Best --> Out["Resta 1 foto migliore (MANTENUTA ★) · Le altre N-1 vanno in _duplicates\\"]
    end
```

### Cosa usa il programma (spiegato semplice)

| Componente | Cosa fa in parole semplici | Perché è utile |
| :--- | :--- | :--- |
| **Peso file (`byte`) + `BLAKE3`** | Confronta prima la dimensione esatta; solo i file con lo stesso identico numero di byte vengono controllati con l'impronta crittografica `BLAKE3` (su più core CPU grazie a `rayon`). | Se due file hanno dimensioni diverse non possono essere identici byte-per-byte: evita il `99%` di lavoro inutile. |
| **`dHash` (9×8 pixel)** | Rimpicciolisce la foto a `9×8` in bianco e nero e controlla per ogni pixel se è più chiaro o più scuro di quello a destra (`64 bit`). | Trova istantaneamente copie ridimensionate, compresse diversamente o quasi identiche. |
| **`pHash` (32×32 DCT)** | Analizza le "forme e frequenze" principali della foto tramite trasformata 2D-DCT (`64 bit`). | Resta affidabile anche se la mano si è mossa leggermente, c'è un riflesso di luce o cambia la compressione JPEG/DNG. |
| **Crop Centrale 70%** | Calcola un `dHash` extra sulla sola zona centrale (`70%`) della foto. | Riconosce foto zoomate o ritagliate rispetto all'originale più ampio senza abbassare la precisione globale. |
| **Firma Colore (27 bin RGB)** | Crea un rapido istogramma dei colori principali e confronta i toni prima di chiamare l'AI. | Scarta in microsecondi falsi incroci in bianco e nero (es. carne rossa scura vs schermo blu). |
| **Doppia soglia EXIF + Sequenza** | Controlla se due foto sono state scattate entro `5 minuti` (EXIF) o hanno numeri consecutivi (`IMG_3612` / `IMG_3613`). Se mancano i metadati usa un fallback prudente. | È molto permissivo sulle raffiche e sugli zoom ravvicinati (`≤ 22 bit`), ma severo su foto lontane nel tempo (`≤ 12 bit`) evitando confronti inutili. |
| **Varianza Laplaciana (Nitidezza)** | Misura quanto sono netti i bordi dentro la foto (più pixel nitidi = meno mosso). | Fornisce una misura matematica oggettiva su quale foto della raffica sia davvero a fuoco. |
| **Decision Model AI (`/v1/systemone`)** | Guarda le sole coppie nella zona dubbia passate dal filtro Stadio 2 e poi dà un voto individuale di qualità (`excellent / good / poor`) a ciascuna foto del gruppo. | Distingue una vera raffica o zoom da due scene diverse simili, evitando che il modello scelga sempre "la seconda foto". |

### Come ragiona con le distanze e con le raffiche (Cluster)

CyberSort valuta la distanza (`min(dHash, pHash, crop70%)` su `64 bit`), la compatibilità cromatica e la **prossimità temporale**:

```mermaid
flowchart LR
    Z1["0 .. 4 bit + colore ok — Duplicato sicuro"] --> Z2["Vicine ≤22 / No-Meta ≤13 / Lontane ≤12 — Arbitro AI"] --> Z3["Oltre soglia o colore incompatibile — Tenute"]
```

- **Gestione metadati mancanti:** se mancano i tag EXIF (es. screenshot, foto WhatsApp), il motore prova prima la sequenza numerica del nome file (`IMG_3612` ↔ `IMG_3613`); se anche i nomi non sono sequenziali e le date file sono tutte identiche (es. copia in blocco), applica automaticamente la soglia prudente (`no_meta <= 13 bit`).
- **Esclusione cluster in UI:** se un gruppo o cluster trovato non va toccato, premi **Escludi cluster** (o **Escludi gruppo**) direttamente nella scheda **Duplicati** per conservare tutte le sue foto intatte.
- **Perché unisce a catena (Clustering transitivo):** se fai 4 scatti di fila (`Foto 1`, `Foto 2`, `Foto 3`, `Foto 4`), può capitare che la `Foto 1` e la `Foto 4` sembrino un po' più lontane tra loro, ma `1 ≈ 2`, `2 ≈ 3` e `3 ≈ 4`. Invece di ragionare a coppie scollegate (che lascerebbero vive più foto dello stesso gruppo), CyberSort usa un algoritmo **Union-Find** per fonderle in **un unico Cluster**.
- **Come sceglie l'unica foto da salvare («la più bella»):** dentro ogni cluster ogni scatto riceve un punteggio combinato (**60% valutazione AI singola foto + 40% punteggio oggettivo**, dove pesano nitidezza `60%`, megapixel `25%` e peso file `15%`). Così vince davvero lo scatto più nitido e meglio riuscito, mentre gli altri `N - 1` vengono proposti per lo spostamento in `_duplicates\`.
- **Cache locale & Log trasparente:** tutto quello che è già stato calcolato viene salvato in `dedup_cache.json` (indicizzato per dimensione e data di modifica), così rieseguendo il controllo non ricalcola nulla. Ogni controllo genera inoltre un riepilogo leggibile riga-per-riga in `dedup_last.log` per sapere cosa ha deciso il programma o il modello per ogni singola immagine.

---

## Come funziona a livello informatico

### Architettura generale
**CyberSort** è un'applicazione **Tauri v2** composta da due livelli che comunicano tramite IPC (`invoke` per comandi request/response ed `emit`/`listen` per eventi asincroni):

1. **Backend nativo Rust (`src-tauri/src/`):** gestisce filesystem, decodifica immagini/video, chiamate HTTP asincrone, stato concorrente e persistenza su disco.
2. **Frontend WebView2 (`ui/`):** interfaccia HTML/CSS/JS vanilla basata sui token e componenti di **Cyber UI Kit v0.4**, senza bundler Node a runtime. In compilazione, `tauri_build` incorpora tutta la cartella `ui/` dentro il binario finale.

### Struttura del codice

```text
CyberSort/
├── build-and-run.ps1              # Script PowerShell: check JS, clippy, test, build release e avvio app
├── README.md                      # Documentazione utente e spiegazione visiva pipeline
├── README-FOR-AI.md               # Documentazione tecnica di contesto per assistenti AI
├── src-tauri/
│   ├── Cargo.toml                 # Dipendenze Rust (tauri, reqwest, image, kamadak-exif, blake3, rayon, windows, chrono...)
│   ├── tauri.conf.json            # Configurazione finestra, bundle e frontendDist
│   ├── capabilities/default.json  # Permessi Tauri (core, dialog)
│   └── src/
│       ├── main.rs                # Entrypoint binario Windows
│       ├── lib.rs                 # Registrazione comandi Tauri e stato condiviso SorterState / DedupState
│       ├── config.rs              # AppConfig, ApiPreset, validazione e gestione profili JSON categorie
│       ├── sorter.rs              # Sniffing magic bytes, decodifica WIC/MF+EXIF, chiamate API e job smistamento
│       ├── browser.rs             # Navigazione cartelle, drive/root OS e creazione sottocartelle
│       ├── review.rs              # Scansione cartella fallback (da_rivedere) e applicazione conferme COPY/MOVE
│       ├── dedup.rs               # Motore duplicati 3 stadi (BLAKE3, dHash/pHash/Crop70%/Colore, EXIF/seq, AI cluster) + log & cache v3
│       └── history.rs             # Modello e persistenza cronologia sessioni (history.json)
└── ui/
    ├── index.html                 # Layout a 6 tab (Smistamento, Categorie, Revisione, Duplicati, Log, Impostazioni) + modali
    ├── assets/                    # Font Neuromax (.otf) e sprite SVG (93 icone)
    ├── css/
    │   ├── tokens.css             # Palette e design token Cyber UI Kit v0.4
    │   ├── style.css              # Componenti base del kit (.rail-panel, .cp-toggle, .cp-selector...)
    │   └── app.css                # Stili specifici di CyberSort (modale explorer, top-3 log, review, dedup cluster, timer)
    └── js/
        └── app.js                 # Controller UI, gestione eventi Tauri e coda lazy thumbnail
```

---

### Pipeline di decodifica immagini (multi-formato su Windows)
Prima di inviare una foto all'API, `sorter.rs` esegue `prepare_image_data_url` all'interno di `tokio::task::spawn_blocking` per non bloccare il runtime asincrono né la UI:

1. **Sniffing dei magic bytes (`sniff_file_kind`):** legge i primi 32 byte reali del file invece di fidarsi ciecamente dell'estensione:
   - **Raster standard** (`JPEG`, `PNG`, `WEBP`, `BMP`, `GIF`): decodificati con `image::ImageReader::with_guessed_format()`. L'orientamento viene corretto leggendo il tag EXIF `Orientation` (valori `2..=8`) tramite `kamadak-exif`.
   - **`HEIC` / `HEIF` / `AVIF` e RAW `DNG`/`TIFF`:** decodificati nativamente via COM usando **Windows Imaging Component (`IWICImagingFactory`)** convertendo il frame 0 a `GUID_WICPixelFormat24bppRGB` (WIC gestisce la rotazione `irot` di HEIF/HEIC, mentre per i `DNG`/`TIFF` viene poi applicato anche il tag EXIF `Orientation`).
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
| `dedup_cache.json` | Cache persistente v3 dei duplicati (`blake3`, `dHash`, `pHash`, `center_dhash`, `color_hist`, `exif_timestamp`, nitidezza per file + verdetti AI simmetrici + qualità singola foto) |
| `dedup_last.log` | Log testuale dettagliato dell'ultimo controllo duplicati (decisione riga per riga per ogni file + punteggi cluster) |
