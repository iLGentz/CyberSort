# MinervaAIA per Linux

MinervaAIA smista le foto tramite l’API di visione `/v1/systemone`. I casi con bassa confidenza finiscono in revisione. La scheda Duplicati raggruppa copie e raffiche.

## Piano di porting

1. Usare Tauri v2 con WebKitGTK. I percorsi Linux distinguono maiuscole e minuscole. Il gestore file seleziona l’elemento tramite `org.freedesktop.FileManager1` quando disponibile e apre la cartella negli altri desktop.
2. Usare la stessa decodifica per smistamento, anteprime, revisione e duplicati. GdkPixbuf con libheif legge HEIC, HEIF e AVIF. LibRaw sviluppa i DNG. FFmpeg estrae il primo fotogramma dei MOV e MP4, compresi quelli con estensione `.HEIC`.
3. Collaudare lo stesso pacchetto Flatpak su una distro Debian/Ubuntu e una non Debian, per esempio Fedora. Per il pacchetto Debian, compilare sulla distribuzione più vecchia che si vuole supportare.

## Distribuzione su più distro

**Flatpak** è il formato principale per Debian, Ubuntu, Fedora, Arch, openSUSE e le altre distribuzioni con Flatpak. Il runtime GNOME fornisce WebKitGTK e la decodifica HEIF/AVIF. Il pacchetto include FFmpeg e LibRaw per i video e i DNG. [Tauri e Flatpak](https://v2.tauri.app/distribute/flatpak/) · [Estensioni dei codec Flatpak](https://docs.flatpak.org/en/latest/extension.html#extensions-or-extension-points-defined-by-runtime).

Per la compilazione servono `flatpak`, `flatpak-builder` ed `elfutils` (fornisce `eu-strip`). Esegui questi comandi dalla directory `linux`.

```bash
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
bash build-and-run.sh --flatpak
```

Lo script compila dentro l’SDK Flatpak e crea `dist/minervaaia-<architettura>.flatpak`. Crea un pacchetto su un sistema `x86_64` per i PC Intel/AMD e uno su `aarch64` per ARM64. La macchina di build scarica il runtime e le dipendenze da Internet.

Sul computer che eseguirà l’app serve Flatpak. Al primo avvio, il runtime e i codec possono richiedere un download. Installa il file per la tua architettura e avvia l’app dal menu oppure da terminale. [Installazione di Flatpak per distribuzione](https://flatpak.org/setup/).

```bash
flatpak install --user ./dist/minervaaia-$(flatpak --default-arch).flatpak
flatpak run com.riccardo.smistafoto
```

L’app può leggere e scrivere nella home e nei punti di montaggio usuali dei dischi esterni. Per un archivio montato in un percorso personalizzato, aggiungi quel percorso ai permessi dell’app, per esempio `flatpak override --user --filesystem=/dati/foto com.riccardo.smistafoto`.

## Compilazione nativa e pacchetto Debian

Da Debian 12 o Ubuntu 24.04, installa Rust stabile tramite [rustup](https://rustup.rs/) e i pacchetti di sistema. [Requisiti Linux di Tauri](https://v2.tauri.app/start/prerequisites/).

```bash
sudo apt update
sudo apt install build-essential pkg-config libgtk-3-dev libwebkit2gtk-4.1-dev \
  libssl-dev libxdo-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev \
  heif-gdk-pixbuf libraw-bin ffmpeg
```

Su Ubuntu 24.04 installa anche i decoder HEIF e AVIF distribuiti come plugin. [Pacchetti libheif di Ubuntu 24.04](https://packages.ubuntu.com/source/noble/libheif).

```bash
sudo apt install libheif-plugin-libde265 libheif-plugin-aomdec
```

Esegui questi comandi dalla directory `linux`.

```bash
bash build-and-run.sh          # Compila e avvia se c'è una sessione grafica
bash build-and-run.sh --no-run # Compila soltanto
rustup component add clippy
bash build-and-run.sh --check  # Clippy e test Rust
```

L’eseguibile è `src-tauri/target/release/minervaaia`. Lo script controlla JavaScript se Node è presente.

Il pacchetto `.deb` con le dipendenze native viene generato in `src-tauri/target/release/bundle/deb/`.

```bash
cargo install tauri-cli --version '^2' --locked
bash build-and-run.sh --deb
```

## Collaudo su Linux

- Scegli sorgente e destinazione, quindi esegui **Test connessione** nelle Impostazioni. Il valore iniziale è `http://localhost:8888/v1/systemone`. Inserisci l’endpoint e la chiave del tuo servizio se richiesti.
- Usa copie di prova per verificare `COPY`, `MOVE`, collisioni di nome, revisione e duplicati. Prova cartelle e immagini che differiscono solo per maiuscole, una destinazione annidata e uno spostamento tra due file system. Le scansioni ricorsive saltano i link simbolici.
- Verifica anteprime, orientamento, apertura nel gestore file e ripristino dei profili al riavvio. La configurazione risiede in `$XDG_CONFIG_HOME/com.riccardo.smistafoto`, di solito `~/.config/com.riccardo.smistafoto` per l’eseguibile nativo.
- Prova un HEIC da iPhone, un AVIF, un TIFF, un DNG ProRAW e un MOV con estensione `.HEIC`. Per smistare estensioni diverse da quelle iniziali, aggiungile in **Estensioni valide**. Il supporto alle varianti DNG dipende dalla versione di LibRaw.

Il test sui codec usa una cartella di campioni con `photo.heic`, `photo.avif`, `photo.tiff`, `photo.dng` e `live.heic`. `live.heic` deve contenere il MOV di una Live Photo.

```bash
cd src-tauri
CYBERSORT_MEDIA_FIXTURES=/percorso/campioni cargo test --locked --release --lib \
  --features custom-protocol test_linux_media_fixtures -- --ignored
```
