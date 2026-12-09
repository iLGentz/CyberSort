@echo off
set /p msg="Inserisci il messaggio di commit: "

if "%msg%"=="" (
    echo Messaggio vuoto: commit annullato.
    exit /b 1
)

git add .
git commit -m "%msg%"
git push

pause