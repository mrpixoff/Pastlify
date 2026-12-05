<p align="center">
  <a href="#english">English</a>
  &nbsp;·&nbsp;
  <a href="#русский">Русский</a>
</p>

> **Stable · `v0.2.0`** — rich media release. Native, ad-hoc signed, macOS 13+ (Apple Silicon).
> On first launch, grant **Accessibility** access in System Settings → Privacy & Security → Accessibility.
> If macOS says the developer cannot be verified, run `xattr -cr "/Applications/Pastlify.app"` in Terminal.
>
> **Стабильный релиз · `v0.2.0`** — rich media. Нативно, ad-hoc подпись, macOS 13+ (Apple Silicon).
> При первом запуске выдайте доступ **Универсальному доступу**: Системные настройки → Конфиденциальность и безопасность → Универсальный доступ.
> Если macOS сообщает, что разработчик не проверен, выполните в Terminal: `xattr -cr "/Applications/Pastlify.app"`.

<a name="english"></a>

<p align="center">
  <img src="banner.png" alt="Pastlify v0.2.0 — text, images and files right at your caret" width="100%">
</p>

<p align="center">
  A lightweight, native macOS clipboard manager written in Rust. Hold <b>Cmd+V</b> to open rich clipboard history right at your text caret — text, images, Finder files, offline OCR and instant table converters in one menu.
</p>

<p align="center">
  <a href="https://github.com/mrpixoff/Pastlify/releases/latest"><img src="https://img.shields.io/github/v/release/mrpixoff/Pastlify?style=flat-square&color=0A84FF&label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/macOS-13%2B-1E1E20?style=flat-square&logo=apple&logoColor=F5F5F7" alt="macOS 13+">
  <img src="https://img.shields.io/badge/Rust-native-1E1E20?style=flat-square&logo=rust&logoColor=0A84FF" alt="Native Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-1E1E20?style=flat-square" alt="MIT license"></a>
</p>

## Why Pastlify?

Most clipboard managers are heavy Electron apps that sit in your Dock and eat memory. Pastlify is a native Rust + AppKit utility (`CGEventTap`, `NSPasteboard`, `NSMenu`) built to stay small, predictable and out of the way. It stays under **20 MB RAM**, works completely offline and has no telemetry.

A short `Cmd+V` (or `Ctrl+V`) pastes normally. Hold it for 300 ms and a native menu opens exactly at your caret — with text, image thumbnails, files and contextual actions.

![Pastlify rich clipboard menu at the caret](demo-en.png)

## What's New in v0.2.0

<p align="center">
  <img src="screenshot-en.png" alt="Pastlify rich media menu and settings" width="100%">
</p>

- **Rich clipboard history.** Copy text, images (`PNG`/`TIFF`) and file references from Finder. Image rows get lazy native thumbnails, file rows get Finder icons, and every rich entry has a contextual actions submenu.
- **Images with an LRU cache.** Image bytes are stored as content-addressed PNGs in `~/Library/Caches/Pastlify/images`; `history.json` keeps only the path. The cache is 500 MB by default (adjustable 50–10240 MB), cleaned in the background, and pinned images are never evicted.
- **Offline Vision OCR.** Extract text from any copied screenshot or image with Apple's Vision framework — accurate recognition, language correction, English and Russian. The result is added to history and copied to the clipboard, confirmed by a macOS notification. Tip: press **`Ctrl + Cmd + Shift + 4`** to send a screenshot straight to the clipboard without saving it to the Desktop, then choose **Extract Text (OCR)**.
- **Instant table converters.** Pastlify detects CSV, TSV and Markdown tables and converts them to **TSV** (perfect for Excel, Numbers and Google Sheets), **CSV**, **Markdown** or **JSON**. Browser/Excel TSV with literal quotes, trailing newlines and 2×2 tables is recognized reliably.
- **Finder files and Base64.** Finder File Reference URLs (`file:///.file/id=...`) are resolved to real file paths. Copy a **file reference**, **relative path**, **filename** or **Base64** directly from the menu. Files above 100 MiB show a memory warning before encoding.
- **Everything from 0.1, still fast.** Nine quick slots, pinned snippets, live EN/RU localization, native Launch at Login, safe `CGEventTap` recovery, privacy filtering for passwords/transient entries and atomic JSON storage.

## Installation

