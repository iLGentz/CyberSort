@echo off
setlocal

:: Percorso del tuo file .exe (modifica questo percorso)
set "exe_path=C:\GIT\CyberSort\src-tauri\target\release\MinervaAIA.exe"

set /p "msg=Inserisci il messaggio di commit: "

if "%msg%"=="" (
    echo Messaggio vuoto: commit annullato.
    pause
    exit /b 1
)

git add .
if errorlevel 1 (
    echo Errore durante git add.
    pause
    exit /b 1
)

git commit -m "%msg%"
if errorlevel 1 (
    echo Errore durante git commit. Push annullato.
    pause
    exit /b 1
)

git push
if errorlevel 1 (
    echo Errore durante git push.
    pause
    exit /b 1
)

echo.
choice /c yx /n /m "Inserire Release? [Y = si, X = no]: "

:: errorlevel 2 = secondo tasto (X -> No)
if errorlevel 2 goto :fine

:: errorlevel 1 = primo tasto (Y -> Si)
echo.
set /p "tag=Tag release da creare/aggiornare (es. v0.1.0): "

if "%tag%"=="" (
    echo Tag vuoto: caricamento release annullato.
    goto :fine
)

if not exist "%exe_path%" (
    echo File .exe non trovato: "%exe_path%"
    pause
    exit /b 1
)

 gh release view "%tag%" >nul 2>&1
if not errorlevel 1 (
    echo Release "%tag%" esistente: caricamento .exe in corso...
    gh release upload "%tag%" "%exe_path%" --clobber
) else (
    echo Creazione release "%tag%" e caricamento .exe...
    gh release create "%tag%" "%exe_path%" --title "%tag%" --notes "%msg%"
)

if errorlevel 1 (
    echo Errore durante la gestione della release con gh.
    pause
    exit /b 1
)

:fine
echo.
echo Operazione completata.
pause
endlocal