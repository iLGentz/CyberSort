#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'HELP'
Uso: bash build-and-run.sh [--no-run | --check | --flatpak | --deb]
  senza opzioni  Compila in release e avvia l'app in una sessione grafica.
  --no-run       Compila l'eseguibile senza avviarlo.
  --check        Esegue Clippy e i test Rust.
  --flatpak      Compila nell'SDK Flatpak e genera il pacchetto per più distro.
  --deb          Compila e genera il pacchetto Debian.
HELP
}

mode="${1:-}"
if (( $# > 1 )); then
  usage >&2
  exit 2
fi
case "$mode" in
  -h|--help) usage; exit 0 ;;
  ''|--no-run|--check|--flatpak|--deb) ;;
  *) usage >&2; exit 2 ;;
esac

if [[ "$(uname -s)" != Linux ]]; then
  printf '%s\n' 'Esegui questo script su Linux o in una distribuzione WSL.' >&2
  exit 1
fi

project_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
if [[ "$mode" == --flatpak ]]; then
  if ! command -v flatpak >/dev/null || ! command -v flatpak-builder >/dev/null; then
    printf '%s\n' 'Per creare il pacchetto servono Flatpak e flatpak-builder. Vedi README.md.' >&2
    exit 1
  fi

  cd -- "$project_dir"
  app_id="com.riccardo.smistafoto"
  arch="$(flatpak --default-arch)"
  output_dir="$project_dir/dist"
  work_dir="$output_dir/.flatpak/$arch"
  repo_dir="$work_dir/repo"
  bundle="$output_dir/minervaaia-$arch.flatpak"
  mkdir -p -- "$work_dir"

  flatpak-builder --user --force-clean --default-branch=stable --install-deps-from=flathub \
    --state-dir="$work_dir/state" --repo="$repo_dir" "$work_dir/build" "$app_id.json"
  flatpak build-bundle --arch="$arch" \
    --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$repo_dir" "$work_dir/minervaaia.flatpak" "$app_id" stable
  mv -f -- "$work_dir/minervaaia.flatpak" "$bundle"
  printf 'Pacchetto Flatpak in %s\n' "$bundle"
  exit 0
fi

if ! command -v cargo >/dev/null || ! command -v pkg-config >/dev/null; then
  printf '%s\n' 'Servono Rust (cargo) e pkg-config. Vedi README.md.' >&2
  exit 1
fi
if ! pkg-config --print-errors --exists gtk+-3.0 webkit2gtk-4.1 gdk-pixbuf-2.0; then
  printf '%s\n' 'Installa le dipendenze di compilazione indicate nel README.md.' >&2
  exit 1
fi

if command -v node >/dev/null; then
  node --check "$project_dir/ui/js/app.js"
fi

cd -- "$project_dir/src-tauri"
export CARGO_TARGET_DIR="$PWD/target"

case "$mode" in
  --check)
    cargo clippy --locked --release --all-targets --features custom-protocol
    cargo test --locked --release --lib --features custom-protocol
    ;;
  --deb)
    if ! cargo tauri --version >/dev/null 2>&1; then
      printf '%s\n' 'Per creare il pacchetto installa Tauri CLI v2. Vedi README.md.' >&2
      exit 1
    fi
    (cd -- "$project_dir" && cargo tauri build --bundles deb -- --locked)
    printf 'Pacchetto Debian in %s\n' "$CARGO_TARGET_DIR/release/bundle/deb"
    ;;
  *)
    cargo build --locked --release --features custom-protocol
    binary="$CARGO_TARGET_DIR/release/minervaaia"
    printf 'Eseguibile in %s\n' "$binary"
    if [[ -z "$mode" && ( -n "${DISPLAY:-}" || -n "${WAYLAND_DISPLAY:-}" ) ]]; then
      exec "$binary"
    fi
    ;;
esac