1. Go to [Releases](https://github.com/mrpixoff/Pastlify/releases/latest) and download `Pastlify-v0.2.0-macOS-AppleSilicon.dmg`.
2. Open the disk image and drag **Pastlify.app** into your `/Applications` folder.
3. Launch the app. macOS will ask for **Accessibility** access — click **Allow**. If the dialog does not appear, open System Settings → Privacy & Security → Accessibility and enable Pastlify. No relaunch is needed: the hotkey checks permission every 1.5 s and starts by itself.
4. If the hotkey still does not fire, also check **Input Monitoring**. Optionally enable **Launch at Login** in Settings or from the menu-bar icon.

> **Screenshot tip:** use **`Ctrl + Cmd + Shift + 4`** to copy a screen selection to the clipboard immediately. Then open Pastlify and run **Extract Text (OCR)** — the recognized text is ready to paste with `⌘V`.

> Since the app is ad-hoc signed and not notarized, macOS may say the developer cannot be verified. Right-click the app in Applications and select **Open**, or run `xattr -cr "/Applications/Pastlify.app"` in Terminal before launching.

## Building from Source

Requires macOS 13+, the Rust toolchain (`cargo`) and Xcode Command Line Tools:

```bash
git clone https://github.com/mrpixoff/Pastlify.git
cd Pastlify
cargo test
./build_app.sh
```

`build_app.sh` compiles the release binary, creates the `.app` bundle with `LSUIElement` (menu bar only, no Dock icon), ad-hoc signs it, installs it to `/Applications/Pastlify.app` and produces the release image `Pastlify-v0.2.0-macOS-AppleSilicon.dmg`. Repository artwork can be regenerated with `python3 scripts/make_assets.py`.

## Data & Configuration

All settings and clipboard history are stored locally in standard macOS application support paths:

- Settings: `~/Library/Application Support/Pastlify/settings.json`
- History: `~/Library/Application Support/Pastlify/history.json`
- Image cache: `~/Library/Caches/Pastlify/images/` (500 MB LRU by default, adjustable 50–10240 MB)
- LaunchAgent: `~/Library/LaunchAgents/com.mrpixoff.pastlify.plist` (only when Launch at Login is enabled)

Writes are atomic and there are no network requests. Passwords, concealed, transient and auto-generated clipboard entries are never persisted. Image files are referenced by absolute `file://` URLs, so files moved or deleted after copying are reported as missing. The image cache is disposable: macOS may purge it, and cleanup never removes pinned images.

## License

MIT

---

<a name="русский"></a>

<p align="center">
  <img src="banner-ru.png" alt="Pastlify v0.2.0 — текст, изображения и файлы прямо у каретки" width="100%">
</p>

<p align="center">
  Лёгкий нативный менеджер буфера обмена для macOS на Rust. Зажмите <b>Cmd+V</b> — прямо у текстовой каретки откроется rich-история: текст, изображения, файлы Finder, офлайн-OCR и мгновенная конвертация таблиц в одном меню.
</p>

<p align="center">
  <a href="https://github.com/mrpixoff/Pastlify/releases/latest"><img src="https://img.shields.io/github/v/release/mrpixoff/Pastlify?style=flat-square&color=0A84FF&label=release" alt="Последний релиз"></a>
  <img src="https://img.shields.io/badge/macOS-13%2B-1E1E20?style=flat-square&logo=apple&logoColor=F5F5F7" alt="macOS 13+">
  <img src="https://img.shields.io/badge/Rust-native-1E1E20?style=flat-square&logo=rust&logoColor=0A84FF" alt="Нативный Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-1E1E20?style=flat-square" alt="Лицензия MIT"></a>
</p>

## Почему Pastlify?

Большинство менеджеров буфера — тяжёлые Electron-приложения, которые висят в Dock и съедают сотни мегабайт памяти. Pastlify — нативная утилита на Rust + AppKit (`CGEventTap`, `NSPasteboard`, `NSMenu`), которая остаётся лёгкой, предсказуемой и незаметной. Меньше **20 МБ ОЗУ**, полностью офлайн, без телеметрии.

Короткое `Cmd+V` (или `Ctrl+V`) работает как обычная вставка. Удержание дольше 300 мс открывает нативное меню ровно у каретки — с текстом, миниатюрами изображений, файлами и контекстными действиями.

![Rich-меню Pastlify у каретки](demo-ru.png)

## Что нового в v0.2.0

<p align="center">
  <img src="screenshot-ru.png" alt="Rich-меню и настройки Pastlify" width="100%">
</p>

- **Rich-история буфера.** Копируйте текст, изображения (`PNG`/`TIFF`) и ссылки на файлы из Finder. У изображений есть ленивые нативные миниатюры, у файлов — иконки Finder, а у каждой rich-записи — подменю действий.
- **Изображения с LRU-кэшем.** Байты хранятся как content-addressed PNG в `~/Library/Caches/Pastlify/images`; `history.json` содержит только путь. Кэш по умолчанию 500 МБ (настраивается 50–10240 МБ), чистится в фоне, а закреплённые изображения никогда не удаляются.
- **Офлайн OCR через Vision.** Распознавайте текст с любого скопированного скриншота или изображения нативным фреймворком Apple Vision — точное распознавание, языковая коррекция, английский и русский. Результат добавляется в историю и копируется в буфер, macOS показывает уведомление. Подсказка: нажмите **`Ctrl + Cmd + Shift + 4`**, чтобы скриншот сразу попал в буфер без сохранения на Рабочий стол, затем выберите **«Извлечь текст (OCR)»**.
- **Мгновенная конвертация таблиц.** Pastlify распознаёт CSV, TSV и Markdown-таблицы и конвертирует их в **TSV** (идеально для Excel, Numbers и Google Таблиц), **CSV**, **Markdown** или **JSON**. TSV из браузера и Excel с literal-кавычками, хвостовыми переводами строк и таблицами 2×2 определяется надёжно.
- **Файлы Finder и Base64.** File Reference URL из Finder (`file:///.file/id=...`) разрешаются в реальные пути. Из меню можно скопировать **ссылку на файл**, **относительный путь**, **имя файла** или **Base64**. Для файлов больше 100 МиБ сначала показывается предупреждение о памяти.
- **Всё из 0.1, по-прежнему быстро.** Девять быстрых слотов, закреплённые сниппеты, живая локализация EN/RU, нативный автозапуск, безопасное восстановление `CGEventTap`, privacy-фильтр для паролей/transient-записей и атомарное JSON-хранилище.

## Установка

1. Откройте [Releases](https://github.com/mrpixoff/Pastlify/releases/latest) и скачайте `Pastlify-v0.2.0-macOS-AppleSilicon.dmg`.
2. Откройте образ диска и перетащите **Pastlify.app** в папку `/Applications`.
3. Запустите приложение. macOS попросит доступ **Универсальный доступ** — нажмите **Разрешить**. Если диалог не появился, откройте Системные настройки → Конфиденциальность и безопасность → Универсальный доступ и включите Pastlify. Перезапуск не нужен: хоткей проверяет разрешение каждые 1.5 с и включается сам.
4. Если хоткей всё равно не срабатывает, проверьте также **Мониторинг ввода**. При желании включите **«Запускать при входе в систему»** в настройках или через меню иконки.

> **Подсказка для скриншотов:** нажмите **`Ctrl + Cmd + Shift + 4`**, чтобы выделенная область экрана сразу попала в буфер обмена. Затем откройте Pastlify и выберите **«Извлечь текст (OCR)»** — распознанный текст готов ко вставке через `⌘V`.

> Приложение подписано ad-hoc и не нотаризовано, поэтому macOS может сообщить, что разработчик не проверен. Нажмите правой кнопкой на приложение в Applications и выберите **«Открыть»**, либо выполните в Terminal: `xattr -cr "/Applications/Pastlify.app"`.

## Сборка из исходников

Нужны macOS 13+, Rust toolchain (`cargo`) и Xcode Command Line Tools:

```bash
git clone https://github.com/mrpixoff/Pastlify.git
cd Pastlify
cargo test
./build_app.sh
```

`build_app.sh` собирает release-бинарник, создаёт `.app`-бандл с `LSUIElement` (только меню-бар, без Dock), подписывает его ad-hoc, устанавливает в `/Applications/Pastlify.app` и создаёт релизный образ `Pastlify-v0.2.0-macOS-AppleSilicon.dmg`. Ассеты репозитория пересоздаются командой `python3 scripts/make_assets.py`.

## Данные и конфигурация

Все настройки и история буфера хранятся локально в стандартных папках macOS:

- Настройки: `~/Library/Application Support/Pastlify/settings.json`
- История: `~/Library/Application Support/Pastlify/history.json`
- Кэш изображений: `~/Library/Caches/Pastlify/images/` (LRU на 500 МБ по умолчанию, настраивается 50–10240 МБ)
- LaunchAgent: `~/Library/LaunchAgents/com.mrpixoff.pastlify.plist` (только при включённом автозапуске)

Запись атомарная, сетевых запросов нет. Пароли, concealed-, transient- и auto-generated-записи не сохраняются. Файлы хранятся как абсолютные `file://`-ссылки, поэтому перемещённый или удалённый файл помечается как отсутствующий. Кэш изображений одноразовый: macOS может его очистить, а фоновый cleanup никогда не удаляет закреплённые изображения.

## Лицензия

MIT
