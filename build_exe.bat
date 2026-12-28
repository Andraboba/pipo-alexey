@echo off
rem cmd читает .bat в кодировке консоли: переключаем на UTF-8, в конце возвращаем прежнюю
rem только номер: "Active code page: 866" или "Aktive Codepage: 850." (с точкой) — set /a отбросит пробелы
for /f "tokens=2 delims=:." %%a in ('chcp') do set /a "OLD_CP=%%a" >nul
chcp 65001 >nul
rem Собирает dist\PipoAlexey.exe — один нативный exe на Rust, без Python и WebView.
rem Данные (правила сплита, настройки) лежат в dist\data рядом с exe и при пересборке не трогаются.
cd /d "%~dp0"

where cargo >nul 2>&1 || (echo Нужен Rust: https://rustup.rs & goto :fail)

echo Сборка...
rem библиотеки оставляют в exe пути к своим исходникам, а в них имя пользователя Windows — вместо папки профиля пишем ~
set "CARGO_ENCODED_RUSTFLAGS=--remap-path-prefix=%USERPROFILE%=~"
cargo build --release || goto :fail
if not exist dist mkdir dist
rem запущенный exe нельзя перезаписать, но можно переименовать — сборка не ждёт выхода из программы
rem старая копия, которая ещё запущена, не удалится — тогда берём свободное имя
del /q "dist\PipoAlexey.old*.exe" 2>nul
if exist "dist\PipoAlexey.exe" (
    move /y "dist\PipoAlexey.exe" "dist\PipoAlexey.old-%RANDOM%.exe" >nul || goto :fail
)
copy /y "target\release\PipoAlexey.exe" "dist\PipoAlexey.exe" >nul || goto :fail
del /q "dist\PipoAlexey.old*.exe" 2>nul

echo.
echo Готово: %~dp0dist\PipoAlexey.exe
chcp %OLD_CP% >nul
exit /b 0

:fail
echo Сборка не удалась
pause
chcp %OLD_CP% >nul
exit /b 1
