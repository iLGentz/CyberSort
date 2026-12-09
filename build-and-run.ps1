param(
    [switch]$SkipTests,
    [switch]$NoLaunch
)

$ErrorActionPreference = "Stop"

$repoRoot = $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($repoRoot)) {
    $repoRoot = (Get-Location).Path
}

$tauriDir = Join-Path $repoRoot "src-tauri"
$appJsPath = Join-Path $repoRoot "ui\js\app.js"
$exePath = Join-Path $tauriDir "target\release\smista-foto-cyber.exe"

if (-not (Test-Path $tauriDir)) {
    throw "Cartella src-tauri non trovata in '$repoRoot'."
}

$cargoCmd = Get-Command "cargo" -ErrorAction SilentlyContinue
if ($null -ne $cargoCmd) {
    $cargo = $cargoCmd.Source
} else {
    $cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
}

if (-not (Test-Path $cargo)) {
    throw "cargo.exe non trovato. Installa Rust o aggiungilo al PATH."
}

Write-Host "=== CyberSort Build & Run ===" -ForegroundColor Cyan
Write-Host "Repo:  $repoRoot"
Write-Host "Cargo: $cargo"

$running = Get-Process -Name "smista-foto-cyber" -ErrorAction SilentlyContinue
if ($null -ne $running) {
    Write-Host "Chiusura istanze aperte di smista-foto-cyber..." -ForegroundColor Yellow
    $running | Stop-Process -Force
    Start-Sleep -Seconds 1
}

$nodeCmd = Get-Command "node" -ErrorAction SilentlyContinue
if (($null -ne $nodeCmd) -and (Test-Path $appJsPath)) {
    Write-Host "[1/4] Verifica sintassi JS (node --check)..." -ForegroundColor Cyan
    & $nodeCmd.Source --check $appJsPath
    if ($LASTEXITCODE -ne 0) {
        throw "Errore sintassi JavaScript in $appJsPath"
    }
}

Push-Location $tauriDir
try {
    if (-not $SkipTests) {
        Write-Host "[2/4] Cargo clippy (release, 0 warning)..." -ForegroundColor Cyan
        & $cargo clippy --release --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) {
            throw "cargo clippy fallito (exit code $LASTEXITCODE)."
        }

        Write-Host "[3/4] Cargo test (release --lib)..." -ForegroundColor Cyan
        & $cargo test --release --lib
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test fallito (exit code $LASTEXITCODE)."
        }
    } else {
        Write-Host "[2-3/4] Clippy e test saltati (-SkipTests)." -ForegroundColor Yellow
    }

    Write-Host "[4/4] Cargo build --release..." -ForegroundColor Cyan
    & $cargo build --release
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build fallito (exit code $LASTEXITCODE)."
    }
}
finally {
    Pop-Location
}

if (-not (Test-Path $exePath)) {
    throw "Eseguibile non trovato dopo la build: $exePath"
}

if (-not $NoLaunch) {
    $proc = Start-Process -FilePath $exePath -WorkingDirectory (Split-Path $exePath -Parent) -PassThru
    Write-Host "Avviato smista-foto-cyber.exe (PID $($proc.Id)) -> $exePath" -ForegroundColor Green
} else {
    Write-Host "Build completata (-NoLaunch) -> $exePath" -ForegroundColor Green
}
