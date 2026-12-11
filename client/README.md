# DeepUpgrade Client (Tauri)

Кроссплатформенный десктопный клиент для DeepSeek на Tauri v2 (Rust + системный WebView) со скрытым фоновым браузерным транспортом.

## Архитектура

- **Интерфейс (`ui/`)**: чистый HTML/CSS/JS без сборщиков и Electron-оверхеда (~30–70 МБ ОЗУ).
- **Ядро (`src-tauri/src/`)**: чистый Rust без зависимости от Node.js.
- **Транспорт**: управляет отдельными профилями системного Chromium-браузера (Chrome, Edge, Brave, Chromium, Vivaldi) по CDP:
  - скрытый запуск (`--headless=new`, `--disable-blink-features=AutomationControlled`, подмена `HeadlessChrome` на `Chrome` через `Emulation.setUserAgentOverride`, сохранённый WebGL без `--disable-gpu`);
  - автоматическое усыпление браузера при простое (0 МБ ОЗУ в простое, профили сохраняются в `~/.deepupgrade-web/accounts/`);
  - одно окно в фоне без тяжёлого DOM, вся история чатов и пресеты хранятся локально в `~/.deepupgrade-web/client-data.json`;
  - кнопка открытия видимого окна для ручного входа или прохождения hCaptcha.

## Сборка и запуск

Требуется Rust (`cargo`, `rustc`):
- Windows: WebView2 (встроен в Windows 10/11) и MSVC Build Tools.
- macOS: Xcode Command Line Tools.
- Linux: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`.

```bash
# проверка и тесты Rust-логики
cargo test --manifest-path client/src-tauri/Cargo.toml

# запуск в dev-режиме
cargo run --manifest-path client/src-tauri/Cargo.toml

# release-сборка
cargo build --release --manifest-path client/src-tauri/Cargo.toml
```
