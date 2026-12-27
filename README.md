# Derzan Sound

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows)](https://github.com/dedpartizan/derzan-sound/releases/latest)
[![Rendering](https://img.shields.io/badge/UI-Direct2D%20%2B%20DirectWrite-blueviolet)](https://learn.microsoft.com/windows/win32/direct2d/direct2d-portal)
[![Release](https://img.shields.io/github/v/release/dedpartizan/derzan-sound?color=brightgreen)](https://github.com/dedpartizan/derzan-sound/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)

**Ultra-lightweight native Windows music player built in pure Rust + Direct2D.**  
No Electron, no WebView2, no Chromium bloat — just a **~3.8 MB single `.exe`** using **~3.5 MB RAM** while playing music.

---

## Why Derzan Sound?

| Metric | Electron / Web Players | **Derzan Sound** |
| :--- | :--- | :--- |
| Binary size | 100–300+ MB | **~3.8 MB** (single portable `.exe`) |
| RAM usage | 250–600 MB | **~3.5 MB** idle / playing |
| Rendering engine | Chromium DOM | Native **Direct2D + DirectWrite** |
| Startup time | Seconds | **Instant** |

---

## Features

- **Floating Mini-Player (Pill, Vertical Pill & Dot)**  
  Always-on-top compact overlay with live synced lyrics, cover preview, smooth morph transitions, and adjustable translucency.
- **24-Band Bass-Reactive Equalizer**  
  Live FFT/spectrum visualization with bass-driven color intensity and 4 visual modes:
  - **Monochrome** — crisp minimal aesthetic
  - **Auto-color** — smooth dynamic palette
  - **Cover Match** — samples real horizontal color columns from the current album cover
  - **Custom Brush** — paint each equalizer bar individually with live bass preview
- **Synced Lyrics & Built-in Lyrics Studio**  
  - Automatic multi-source online lyrics search
  - Built-in `.lrc` timeline editor with waveform scrubbing, loop segment, ripple/single-line shift, and snap-to-playhead
  - Built-in **Telegram TinyASR** (~32 MB INT4, 75 languages) + pure-Rust **Stereo Vocal & Bass Isolation DSP** — transcribes & syncs songs in **5–8 seconds** even on low-end CPUs with **no FFmpeg required** (optional legacy Whisper mode also available)
- **Online Search & Playlist Import**  
  Search tracks online and import playlists, albums, or tracks by link from **Apple Music**, **Spotify**, **YouTube Music** / **YouTube**, **Deezer**, **Tidal**, **Bandcamp**, **Amazon Music**, **SoundCloud**, and **Yandex Music**.
- **Flow Smart Playback & Custom Groups**  
  Adaptive Flow mode based on play/skip history, plus custom track groups with monogram/image avatars.
- **Built-in 1-Click Self-Updater**  
  Check and install new GitHub Releases right inside **Settings -> Audio & General** without reinstalling — your music library, groups, settings, and `.lrc` lyrics stay untouched.
- **Built-in Feedback & Bug Reporter**  
  Report bugs or suggest features right from Settings with up to 4 attached screenshots (auto-copied to clipboard for instant `Ctrl+V` on GitHub Issues).
- **Deep Visual Customization**  
  Custom background color or image with **Intensity**, **Dim**, and **Blur** (`0–100%`) sliders, independent fill opacity per window mode (Main Window, Pill compact/expanded, Vertical Pill compact/expanded), custom app title & icon, and full **English / Russian** localization.

---

## Download

1. Grab the latest portable executable from [**Releases**](https://github.com/dedpartizan/derzan-sound/releases/latest):  
   `Derzan-Sound-v1.3.0-win64.exe`
2. Run it anywhere — no installer or runtime dependencies required (Windows 10 / 11 x64).
3. On first launch, choose **EN** or **RU** and select your local music folder (MP3, FLAC, OGG/Vorbis, WAV supported).

---

## Build from Source

Requires the [Rust toolchain](https://rustup.rs/) (`stable-x86_64-pc-windows-msvc`):

```bash
git clone https://github.com/dedpartizan/derzan-sound.git
cd derzan-sound
cargo build --release
```

The compiled binary will be at `target/release/derzan-sound-rs.exe`.

---

## Tech Stack

- **UI & Graphics:** Native Win32 (`windows` / `windows-sys`) + hardware-accelerated **Direct2D** & **DirectWrite**
- **Audio Engine:** `rodio` + `symphonia` (MP3, FLAC, Vorbis, WAV)
- **Image Processing:** `image` crate (JPEG, PNG, WebP) + custom blur & cover-palette extraction
- **Networking & Serialization:** `ureq` + `serde` / `serde_json`

---

## Кратко на русском

**Derzan Sound** — сверхлёгкий нативный аудиоплеер для Windows на **Rust + Direct2D** (без Electron и WebView2).

- **~3.8 МБ** один портативный `.exe` файл и **~3.5 МБ ОЗУ** при работе
- **Плавающая пилюля** (горизонтальная, вертикальная и компактная точка) с живыми субтитрами и настройкой прозрачности
- **24-полосный эквалайзер**, реагирующий на басы: Монохром, Авто-цвет, **Под обложку** и ручная **Кисточка**
- **Субтитры и встроенная Студия тайминга (`.lrc`)** + сверхлёгкое ИИ-распознавание на базе **Telegram TinyASR** (~32 МБ, 75 языков, 5–8 сек на слабом CPU, встроенный DSP-фильтр вокала/басов, без FFmpeg) и поиск текстов в сети
- **Импорт и поиск треков/плейлистов** по ссылкам из **Apple Music (iPhone)**, **Spotify**, **YouTube Music / YouTube**, **Deezer**, **Tidal**, **Bandcamp**, **Amazon Music**, **SoundCloud** и **Яндекс Музыки**, умный режим **Поток** и группы
- **Встроенное автообновление в 1 клик** прямо из настроек (без переустановки — все треки, группы, настройки и `.lrc` субтитры остаются на месте)
- **Встроенная кнопка «Обратная связь»** в настройках: можно описать баг/идею и прикрепить до 4 фото (скриншотов)
- **Гибкая кастомизация**: свой фон (цвет или фото), размытие/затемнение/интенсивность, своё название и аватарка приложения, полный перевод **RU / EN**

Скачать готовый `.exe`: [**Releases (v1.3.0)**](https://github.com/dedpartizan/derzan-sound/releases/latest)

---

## License

[MIT](LICENSE) © 2026 [dedpartizan](https://github.com/dedpartizan)  
Bundled speech recognition library [`crates/tinyasr`](crates/tinyasr/LICENSE) (Telegram TinyASR by `dkaraush`) is licensed under **GPL-3.0-or-later**.
